// SPDX-License-Identifier: GPL-3.0-or-later
//! Shows applied changes in a running Tamra, a separate viewer for KiCad projects. Off unless
//! asked for (`--viewer`).
//!
//! The contract is docs/bridge.md in the Tamra repository. Everything is sent by a task of its own:
//! a tool call only leaves a note in a bounded queue, so a viewer that is slow, broken, or gone
//! changes neither a tool's result nor when it comes. Each event carries the whole document, so
//! one that was lost or merged with another leaves the viewer behind, never wrong.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use kicad_session::{AnySession, BoardSession};
use rmcp::model::CallToolResult;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Notify};

use super::readiness_tools::PlanNote;
use super::{KicadAiServer, State};

const PROTOCOL: &str = "tamra.viewer.bridge/v1";
/// How often to look for viewers, and to tell the attached ones that this server is there.
const BEAT: Duration = Duration::from_secs(5);
/// The time a viewer gets to answer a request.
const ANSWER: Duration = Duration::from_secs(5);
const ANSWER_LIMIT: u64 = 64 * 1024;
const QUEUE: usize = 64;
/// Operations kept for one event.
const OPERATIONS: usize = 50;

/// What a tool does to the document of its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// Makes a new document and opens it.
    Creates,
    Edits,
    Saves,
    /// Closes the document or reads its file again.
    Reverts,
}

/// The tools that change a design, save it, or let it go.
fn effect_of(tool: &str, args: &Map<String, Value>) -> Option<Effect> {
    Some(match tool {
        "session_open" | "pcb_open" if args.get("create") == Some(&Value::Bool(true)) => Effect::Creates,
        "sch_apply_plan" | "sch_set_field" | "sch_create_demo_circuit" | "pcb_apply_plan" => Effect::Edits,
        "sch_save" | "pcb_save" => Effect::Saves,
        "session_close" | "session_reload" | "pcb_close" | "pcb_reload" | "checkpoint_restore" => Effect::Reverts,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Schematic,
    Board,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Schematic => "schematic",
            Self::Board => "board",
        }
    }
}

/// An open document, and the project it belongs to as a viewer names it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Opened {
    session: String,
    kind: Kind,
    dir: PathBuf,
    name: String,
}

impl Opened {
    fn new(session: &str, kind: Kind, path: &Path) -> Option<Self> {
        let path = path.canonicalize().ok()?;
        Some(Self {
            session: session.to_owned(),
            kind,
            dir: path.parent()?.to_owned(),
            name: path.file_stem()?.to_str()?.to_owned(),
        })
    }
}

/// A finished tool call.
struct Change {
    documents: Vec<Opened>,
    effect: Effect,
    operation: Option<Value>,
}

enum Message {
    Changed(Change),
    Stop(oneshot::Sender<()>),
}

/// The server's end of the queue.
pub(super) struct Viewer {
    queue: mpsc::Sender<Message>,
    calls: Arc<Calls>,
}

/// The calls under way that may change a document, so that none is copied half changed.
#[derive(Default)]
struct Calls {
    running: AtomicUsize,
    started: AtomicU64,
    /// Changes that found the queue full, and calls that never finished.
    missed: AtomicU64,
    ended: Notify,
}

impl Calls {
    /// If no such call runs, how many have started. As long as that number stays, none has since.
    fn idle(&self) -> Option<u64> {
        // Read first: a call that starts between the two is seen in one of them.
        let started = self.started.load(Ordering::SeqCst);
        (self.running.load(Ordering::SeqCst) == 0).then_some(started)
    }

    async fn wait_until_idle(&self) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if self.idle().is_some() {
                return;
            }
            ended.await;
        }
    }
}

/// Held while a tool that may change a document runs.
pub(super) struct Running {
    calls: Arc<Calls>,
    effect: Effect,
    document: Option<Opened>,
    /// Whether its outcome was dealt with. A cancelled call's is not known.
    settled: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.settled {
            self.calls.missed.fetch_add(1, Ordering::SeqCst);
        }
        if self.calls.running.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.calls.ended.notify_waiters();
        }
    }
}

impl Viewer {
    /// Must be called within a Tokio runtime. The task ends with the server.
    pub(super) fn start(server: Weak<State>, folder: PathBuf) -> Self {
        let (queue, messages) = mpsc::channel(QUEUE);
        let calls = Arc::new(Calls::default());
        let publisher = Publisher {
            server,
            calls: calls.clone(),
            folder,
            id: format!("{}-{}", std::process::id(), random()),
            viewers: BTreeMap::new(),
            pending: BTreeMap::new(),
            unsaved: BTreeMap::new(),
        };
        tokio::spawn(publisher.run(messages));
        Self { queue, calls }
    }
}

