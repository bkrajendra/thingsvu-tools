// SPDX-License-Identifier: GPL-3.0-or-later
//! Long operations as jobs (Phase 19.6). A tool called with `background: true` starts its work in
//! a task and returns a job id at once; `job_status`, `job_wait`, and `job_cancel` follow it. A job
//! keeps the tool's own result (envelope and any image) for `job_wait` to hand back. One job runs
//! per board session at a time. Jobs live in memory: they end with the server.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use kicad_cli_runner::RunControl;
use kicad_domain::{ErrorCode, ToolError};
use rmcp::model::CallToolResult;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::watch;

/// Finished jobs kept for `job_status` and `job_wait`; the oldest go first past this.
const KEEP_FINISHED: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn finished(self) -> bool {
        self != JobState::Running
    }
}

struct Inner {
    state: JobState,
    progress: Option<String>,
    fraction: Option<f64>,
    result: Option<CallToolResult>,
    finished: Option<Instant>,
    abort: Option<tokio::task::AbortHandle>,
    /// Whether the work ends itself on a cancel (the autoroute); otherwise its task is aborted.
    cooperative: bool,
}

pub struct Job {
    pub id: String,
    pub kind: String,
    pub session_id: String,
    started: Instant,
    started_at: SystemTime,
    inner: Mutex<Inner>,
    cancel: watch::Sender<bool>,
    done: watch::Sender<bool>,
}

impl Job {
    pub fn state(&self) -> JobState {
        self.inner.lock().unwrap().state
    }

    /// Records progress (a line for people, and how far along when known, 0 to 1).
    pub fn progress(&self, text: impl Into<String>, fraction: Option<f64>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.state == JobState::Running {
            inner.progress = Some(text.into());
            if fraction.is_some() {
                inner.fraction = fraction.map(|f| f.clamp(0.0, 1.0));
            }
        }
    }

    /// A control for work that can end itself: its cancel follows `job_cancel`.
    pub fn control(self: &Arc<Self>, on_line: Option<kicad_cli_runner::LineHandler>) -> RunControl {
        RunControl {
            cancel: self.cancel.subscribe(),
            on_line,
        }
    }

    fn finish(&self, result: Option<CallToolResult>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.state.finished() {
            return;
        }
        let cancelled = *self.cancel.borrow();
        let ok = result
            .as_ref()
            .and_then(|r| r.structured_content.as_ref())
            .and_then(|v| v.get("ok"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        inner.state = if cancelled {
            JobState::Cancelled
        } else if ok {
            JobState::Done
        } else {
            JobState::Failed
        };
        if inner.state == JobState::Done {
            inner.fraction = Some(1.0);
        }
        inner.result = result;
        inner.finished = Some(Instant::now());
        inner.abort = None;
        drop(inner);
        self.done.send_replace(true);
    }

    /// The job as `job_status` shows it.
    pub fn view(&self) -> Value {
        let inner = self.inner.lock().unwrap();
        let elapsed = inner.finished.unwrap_or_else(Instant::now) - self.started;
        let started = self
            .started_at
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        json!({
            "job_id": self.id,
            "kind": self.kind,
            "session_id": self.session_id,
            "state": inner.state,
            "progress": inner.progress,
            "fraction": inner.fraction,
            "started_unix_s": started,
            "elapsed_s": (elapsed.as_secs_f64() * 10.0).round() / 10.0,
        })
    }

    /// The tool's result, once finished.
    pub fn result(&self) -> Option<CallToolResult> {
        self.inner.lock().unwrap().result.clone()
    }

    /// Waits until the job finishes or `limit` passes; true when finished.
    pub async fn wait(&self, limit: std::time::Duration) -> bool {
        let mut rx = self.done.subscribe();
        let finished = tokio::time::timeout(limit, rx.wait_for(|d| *d)).await.is_ok();
        finished
    }

    /// Asks the job to stop. Work that ends itself is signalled and finishes as cancelled; other
    /// work is aborted at once (its kicad-cli process is ended with it).
    pub fn cancel(&self) -> bool {
        let (cooperative, abort) = {
            let inner = self.inner.lock().unwrap();
            if inner.state.finished() {
                return false;
            }
            (inner.cooperative, inner.abort.clone())
        };
        self.cancel.send_replace(true);
        if !cooperative {
            if let Some(a) = abort {
                a.abort();
            }
            self.finish(None);
        }
        true
    }
}

#[derive(Default)]
pub struct Jobs {
    map: Mutex<BTreeMap<String, Arc<Job>>>,
    next: AtomicU64,
}

impl Jobs {
    /// Starts `work` as a job on `session_id`; refused while another job runs on that session.
    /// `work` gets the job (for progress and its cancel control).
    pub fn start<F, Fut>(&self, kind: &str, session_id: &str, cooperative: bool, work: F) -> Result<Arc<Job>, ToolError>
    where
        F: FnOnce(Arc<Job>) -> Fut,
        Fut: Future<Output = CallToolResult> + Send + 'static,
    {
        let mut map = self.map.lock().unwrap();
        if let Some(busy) = map
            .values()
            .find(|j| j.session_id == session_id && j.state() == JobState::Running)
        {
            return Err(ToolError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "job {} ({}) is still running on this board; wait for it (job_wait) or cancel it (job_cancel) first",
                    busy.id, busy.kind
                ),
            ));
        }
        // Forget the oldest finished jobs past the limit.
        let mut finished: Vec<(Instant, String)> = map
            .values()
            .filter_map(|j| j.inner.lock().unwrap().finished.map(|f| (f, j.id.clone())))
            .collect();
        if finished.len() >= KEEP_FINISHED {
            finished.sort();
            for (_, id) in finished.iter().take(finished.len() + 1 - KEEP_FINISHED) {
                map.remove(id);
            }
        }
        let id = format!("job-{:04}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let job = Arc::new(Job {
            id: id.clone(),
            kind: kind.to_owned(),
            session_id: session_id.to_owned(),
            started: Instant::now(),
            started_at: SystemTime::now(),
            inner: Mutex::new(Inner {
                state: JobState::Running,
                progress: Some("started".into()),
                fraction: None,
                result: None,
                finished: None,
                abort: None,
                cooperative,
            }),
            cancel: watch::channel(false).0,
            done: watch::channel(false).0,
        });
        let fut = work(job.clone());
        let handle = {
            let job = job.clone();
            tokio::spawn(async move {
                let result = fut.await;
                job.finish(Some(result));
            })
        };
        job.inner.lock().unwrap().abort = Some(handle.abort_handle());
        // A task that panics still finishes its job.
        {
            let job = job.clone();
            tokio::spawn(async move {
                if handle.await.is_err() {
                    job.finish(None);
                }
            });
        }
        map.insert(id, job.clone());
        Ok(job)
    }

    pub fn get(&self, id: &str) -> Result<Arc<Job>, ToolError> {
        self.map.lock().unwrap().get(id).cloned().ok_or_else(|| {
            ToolError::new(
                ErrorCode::InvalidArgument,
                format!("no job '{id}' (job_status lists them; jobs end with the server)"),
            )
        })
    }

    pub fn all(&self) -> Vec<Arc<Job>> {
        self.map.lock().unwrap().values().cloned().collect()
    }

    /// Cancels the jobs of a session (when it closes).
    pub fn cancel_session(&self, session_id: &str) {
        for job in self.all() {
            if job.session_id == session_id {
                job.cancel();
            }
        }
    }
}