/// Tells one run of the server from another; not a secret.
fn random() -> String {
    use std::hash::{BuildHasher, Hasher};
    let hasher = std::collections::hash_map::RandomState::new().build_hasher();
    format!("{:016x}", hasher.finish())
}

/// The folder where running viewers register. `TAMRA_VIEWERS_DIR` overrides it.
pub fn viewers_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("TAMRA_VIEWERS_DIR") {
        return Some(dir.into());
    }
    let (base, rest) = if cfg!(windows) {
        ("LOCALAPPDATA", "Tamra/viewers")
    } else {
        ("HOME", ".local/state/tamra/viewers")
    };
    std::env::var_os(base).map(|b| PathBuf::from(b).join(rest))
}

impl KicadAiServer {
    /// Before a tool: nothing for most of them, and for all when the viewer is off.
    pub(super) async fn viewer_before(&self, tool: &str, args: &Map<String, Value>) -> Option<Running> {
        let viewer = self.state.viewer.get()?;
        let effect = effect_of(tool, args)?;
        viewer.calls.running.fetch_add(1, Ordering::SeqCst);
        viewer.calls.started.fetch_add(1, Ordering::SeqCst);
        let mut running = Running {
            calls: viewer.calls.clone(),
            effect,
            document: None,
            settled: false,
        };
        // Looked up now, because closing a session forgets it.
        if let Some(id) = ["session", "session_id"].iter().find_map(|k| args.get(*k)?.as_str()) {
            running.document = self.state.opened(id).await;
        }
        Some(running)
    }

    /// After it. Never waits and never fails.
    pub(super) async fn viewer_after(
        &self,
        mut running: Running,
        tool: &str,
        args: &Map<String, Value>,
        result: &CallToolResult,
    ) {
        let (Some(viewer), Some(envelope)) = (self.state.viewer.get(), result.structured_content.as_ref()) else {
            return;
        };
        // A restore can fail after it replaced some files, so every document is looked at again.
        running.settled = tool != "checkpoint_restore" || envelope["ok"] == Value::Bool(true);
        // This tool only plans unless it is told to apply.
        let planned = tool == "sch_create_demo_circuit" && args.get("apply") != Some(&Value::Bool(true));
        if planned || !changed_something(envelope) {
            return;
        }
        let mut documents: Vec<_> = running.document.iter().cloned().collect();
        if running.effect == Effect::Creates {
            if let Some(id) = envelope["result"]["session_id"].as_str() {
                documents.extend(self.state.opened(id).await);
            }
        }
        // A restored checkpoint names the sessions it read again.
        for id in envelope["result"]["sessions_reloaded"].as_array().into_iter().flatten() {
            if let Some(id) = id.as_str().filter(|id| documents.iter().all(|d| d.session != *id)) {
                documents.extend(self.state.opened(id).await);
            }
        }
        let note = match args.get("plan_id").and_then(Value::as_str) {
            Some(plan) => self.state.plan_notes.lock().await.get(plan).cloned(),
            None => None,
        };
        let change = Change {
            documents,
            effect: running.effect,
            operation: (running.effect == Effect::Edits)
                .then(|| operation(tool, args, envelope, &note.unwrap_or_default())),
        };
        if viewer.queue.try_send(Message::Changed(change)).is_err() {
            viewer.calls.missed.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Turns the viewer on. Must be called within a Tokio runtime.
    pub(super) fn start_viewer(&self) {
        match viewers_dir() {
            Some(dir) => {
                tracing::info!(folder = %dir.display(), "looking for viewers registered here");
                let viewer = Viewer::start(Arc::downgrade(&self.state), dir);
                let _ = self.state.viewer.set(viewer);
            }
            None => tracing::warn!("no folder for viewers: neither LOCALAPPDATA nor HOME is set"),
        }
    }

    /// Tells the viewers that this server ends. Waits a second at most.
    pub async fn stop_viewer(&self) {
        let Some(viewer) = self.state.viewer.get() else { return };
        let (done, finished) = oneshot::channel();
        let stop = async {
            if viewer.queue.send(Message::Stop(done)).await.is_ok() {
                let _ = finished.await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(1), stop).await;
    }
}

impl State {
    async fn opened(&self, id: &str) -> Option<Opened> {
        if let Some(b) = self.boards.lock().await.get(id) {
            return Opened::new(id, Kind::Board, b.document_path());
        }
        let session = self.sessions.lock().await.get(id).cloned()?;
        Opened::new(id, Kind::Schematic, session.document_path())
    }

    async fn all_opened(&self) -> Vec<Opened> {
        let mut ids: Vec<String> = self.boards.lock().await.keys().cloned().collect();
        ids.extend(self.sessions.lock().await.keys().cloned());
        let mut all = Vec::new();
        for id in ids {
            all.extend(self.opened(&id).await);
        }
        all
    }
}

/// Whether a result means that the design was touched now.
fn changed_something(envelope: &Value) -> bool {
    if envelope["ok"].as_bool() != Some(true) {
        let state = envelope["error"]["mutation_state"].as_str();
        return state.is_some_and(|m| m != "not_started");
    }
    let replayed = envelope["warnings"]
        .as_array()
        .is_some_and(|w| w.iter().any(|w| w.as_str().is_some_and(|w| w.starts_with("replayed"))));
    let body = &envelope["result"];
    !replayed && body["replayed"].as_bool() != Some(true)
}

/// The operation as the viewer lists it.
fn operation(tool: &str, args: &Map<String, Value>, envelope: &Value, note: &PlanNote) -> Value {
    let verified = envelope["result"]["verified"].as_bool();
    let status = match envelope["ok"].as_bool() {
        Some(true) if verified == Some(true) => "verified",
        Some(true) => "applied",
        _ => "failed",
    };
    let mut objects = note.objects.clone();
    objects.extend(args.get("symbol").and_then(Value::as_str).map(str::to_owned));
    let summary = if note.summary.is_empty() { tool } else { &note.summary };
    json!({
        "tool": tool,
        "summary": summary,
        "status": status,
        "objects": objects,
        "at": kicad_domain::stamp::utc_now(),
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registration {
    protocol: String,
    instance_id: String,
    port: u16,
    credential: String,
    project: Project,
}

#[derive(Debug, Clone, Deserialize)]
struct Project {
    dir: PathBuf,
    name: String,
}

impl Registration {
    fn shows(&self, document: &Opened) -> bool {
        self.project.dir == document.dir && self.project.name == document.name
    }
}

/// An attached viewer.
struct Attached {
    registration: Registration,
    sequence: u64,
}

/// What is still to be told about one document.
struct Pending {
    document: Opened,
    /// The last one decides.
    effect: Effect,
    operations: Vec<Value>,
    missed: u64,
}

/// The task that talks to the viewers.
struct Publisher {
    server: Weak<State>,
    calls: Arc<Calls>,
    folder: PathBuf,
    id: String,
    viewers: BTreeMap<String, Attached>,
    /// By session.
    pending: BTreeMap<String, Pending>,
    /// The documents last reported with unsaved changes, by session. The user may save those in the
    /// editor.
    unsaved: BTreeMap<String, Opened>,
}

impl Publisher {
    async fn run(mut self, mut messages: mpsc::Receiver<Message>) {
        let mut beat = tokio::time::interval(BEAT);
        let calls = self.calls.clone();
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let mut stop = None;
            tokio::select! {
                message = messages.recv() => match message {
                    None => return,
                    Some(Message::Stop(done)) => stop = Some(done),
                    Some(Message::Changed(change)) => self.note(change),
                },
                _ = beat.tick() => self.beat().await,
                // Waiting here and not while publishing keeps the beat going through a long call.
                _ = calls.wait_until_idle(), if !self.pending.is_empty() => {}
            }
            // Calls that ended meanwhile go into the same event.
            while let Ok(message) = messages.try_recv() {
                match message {
                    Message::Stop(done) => stop = Some(done),
                    Message::Changed(change) => self.note(change),
                }
            }
            if let Some(done) = stop {
                self.detach_all().await;
                let _ = done.send(());
                return;
            }
            if self.calls.missed.swap(0, Ordering::SeqCst) > 0 {
                self.note_everything().await;
            }
            // The first change of a session need not wait for the next beat.
            if self.pending.values().any(|p| !self.is_shown(&p.document)) {
                self.beat().await;
            }
            self.publish().await;
        }
    }

    fn is_shown(&self, document: &Opened) -> bool {
        self.viewers.values().any(|v| v.registration.shows(document))
    }

    fn note(&mut self, change: Change) {
        for (i, document) in change.documents.into_iter().enumerate() {
            let pending = self.pending.entry(document.session.clone()).or_insert(Pending {
                document,
                effect: change.effect,
                operations: vec![],
                missed: 0,
            });
            pending.effect = change.effect;
            if let Some(operation) = change.operation.as_ref().filter(|_| i == 0) {
                if pending.operations.len() < OPERATIONS {
                    pending.operations.push(operation.clone());
                } else {
                    pending.missed += 1;
                }
            }
        }
    }

    /// Has every open document looked at again.
    async fn note_everything(&mut self) {
        let Some(server) = self.server.upgrade() else { return };
        let opened = server.all_opened().await;
        self.note_closed(&opened);
        self.note(Change {
            documents: opened,
            effect: Effect::Edits,
            operation: None,
        });
    }

    /// Takes back what was shown unsaved of documents that are no longer open, in case the note of
    /// their closing was lost.
    fn note_closed(&mut self, opened: &[Opened]) {
        let closed = self.unsaved.iter().filter(|(session, _)| {
            !self.pending.contains_key(*session) && opened.iter().all(|d| d.session != **session)
        });
        let documents: Vec<_> = closed.map(|(_, document)| document.clone()).collect();
        self.note(Change {
            documents,
            effect: Effect::Reverts,
            operation: None,
        });
    }

    /// Finds new viewers, keeps the attached ones, and notices what the user saved in the editor.
    async fn beat(&mut self) {
        let Some(server) = self.server.upgrade() else { return };
        let opened = server.all_opened().await;
        self.note_closed(&opened);
        let found = registrations(&self.folder);
        self.viewers.retain(|id, _| found.iter().any(|r| r.instance_id == *id));
        for registration in found {
            let id = registration.instance_id.clone();
            let documents: Vec<_> = opened.iter().filter(|d| registration.shows(d)).cloned().collect();
            if documents.is_empty() {
                if self.viewers.remove(&id).is_some() {
                    self.detach(&registration).await;
                }
                continue;
            }
            match self.attach(&registration).await {
                Ok(acknowledged) => {
                    if !self.viewers.contains_key(&id) {
                        tracing::info!(project = registration.project.name, "attached to a viewer");
                        // It has seen nothing yet.
                        self.note(Change {
                            documents,
                            effect: Effect::Edits,
                            operation: None,
                        });
                        self.viewers.insert(
                            id,
                            Attached {
                                registration,
                                sequence: acknowledged,
                            },
                        );
                    }
                }
                Err(why) => {
                    tracing::debug!(why, "a registered viewer does not answer");
                    self.viewers.remove(&id);
                }
            }
        }
        let waiting: Vec<_> = opened
            .into_iter()
            .filter(|d| self.unsaved.contains_key(&d.session) && !self.pending.contains_key(&d.session))
            .collect();
        for document in waiting {
            if unsaved_changes(&server, &document).await == Some(false) {
                self.note(Change {
                    documents: vec![document],
                    effect: Effect::Saves,
                    operation: None,
                });
            }
        }
    }

    /// Sends what is pending to the viewers of each project.
    async fn publish(&mut self) {
        let sessions: Vec<String> = self.pending.keys().cloned().collect();
        for session in sessions {
            let Some(pending) = self.pending.get(&session) else {
                continue;
            };
            // With no viewer there is nothing to prepare. One that comes later gets the state then.
            if self.is_shown(&pending.document) {
                let Some(state) = self.state_of(&pending.document, pending.effect).await else {
                    // Being changed. It is tried again once that is over.
                    continue;
                };
                if state["is"] == "unsaved" || state["is"] == "unavailable" {
                    self.unsaved.insert(session.clone(), pending.document.clone());
                } else {
                    self.unsaved.remove(&session);
                }
                self.send(&session, state).await;
            } else {
                self.unsaved.remove(&session);
            }
            self.pending.remove(&session);
        }
    }

    async fn send(&mut self, session: &str, state: Value) {
        let Some(pending) = self.pending.get(session) else {
            return;
        };
        let mut event = json!({
            "protocol": PROTOCOL,
            "publisherId": self.id,
            "document": pending.document.kind.name(),
            "state": state,
            "operations": pending.operations,
            "missed": pending.missed,
        });
        let mut gone = Vec::new();
        for (id, viewer) in &mut self.viewers {
            if !viewer.registration.shows(&pending.document) {
                continue;
            }
            viewer.sequence += 1;
            event["sequence"] = json!(viewer.sequence);
            if let Err(why) = post(&viewer.registration, "events", &event).await {
                tracing::warn!(why, "a viewer did not take a change; it is asked again shortly");
                gone.push(id.clone());
            }
        }
        // Attaching again sends the state again.
        for id in gone {
            self.viewers.remove(&id);
        }
    }

    /// The document as the viewer is to show it. `None` when a call may be changing it.
    async fn state_of(&self, document: &Opened, effect: Effect) -> Option<Value> {
        let before = self.calls.idle()?;
        let server = self.server.upgrade()?;
        let at_rest = json!({ "is": if effect == Effect::Reverts { "reverted" } else { "saved" } });
        if session_of(&server, document).await.is_none() {
            return Some(json!({ "is": "reverted" }));
        }
        let unsaved = unsaved_changes(&server, document).await;
        // An edit may have followed a save or a reload, so what KiCad says comes first.
        let state = if unsaved == Some(false) || (unsaved.is_none() && effect != Effect::Edits) {
            at_rest
        } else {
            match copied(&server, document).await {
                Ok(Copied::SameAsFile) => at_rest,
                Ok(Copied::Differs(content)) => json!({ "is": "unsaved", "content": content }),
                Err(message) => json!({ "is": "unavailable", "message": message }),
            }
        };
        (self.calls.started.load(Ordering::SeqCst) == before).then_some(state)
    }

    async fn attach(&self, registration: &Registration) -> Result<u64, String> {
        let request = json!({
            "protocol": PROTOCOL,
            "publisherId": self.id,
            "client": { "name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION") },
        });
        let answer = post(registration, "attach", &request).await?;
        // Another program may have the port of a viewer that crashed. It gets no design.
        if answer["instanceId"] != registration.instance_id.as_str() {
            return Err("something else answers on the viewer's port".into());
        }
        Ok(answer["acknowledged"].as_u64().unwrap_or(0))
    }

    async fn detach(&self, registration: &Registration) {
        let _ = post(registration, "detach", &json!({ "publisherId": self.id })).await;
    }

    async fn detach_all(&mut self) {
        for viewer in std::mem::take(&mut self.viewers).into_values() {
            self.detach(&viewer.registration).await;
        }
    }
}

enum Session {
    Schematic(Arc<AnySession>),
    Board(Arc<BoardSession>),
}

async fn session_of(server: &State, document: &Opened) -> Option<Session> {
    match document.kind {
        Kind::Schematic => {
            let sessions = server.sessions.lock().await;
            sessions.get(&document.session).cloned().map(Session::Schematic)
        }
        Kind::Board => {
            let boards = server.boards.lock().await;
            boards.get(&document.session).cloned().map(Session::Board)
        }
    }
}

async fn unsaved_changes(server: &State, document: &Opened) -> Option<bool> {
    match session_of(server, document).await? {
        Session::Schematic(s) => s.status().await.unsaved_changes,
        Session::Board(b) => b.status().await.unsaved_changes,
    }
}

enum Copied {
    SameAsFile,
    Differs(String),
}

/// The document as KiCad holds it now. No time limit is set here: the session has its own, and one
/// that cut a request short would leave its answer to be taken for that of the next.
async fn copied(server: &State, document: &Opened) -> Result<Copied, String> {
    use std::sync::atomic::AtomicU64;
    static COPIES: AtomicU64 = AtomicU64::new(0);

    let session = session_of(server, document).await.ok_or("the session was closed")?;
    let copy =
        Scratch::new(COPIES.fetch_add(1, Ordering::Relaxed)).map_err(|e| format!("no folder for a copy: {e}"))?;
    let written = match &session {
        Session::Schematic(s) => s.save_copy(&copy.0).await,
        Session::Board(b) => b.save_copy(&copy.0).await,
    };
    let written = written.map_err(|e| e.message)?;
    let content = tokio::fs::read_to_string(&written)
        .await
        .map_err(|e| format!("cannot read KiCad's copy: {e}"))?;
    let file = match &session {
        Session::Schematic(s) => tokio::fs::read(s.document_path()).await,
        Session::Board(b) => tokio::fs::read(b.document_path()).await,
    };
    Ok(if file.is_ok_and(|f| f == content.as_bytes()) {
        Copied::SameAsFile
    } else {
        Copied::Differs(content)
    })
}

/// A folder only the user can open, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(number: u64) -> std::io::Result<Self> {
        let name = format!("thingsvu-viewer-{}-{}-{number}", std::process::id(), random());
        let dir = std::env::temp_dir().join(name);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&dir)?;
        #[cfg(not(unix))]
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The viewers that say they are running and speak this version.
fn registrations(folder: &Path) -> Vec<Registration> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| serde_json::from_slice::<Registration>(&std::fs::read(p).ok()?).ok())
        // The credential goes into a header as it is.
        .filter(|r| r.protocol == PROTOCOL && r.credential.chars().all(|c| c.is_ascii_alphanumeric()))
        .collect()
}

/// One request to a viewer, always on this machine. The answer's body, if it was accepted.
async fn post(to: &Registration, endpoint: &str, body: &Value) -> Result<Value, String> {
    let exchange = async {
        let body = body.to_string();
        let head = format!(
            "POST /bridge/v1/{endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            to.port,
            to.credential,
            body.len()
        );
        let mut stream = TcpStream::connect(("127.0.0.1", to.port)).await?;
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        let mut answer = Vec::new();
        stream.take(ANSWER_LIMIT).read_to_end(&mut answer).await?;
        Ok::<_, std::io::Error>(answer)
    };
    let answer = tokio::time::timeout(ANSWER, exchange)
        .await
        .map_err(|_| "no answer in time".to_owned())?
        .map_err(|e| e.to_string())?;
    let answer = String::from_utf8_lossy(&answer);
    let status = answer.split(' ').nth(1).unwrap_or("no status");
    if status != "200" {
        return Err(format!("the viewer answered {status}"));
    }
    let body = answer.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or_default();
    serde_json::from_str(body).map_err(|e| format!("the viewer's answer is not understood: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changes_made_now_are_told() {
        let ok = |result: Value| json!({ "ok": true, "result": result, "warnings": [] });
        assert!(changed_something(&ok(json!({ "verified": true }))));
        assert!(changed_something(&ok(json!({ "saved": "/p/a.kicad_pcb" }))));
        assert!(!changed_something(&ok(json!({ "verified": true, "replayed": true }))));
        let failed = |state: &str| json!({ "ok": false, "error": { "mutation_state": state } });
        assert!(!changed_something(&failed("not_started")));
        assert!(changed_something(&failed("applied")));
    }

    #[test]
    fn events_have_the_shape_of_the_shared_example() {
        let example: Value = serde_json::from_str(include_str!("../tests/fixtures/viewer-event.json")).unwrap();
        let note = PlanNote {
            summary: "pcb_move_plan: move".into(),
            objects: vec!["U1".into(), "C4".into()],
            ..Default::default()
        };
        let envelope = json!({ "ok": true, "result": { "verified": true } });
        let mut made = operation("pcb_apply_plan", &Map::new(), &envelope, &note);
        made["at"] = example["operations"][0]["at"].clone();
        assert_eq!(made, example["operations"][0]);
        assert_eq!(
            (&example["protocol"], &example["document"]),
            (&json!(PROTOCOL), &json!(Kind::Board.name()))
        );
    }

    #[tokio::test]
    async fn a_document_closed_unnoticed_is_taken_back() {
        let server = KicadAiServer::new(Default::default());
        let document = Opened {
            session: "s1".into(),
            kind: Kind::Board,
            dir: "/p".into(),
            name: "demo".into(),
        };
        let mut publisher = Publisher {
            server: Arc::downgrade(&server.state),
            calls: Arc::default(),
            folder: "/nowhere".into(),
            id: "test".into(),
            viewers: BTreeMap::new(),
            pending: BTreeMap::new(),
            unsaved: BTreeMap::from([("s1".to_owned(), document)]),
        };
        publisher.beat().await;
        assert_eq!(publisher.pending["s1"].effect, Effect::Reverts);
    }

    #[tokio::test]
    async fn waits_for_running_calls() {
        let calls = Arc::new(Calls::default());
        calls.wait_until_idle().await;
        calls.running.fetch_add(1, Ordering::SeqCst);
        let running = Running {
            calls: calls.clone(),
            effect: Effect::Edits,
            document: None,
            settled: true,
        };
        let waiting = tokio::spawn(async move { calls.wait_until_idle().await });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        drop(running);
        waiting.await.unwrap();
    }
}