/// The progress Freerouting's log shows: "Auto-routing pass #N … (X unrouted and Y violations)".
pub fn router_progress(line: &str, passes: u32) -> Option<(String, Option<f64>)> {
    let unrouted = line.rfind(" unrouted and ").and_then(|i| {
        let before = &line[..i];
        let start = before.rfind('(')? + 1;
        before[start..].trim().parse::<u32>().ok()
    });
    if let Some(i) = line.find("Auto-routing pass #") {
        let rest = &line[i + "Auto-routing pass #".len()..];
        let pass: u32 = rest
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .ok()?;
        let text = match unrouted {
            Some(u) => format!("routing pass {pass} of at most {passes}: {u} connection(s) unrouted"),
            None => format!("routing pass {pass} of at most {passes}"),
        };
        return Some((text, Some(f64::from(pass) / f64::from(passes.max(1)) * 0.9)));
    }
    if line.contains("Auto-routing stage completed") || line.contains("Optimizer pass #") {
        let text = match unrouted {
            Some(u) => format!("optimizing the routes ({u} connection(s) unrouted)"),
            None => "optimizing the routes".to_owned(),
        };
        return Some((text, Some(0.92)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_from_router_lines() {
        let (t, f) = router_progress(
            "INFO Auto-routing pass #3 ... with score 1000.00 (7 unrouted and 1 violations), using",
            20,
        )
        .unwrap();
        assert_eq!(t, "routing pass 3 of at most 20: 7 connection(s) unrouted");
        assert!((f.unwrap() - 0.135).abs() < 1e-9);
        assert!(router_progress("INFO Optimizer pass #1 ... (0 unrouted and 0 violations).", 20).is_some());
        assert!(router_progress("INFO loading the design", 20).is_none());
    }

    #[tokio::test]
    async fn a_job_runs_waits_and_cancels() {
        let jobs = Jobs::default();
        let job = jobs
            .start("test", "pcb-1", false, |_| async {
                CallToolResult::structured(json!({ "ok": true }))
            })
            .unwrap();
        assert!(job.wait(std::time::Duration::from_secs(5)).await);
        assert_eq!(job.state(), JobState::Done);
        let slow = jobs
            .start("test", "pcb-1", false, |_| async {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                CallToolResult::structured(json!({ "ok": true }))
            })
            .unwrap();
        assert!(jobs
            .start("test", "pcb-1", false, |_| async {
                CallToolResult::structured(json!({}))
            })
            .is_err());
        assert!(!slow.wait(std::time::Duration::from_millis(50)).await);
        assert!(slow.cancel());
        assert!(slow.wait(std::time::Duration::from_secs(1)).await);
        assert_eq!(slow.state(), JobState::Cancelled);
        // A cooperative job finishes on its own after the cancel signal.
        let coop = jobs
            .start("test", "pcb-1", true, |job| {
                let mut rx = job.control(None).cancel;
                async move {
                    let _ = rx.wait_for(|c| *c).await;
                    CallToolResult::structured(json!({ "ok": false }))
                }
            })
            .unwrap();
        coop.cancel();
        assert!(coop.wait(std::time::Duration::from_secs(5)).await);
        assert_eq!(coop.state(), JobState::Cancelled);
    }
}
