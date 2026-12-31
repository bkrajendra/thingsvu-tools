// SPDX-License-Identifier: GPL-3.0-or-later
//! Readiness, evidence, and safety limits (Phase 22): the `readiness` block of the reviews,
//! `design_readiness` for the whole design, `readiness_accept` for warnings the user accepts,
//! the project journal (written after every apply, read with `journal_list`), and the hazard,
//! ratings, and part identity checks the reviews run.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kicad_domain::findings::{self, Acceptance, AcceptedFile, Check, Item, Retry, Stage, Weight};
use kicad_domain::intent::IntentFile;
use kicad_domain::{hazards, identity, ratings, ErrorCode, Severity, ToolError};
use kicad_session::journal;
use kicad_session::AnySession;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::pcb_tools::intent_tools::read_intent;
use super::pcb_tools::judged_by_drc;
use super::{envelope, KicadAiServer};

/// A plan as it was shown, kept until it is applied so the journal can say what it was.
#[derive(Debug, Clone, Default)]
pub struct PlanNote {
    pub tool: String,
    pub summary: String,
    pub hash: String,
    pub assumed: Vec<String>,
    pub skipped: Vec<String>,
    pub objects: Vec<String>,
}

/// The tools that change a design; each is journaled.
const APPLIES: [&str; 6] = [
    "sch_apply_plan",
    "pcb_apply_plan",
    "lib_apply_plan",
    "sch_set_field",
    "checkpoint_restore",
    "readiness_accept",
];
/// Whether a call changes the design, so that the journal keeps it.
fn is_apply(tool: &str, args: &serde_json::Map<String, Value>) -> bool {
    // This one only plans unless it is told to apply.
    APPLIES.contains(&tool) || (tool == "sch_create_demo_circuit" && args.get("apply") == Some(&Value::Bool(true)))
}

/// The reviews `record: true` writes into the journal.
const REVIEWS: [&str; 5] = [
    "sch_review",
    "pcb_review",
    "bom_review",
    "pcb_estimate",
    "design_readiness",
];

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, m)
}

/// The session a call names: `session`, or `session_id` as it was called before.
pub(super) fn session_arg(args: &serde_json::Map<String, Value>) -> Option<&str> {
    ["session", "session_id"].iter().find_map(|k| args.get(*k)?.as_str())
}

/// The `result` of an envelope.
pub(super) fn body(r: &CallToolResult) -> Option<&Value> {
    r.structured_content.as_ref()?.get("result")
}

/// Adds `key` to a result's body, keeping the text content in step.
pub(super) fn set_field(r: &mut CallToolResult, key: &str, value: Value) {
    if let Some(Value::Object(top)) = r.structured_content.as_mut() {
        if let Some(Value::Object(b)) = top.get_mut("result") {
            b.insert(key.into(), value);
        }
        let v = Value::Object(top.clone());
        r.content = vec![rmcp::model::ContentBlock::text(v.to_string())];
    }
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn sev(s: &str) -> Severity {
    if s == "error" {
        Severity::Error
    } else {
        Severity::Warning
    }
}

/// The project folder of a document.
pub(super) fn project_dir(doc: &Path) -> PathBuf {
    doc.parent().map(Path::to_path_buf).unwrap_or_default()
}

pub(super) fn intent_of(dir: &Path) -> Option<IntentFile> {
    read_intent(&dir.join(".thingsvu").join("intent.json")).ok().flatten()
}

fn accepted_path(dir: &Path) -> PathBuf {
    dir.join(".thingsvu").join("accepted.json")
}

fn read_accepted(dir: &Path) -> Vec<Acceptance> {
    std::fs::read_to_string(accepted_path(dir))
        .ok()
        .and_then(|t| serde_json::from_str::<AcceptedFile>(&t).ok())
        .map(|f| f.accepted)
        .unwrap_or_default()
}

/// The readiness block: the verdict over `items` and `checks`, with the project's acceptances.
pub(super) fn readiness_value(
    dir: &Path,
    items: &[Item],
    checks: &[Check],
    fingerprints: &BTreeMap<String, String>,
) -> Value {
    let accepted = read_accepted(dir);
    let r = findings::assess(items, checks, &accepted, fingerprints);
    let mut v = serde_json::to_value(&r).unwrap_or_default();
    let named: BTreeMap<&String, &String> = items
        .iter()
        .flat_map(|i| i.objects.iter())
        .filter_map(|o| fingerprints.get(o).map(|f| (o, f)))
        .collect();
    v["fingerprints"] = json!(named);
    v["accepted_file"] = json!(".thingsvu/accepted.json");
    v
}

/// The items, checks, and fingerprints of a readiness block (to merge several).
fn parts_of(r: &Value) -> (Vec<Item>, Vec<Check>, BTreeMap<String, String>) {
    let mut items = Vec::new();
    for key in ["blocking", "needs_input", "warnings", "informs"] {
        if let Ok(list) = serde_json::from_value::<Vec<Item>>(r[key].clone()) {
            items.extend(list);
        }
    }
    for a in r["accepted"].as_array().into_iter().flatten() {
        if let Ok(i) = serde_json::from_value::<Item>(a["item"].clone()) {
            items.push(i);
        }
    }
    let checks = serde_json::from_value::<Vec<Check>>(r["checks"].clone()).unwrap_or_default();
    let fp = serde_json::from_value::<BTreeMap<String, String>>(r["fingerprints"].clone()).unwrap_or_default();
    (items, checks, fp)
}

/// One item per DRC type and severity, and one for unrouted connections.
fn drc_items(drc: &Value) -> Vec<Item> {
    let mut out = Vec::new();
    for (severity, types) in drc["by_severity"].as_object().into_iter().flatten() {
        if severity != "error" && severity != "warning" {
            continue;
        }
        for (kind, n) in types.as_object().into_iter().flatten() {
            let n = n.as_u64().unwrap_or(0);
            out.push(Item::drc(
                kind,
                severity,
                format!("KiCad's DRC: {n} {kind} {severity}(s)"),
                vec![],
            ));
        }
    }
    let unrouted = drc["unrouted"].as_u64().unwrap_or(0);
    if unrouted > 0 {
        out.push(Item::drc(
            "unconnected_items",
            "error",
            format!("{unrouted} connection(s) are not routed"),
            vec![],
        ));
    }
    out
}

/// A stable fingerprint of every footprint (its part, place, side, turn) and every net (its
/// tracks and vias), so an accepted warning lapses when its object changes.
pub(super) fn board_fingerprints(b: &kicad_domain::board::Board) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for f in &b.footprints {
        out.insert(
            f.reference.clone(),
            findings::fingerprint(&[
                &f.lib_id,
                &f.value,
                &f.layer,
                &format!("{} {}", f.position.x.0, f.position.y.0),
                &format!("{:.1}", f.rotation_deg),
            ]),
        );
    }
    let mut copper: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for t in &b.tracks {
        copper.entry(&t.net).or_default().push(format!(
            "t {} {} {} {} {} {}",
            t.layer, t.width.0, t.start.x.0, t.start.y.0, t.end.x.0, t.end.y.0
        ));
    }
    for v in &b.vias {
        copper
            .entry(&v.net)
            .or_default()
            .push(format!("v {} {} {}", v.at.x.0, v.at.y.0, v.diameter.0));
    }
    for n in &b.nets {
        let mut parts = copper.remove(n.as_str()).unwrap_or_default();
        parts.sort();
        out.insert(n.clone(), kicad_domain::stamp::fnv64(&parts.join("|")));
    }
    out
}

/// A part's fingerprint in the schematic: its symbol, value, and footprint.
fn design_fingerprints(d: &kicad_domain::SchematicDesign) -> BTreeMap<String, String> {
    d.symbols
        .iter()
        .filter(|s| !s.reference.starts_with('#'))
        .map(|s| {
            (
                s.reference.clone(),
                findings::fingerprint(&[&s.library_id, &s.value, &s.footprint]),
            )
        })
        .collect()
}

/// Suspected hazards on the board, as review issues, and a summary (G3).
pub(super) fn board_hazards(
    dir: &Path,
    b: &kicad_domain::board::Board,
) -> (Vec<kicad_domain::board::BoardIssue>, Value) {
    let parts: Vec<hazards::PartView> = b
        .footprints
        .iter()
        .map(|f| {
            let nets: BTreeSet<String> = f
                .pads
                .iter()
                .filter(|p| !p.net.is_empty())
                .map(|p| p.net.clone())
                .collect();
            hazards::PartView {
                reference: f.reference.clone(),
                lib_id: f.lib_id.clone(),
                value: f.value.clone(),
                description: String::new(),
                nets: nets.into_iter().collect(),
            }
        })
        .collect();
    hazard_issues(dir, &b.nets, &parts)
}

fn hazard_issues(
    dir: &Path,
    nets: &[String],
    parts: &[hazards::PartView],
) -> (Vec<kicad_domain::board::BoardIssue>, Value) {
    let found = hazards::detect(nets, parts);
    let declared = intent_of(dir)
        .map(|f| kicad_domain::intent::declared(&f, nets))
        .unwrap_or_default();
    let (fs, list) = hazards::findings(&found, &declared);
    let issues = fs
        .into_iter()
        .map(|f| kicad_domain::board::BoardIssue {
            code: f.code,
            severity: f.severity,
            message: f.message,
            references: f.objects,
        })
        .collect();
    let summary = json!({
        "suspected": list.iter().map(|(h, by)| json!({
            "kind": h.kind, "object": h.object, "why": h.why, "declared": by,
        })).collect::<Vec<_>>(),
        "note": "Detection is a guess from net names and parts: it can miss a hazard and raise false alarms. A high_voltage intent works without it. Nothing here says the design is safe.",
    });
    (issues, summary)
}

/// The readiness of a board review's result.
pub(super) fn board_readiness(dir: &Path, body: &Value, fingerprints: &BTreeMap<String, String>) -> Value {
    let mut items = Vec::new();
    let mut checks = Vec::new();
    for i in body["issues"].as_array().into_iter().flatten() {
        items.push(Item::new(
            i["code"].as_str().unwrap_or_default(),
            sev(i["severity"].as_str().unwrap_or_default()),
            i["message"].as_str().unwrap_or_default().to_owned(),
            strs(&i["references"]),
            Stage::Placement,
        ));
    }
    match body.get("drc").filter(|d| !d.is_null()) {
        Some(d) => {
            checks.push(Check::ran("KiCad DRC", Stage::Routing));
            items.extend(drc_items(d));
        }
        None => checks.push(Check::not_run(
            "KiCad DRC",
            Stage::Routing,
            body["drc_note"]
                .as_str()
                .unwrap_or("DRC could not be run; try pcb_run_drc"),
        )),
    }
    if body["layout_checks"]["ran"].as_bool() == Some(true) {
        checks.push(Check::ran("return path and stitching checks", Stage::Routing));
    } else {
        checks.push(Check::not_run(
            "return path and stitching checks",
            Stage::Routing,
            body["layout_checks"]["note"]
                .as_str()
                .unwrap_or("they need the pours' fill: open the board headless"),
        ));
    }
    if body["schematic_compared"].is_null() {
        checks.push(Check::not_run(
            "schematic and board compared",
            Stage::Parts,
            "no schematic was found next to the board; pass schematic_path",
        ));
    } else {
        checks.push(Check::ran("schematic and board compared", Stage::Parts));
    }
    checks.push(Check::ran("hazard detection", Stage::Safety));
    readiness_value(dir, &items, &checks, fingerprints)
}

/// The readiness of a fabrication package's checks.
pub(super) fn add_fab_readiness(r: &mut CallToolResult, dir: &Path) {
    let Some(checks_json) = body(r).map(|b| b["checks"].clone()) else {
        return;
    };
    let mut items = Vec::new();
    let mut checks = Vec::new();
    for c in checks_json.as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or_default();
        let name = format!("fabrication check {id}");
        let (stage, fix) = match id {
            "outline_closed" => (Stage::Fabrication, "pcb_outline_plan"),
            "silkscreen_on_board" => (Stage::Fabrication, "pcb_silk_tidy_plan"),
            "holes_marked" => (Stage::Parts, "pcb_footprint_attrs_plan"),
            "bom_lines" => (Stage::Parts, "sch_set_fields_plan"),
            "drc" => (Stage::Routing, "pcb_run_drc, then the tool its findings name"),
            _ => (Stage::Fabrication, "pcb_fab_package"),
        };
        let weight = match c["status"].as_str().unwrap_or_default() {
            "fail" => Some(Weight::Blocks),
            "warning" => Some(Weight::Warns),
            "not_run" => {
                checks.push(Check::not_run(&name, stage, c["message"].as_str().unwrap_or_default()));
                None
            }
            _ => None,
        };
        if c["status"].as_str() != Some("not_run") {
            checks.push(Check::ran(&name, stage));
        }
        if let Some(weight) = weight {
            items.push(Item {
                code: format!("fab:{id}"),
                stage,
                weight,
                fix: fix.to_owned(),
                retry: Retry::AfterFix,
                message: c["message"].as_str().unwrap_or_default().to_owned(),
                objects: strs(&c["items"]).into_iter().take(20).collect(),
            });
        }
    }
    let v = readiness_value(dir, &items, &checks, &BTreeMap::new());
    set_field(r, "readiness", v);
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignReadinessArgs {
    /// The schematic's session (session_open). Its stages are not checked without it.
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
    /// The board's session (pcb_open). Its stages are not checked without it.
    #[serde(default)]
    pub board_session_id: Option<String>,
    /// Keep the verdict in the project's journal.
    #[serde(default)]
    pub record: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadinessAcceptArgs {
    /// A schematic or board session of the project.
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The warning's code, as a readiness block lists it (e.g. DECOUPLING_FAR, drc:silk_overlap).
    pub code: String,
    /// The part, net, or other object it is about, as listed (empty for a finding about none).
    #[serde(default)]
    pub object: String,
    /// Why it is acceptable, in the user's words. Required unless removing.
    #[serde(default)]
    pub reason: String,
    /// Who accepted it (default: user).
    #[serde(default)]
    pub by: Option<String>,
    /// Take an acceptance back instead.
    #[serde(default)]
    pub remove: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JournalListArgs {
    /// A schematic or board session of the project; or give project_path.
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
    /// The project's folder, or any of its .kicad_* files.
    #[serde(default)]
    pub project_path: Option<String>,
    /// Only entries of this tool (e.g. pcb_apply_plan).
    #[serde(default)]
    pub tool: Option<String>,
    /// Only apply, review, or accept entries.
    #[serde(default)]
    pub kind: Option<String>,
    /// Entries at or after this time or date (2026-12-01 or 2026-12-01T10:00:00Z).
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub until: Option<String>,
    /// Entries about this part, net, or plan id.
    #[serde(default)]
    pub object: Option<String>,
    /// At most this many, newest first (default 50, at most 500).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Every string value under the keys that name parts and nets, for the journal's objects.
fn objects_in(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let named = matches!(
                    k.as_str(),
                    "reference" | "references" | "net" | "nets" | "symbol" | "class" | "footprint_ref"
                );
                match x {
                    Value::String(s) if named && !s.is_empty() && s.len() <= 64 => {
                        out.insert(s.clone());
                    }
                    Value::Array(a) if named => {
                        for s in a.iter().filter_map(|s| s.as_str()) {
                            if !s.is_empty() && s.len() <= 64 {
                                out.insert(s.to_owned());
                            }
                        }
                    }
                    _ => objects_in(x, out),
                }
                if out.len() >= 50 {
                    return;
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                objects_in(x, out);
                if out.len() >= 50 {
                    return;
                }
            }
        }
        _ => {}
    }
}

fn counts(errors: &Value, total: &Value, unrouted: &Value) -> Option<journal::Counts> {
    let e = errors.as_u64()?;
    let t: u64 = total
        .as_object()
        .map(|m| m.values().filter_map(Value::as_u64).sum())
        .unwrap_or(e);
    Some(journal::Counts {
        errors: e,
        warnings: t.saturating_sub(e),
        unrouted: unrouted.as_u64(),
    })
}

impl KicadAiServer {
    /// The project folder of a schematic or board session.
    pub(super) async fn project_dir_of(&self, session_id: &str) -> Option<PathBuf> {
        if let Ok(b) = self.board(session_id).await {
            return Some(project_dir(b.document_path()));
        }
        self.session(session_id)
            .await
            .ok()
            .map(|s| project_dir(s.document_path()))
    }

    /// Remembers a plan as it was shown, for the entry its apply will leave.
    pub(super) async fn note_plan(&self, tool: &str, body: &Value) {
        let Some(plan_id) = body.get("plan_id").and_then(Value::as_str) else {
            return;
        };
        let mut objects = BTreeSet::new();
        objects_in(body, &mut objects);
        let summary = ["kind", "circuit"]
            .iter()
            .find_map(|k| body.get(*k).and_then(Value::as_str))
            .map(|k| format!("{tool}: {k}"))
            .unwrap_or_else(|| tool.to_owned());
        let note = PlanNote {
            tool: tool.to_owned(),
            summary,
            hash: kicad_domain::stamp::fnv64(&body.to_string()),
            assumed: strs(&body["assumed"]),
            skipped: strs(&body["skipped"]),
            objects: objects.into_iter().collect(),
        };
        self.state.plan_notes.lock().await.insert(plan_id.to_owned(), note);
    }

    /// After every tool: remember plans as shown, and journal applies and recorded reviews (G2).
    pub(super) async fn after_tool(&self, name: &str, args: &serde_json::Map<String, Value>, result: &CallToolResult) {
        let Some(env) = result.structured_content.as_ref() else {
            return;
        };
        let body = env.get("result").cloned().unwrap_or(Value::Null);
        let is_apply = is_apply(name, args);
        if !is_apply {
            self.note_plan(name, &body).await;
        }
        if self.state.options.no_journal {
            return;
        }
        let record = args.get("record").and_then(Value::as_bool) == Some(true);
        if !is_apply && !(record && REVIEWS.contains(&name)) {
            return;
        }
        let ok = env["ok"].as_bool() == Some(true);
        // A refusal before anything changed is no event of the design.
        if !ok
            && env["error"]["mutation_state"]
                .as_str()
                .is_none_or(|m| m == "not_started")
        {
            return;
        }
        if body["replayed"].as_bool() == Some(true) || strs(&env["warnings"]).iter().any(|w| w.starts_with("replayed"))
        {
            return;
        }
        let session_id = session_arg(args).unwrap_or_default();
        let mut plan_id = args.get("plan_id").and_then(Value::as_str).map(str::to_owned);
        if name == "sch_create_demo_circuit" {
            // Planned and applied in one call, which only its key leads back to.
            let key = args.get("idempotency_key").and_then(Value::as_str).unwrap_or_default();
            let plans = self.state.plans.lock().await;
            plan_id = plans.previous_apply(key).map(|(id, _)| id.clone());
        }
        let dir = if name == "lib_apply_plan" {
            match &plan_id {
                Some(p) => self
                    .state
                    .lib_plans
                    .lock()
                    .await
                    .plans
                    .get(p)
                    .map(|p| p.project_dir.clone()),
                None => None,
            }
        } else if name == "design_readiness" {
            let id = args
                .get("board_session_id")
                .and_then(Value::as_str)
                .unwrap_or(session_id);
            self.project_dir_of(id).await
        } else {
            self.project_dir_of(session_id).await
        };
        let Some(dir) = dir else { return };
        let note = match &plan_id {
            Some(p) => self.state.plan_notes.lock().await.get(p).cloned(),
            None => None,
        }
        .unwrap_or_default();
        let mut entry = journal::Entry {
            at: kicad_domain::stamp::utc_now(),
            kind: if is_apply {
                if name == "readiness_accept" { "accept" } else { "apply" }.to_owned()
            } else {
                "review".to_owned()
            },
            tool: name.to_owned(),
            plan_id: plan_id.clone(),
            summary: note.summary.clone(),
            ok,
            result_state: env["result_state"].as_str().unwrap_or_default().to_owned(),
            verified: body["verified"].as_bool(),
            assumed: note.assumed.clone(),
            skipped: note.skipped.clone(),
            objects: note.objects.clone(),
            plan_hash: (!note.hash.is_empty()).then(|| note.hash.clone()),
            ..Default::default()
        };
        if !ok {
            entry
                .problems
                .push(env["error"]["message"].as_str().unwrap_or_default().to_owned());
        }
        for key in ["symbol", "code", "object"] {
            if let Some(s) = args.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                if !entry.objects.iter().any(|o| o == s) {
                    entry.objects.push(s.to_owned());
                }
            }
        }
        if let Some(p) = env["provenance"].as_array().and_then(|a| a.first()) {
            for k in ["kicad_version", "provider", "origin"] {
                if let Some(v) = p[k].as_str() {
                    entry.provenance.insert(k.to_owned(), v.to_owned());
                }
            }
            if let Some(doc) = p["document"].as_str() {
                if let Some(n) = Path::new(doc).file_name() {
                    entry
                        .provenance
                        .insert("document".into(), n.to_string_lossy().into_owned());
                }
            }
        }
        if !session_id.is_empty() {
            entry.provenance.insert("session".into(), session_id.to_owned());
        }
        if !note.tool.is_empty() {
            entry.provenance.insert("planned_with".into(), note.tool.clone());
        }
        entry.problems.extend(strs(&body["problems"]).into_iter().take(20));
        if let Some(v) = body.get("verified").and_then(Value::as_bool) {
            entry.checks.push(journal::CheckEntry {
                name: "read back and verified".into(),
                state: if v { "passed" } else { "failed" }.into(),
                detail: String::new(),
            });
        }
        let drc = &body["drc"];
        if drc.is_object() && drc.get("errors_before").is_some() {
            entry.drc_before = counts(&drc["errors_before"], &drc["by_type_before"], &drc["unrouted_before"]);
            entry.drc_after = counts(&drc["errors_after"], &drc["by_type_after"], &drc["unrouted_after"]);
            entry.checks.push(journal::CheckEntry {
                name: "DRC before and after".into(),
                state: "ran".into(),
                detail: format!("{} new violation(s)", drc["new_violations_total"].as_u64().unwrap_or(0)),
            });
        } else if body["check"]["state"] == "done" {
            // Said below, from the check the caller asked for.
        } else if name == "pcb_apply_plan" && ok && !body["kind"].is_null() && body.get("drc").is_some() {
            let why = if judged_by_drc(body["kind"].as_str().unwrap_or_default()) {
                "could not be run"
            } else {
                "not made for this kind of change"
            };
            entry.checks.push(journal::CheckEntry {
                name: "DRC before and after".into(),
                state: "not_run".into(),
                detail: why.into(),
            });
            entry.skipped.push(format!("DRC before and after: {why}"));
        }
        if let Some(check) = body.get("check").filter(|c| c.is_object() && !drc.is_object()) {
            let detail = match check["why"].as_str() {
                Some(why) => why.to_owned(),
                None => format!(
                    "{} new error(s), {} new warning(s)",
                    check["new_errors"], check["new_warnings"]
                ),
            };
            entry.checks.push(journal::CheckEntry {
                name: if name == "sch_apply_plan" {
                    "ERC before and after"
                } else {
                    "DRC before and after"
                }
                .into(),
                state: if check["state"] == "done" { "ran" } else { "not_run" }.into(),
                detail,
            });
        }
        if let Some(c) = body.get("checkpoint").filter(|c| !c.is_null()) {
            entry.checkpoint = c["id"].as_str().or(c.as_str()).map(str::to_owned);
        }
        if !is_apply {
            // A recorded review keeps its verdict, or the estimate's summary.
            let r = body.get("readiness").unwrap_or(&body);
            let mut rec = json!({
                "verdict": r.get("verdict"),
                "next": r.get("next"),
                "blocking": r["blocking"].as_array().map(|a| a.len()),
                "needs_input": r["needs_input"].as_array().map(|a| a.len()),
                "warnings": r["warnings"].as_array().map(|a| a.len()),
            });
            if name == "pcb_estimate" {
                rec = json!({ "rails": body.get("rails"), "impedance": body.get("impedance") });
            }
            for c in r["checks"].as_array().into_iter().flatten() {
                entry.checks.push(journal::CheckEntry {
                    name: c["name"].as_str().unwrap_or_default().to_owned(),
                    state: if c["ran"].as_bool() == Some(true) {
                        "ran"
                    } else {
                        "not_run"
                    }
                    .into(),
                    detail: c["note"].as_str().unwrap_or_default().to_owned(),
                });
                if c["ran"].as_bool() == Some(false) {
                    entry.skipped.push(format!(
                        "{}: {}",
                        c["name"].as_str().unwrap_or_default(),
                        c["note"].as_str().unwrap_or_default()
                    ));
                }
            }
            entry.record = Some(rec);
        }
        entry.files = journal::file_hashes(&dir);
        if let Err(e) = journal::append(&dir, &entry) {
            tracing::warn!("journal: {}", e.message);
        }
    }

    /// The readiness of a schematic review (ERC, the hierarchy, the drawing, hazards).
    pub(super) async fn sch_readiness(&self, session: &Arc<AnySession>, review: &Value) -> Value {
        let dir = project_dir(session.document_path());
        let mut items = Vec::new();
        let mut checks = vec![Check::ran("hierarchy checks", Stage::Schematic)];
        for f in review["hierarchy"]["findings"].as_array().into_iter().flatten() {
            items.push(Item::new(
                f["code"].as_str().unwrap_or_default(),
                sev(f["severity"].as_str().unwrap_or_default()),
                f["message"].as_str().unwrap_or_default().to_owned(),
                strs(&f["objects"]),
                Stage::Schematic,
            ));
        }
        let r = &review["readability"];
        if r.is_object() {
            checks.push(Check::ran("drawing review", Stage::Schematic));
            let pairs = |key: &str| -> Vec<(String, String)> {
                r[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| Some((p[0].as_str()?.to_owned(), p[1].as_str()?.to_owned())))
                    .collect()
            };
            for (a, b) in pairs("overlapping_symbols") {
                items.push(Item::new(
                    "SYMBOLS_OVERLAP",
                    Severity::Warning,
                    format!("{a} and {b} overlap"),
                    vec![a, b],
                    Stage::Schematic,
                ));
            }
            for (wire, part) in pairs("wires_through_symbols") {
                items.push(Item::new(
                    "WIRE_THROUGH_SYMBOL",
                    Severity::Warning,
                    format!("a wire of {wire} passes through {part}"),
                    vec![part],
                    Stage::Schematic,
                ));
            }
            for n in strs(&r["labelled_power_nets"]) {
                items.push(Item::new(
                    "LABELLED_POWER_NET",
                    Severity::Warning,
                    format!("{n} is named by a label; a power symbol would be clearer"),
                    vec![n],
                    Stage::Schematic,
                ));
            }
            for (a, b) in pairs("text_overlaps") {
                items.push(Item::new(
                    "TEXT_OVERLAP",
                    Severity::Warning,
                    format!("the text of {a} runs into {b}"),
                    vec![a, b],
                    Stage::Schematic,
                ));
            }
        } else {
            checks.push(Check::not_run(
                "drawing review",
                Stage::Schematic,
                "the drawing could not be measured (see tidy.blockers)",
            ));
        }
        // KiCad's ERC on a snapshot.
        let erc = self
            .sch_run_erc(Parameters(super::SessionArgs {
                session_id: session.id().to_owned(),
            }))
            .await;
        match erc.structured_content.as_ref() {
            Some(e) if e["ok"].as_bool() == Some(true) => {
                checks.push(Check::ran("KiCad ERC", Stage::Schematic));
                let mut groups: BTreeMap<(String, String), (usize, String)> = BTreeMap::new();
                for v in e["result"]["violations"].as_array().into_iter().flatten() {
                    let s = v["severity"].as_str().unwrap_or_default();
                    if s != "error" && s != "warning" {
                        continue;
                    }
                    let g = groups
                        .entry((v["type"].as_str().unwrap_or_default().to_owned(), s.to_owned()))
                        .or_insert((0, v["description"].as_str().unwrap_or_default().to_owned()));
                    g.0 += 1;
                }
                for ((kind, s), (n, first)) in groups {
                    items.push(Item::erc(
                        &kind,
                        &s,
                        format!("KiCad's ERC: {n} {kind} {s}(s), e.g. {first}"),
                        vec![],
                    ));
                }
            }
            Some(e) => checks.push(Check::not_run(
                "KiCad ERC",
                Stage::Schematic,
                e["error"]["message"].as_str().unwrap_or("ERC could not be run"),
            )),
            None => checks.push(Check::not_run("KiCad ERC", Stage::Schematic, "ERC could not be run")),
        }
        // Hazards (G3) and fingerprints.
        let mut fingerprints = BTreeMap::new();
        match (self.project_design(session).await, session.netlist().await) {
            (Ok(design), Ok(nets)) => {
                fingerprints = design_fingerprints(&design);
                let parts = part_views(&design, &nets);
                let names: Vec<String> = nets.iter().map(|n| n.name.clone()).collect();
                let (issues, _) = hazard_issues(&dir, &names, &parts);
                for i in issues {
                    items.push(Item::new(i.code, i.severity, i.message, i.references, Stage::Safety));
                }
                checks.push(Check::ran("hazard detection", Stage::Safety));
            }
            (Err(e), _) | (_, Err(e)) => checks.push(Check::not_run("hazard detection", Stage::Safety, e.message)),
        }
        readiness_value(&dir, &items, &checks, &fingerprints)
    }

    /// Ratings and part identity for bom_review (G5), added to its issues, with the checks.
    pub(super) async fn bom_extras(
        &self,
        session: &Arc<AnySession>,
        design: &kicad_domain::SchematicDesign,
        review: &mut Value,
    ) -> Value {
        let dir = project_dir(session.document_path());
        let mut checks = vec![Check::ran("BOM review", Stage::Parts)];
        let mut extra: Vec<kicad_domain::validation::Finding> = Vec::new();
        let mut seen = BTreeSet::new();
        let parts: Vec<&kicad_domain::schematic::DesignSymbol> = design
            .symbols
            .iter()
            .filter(|s| kicad_domain::bom::is_part(s) && seen.insert(s.reference.clone()))
            .collect();
        // Ratings against their rails.
        match session.netlist().await {
            Ok(nets) => {
                let mut on: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
                for n in &nets {
                    for p in &n.pins {
                        on.entry(p.reference.as_str()).or_default().insert(n.name.clone());
                    }
                }
                let names: Vec<String> = nets.iter().map(|n| n.name.clone()).collect();
                let (volts, amps) = intent_of(&dir)
                    .map(|f| kicad_domain::intent::rail_values(&f, &names))
                    .unwrap_or_default();
                let rails = ratings::rails(&names, &volts, &amps);
                let rated: Vec<ratings::RatedPart> = parts
                    .iter()
                    .map(|s| ratings::RatedPart {
                        reference: s.reference.clone(),
                        lib_id: s.library_id.clone(),
                        value: s.value.clone(),
                        description: s.properties.get("Description").cloned().unwrap_or_default(),
                        fields: s.properties.clone(),
                        nets: on
                            .get(s.reference.as_str())
                            .map(|n| n.iter().cloned().collect())
                            .unwrap_or_default(),
                    })
                    .collect();
                let derating = self.state.options.derating;
                extra.extend(ratings::check(&rated, &rails, &derating));
                review["ratings"] = json!({
                    "derating": derating,
                    "rails": rails.iter().map(|(n, r)| (n.clone(), json!({
                        "volts": r.volts.as_ref().map(|v| v.0), "volts_from": r.volts.as_ref().map(|v| v.1.clone()), "amps": r.amps,
                    }))).collect::<BTreeMap<_, _>>(),
                });
                checks.push(Check::ran("ratings against rails", Stage::Parts));
            }
            Err(e) => checks.push(Check::not_run("ratings against rails", Stage::Parts, e.message)),
        }
        // Identity: where each part came from and whether it changed since it was checked.
        let checked: Vec<&&kicad_domain::schematic::DesignSymbol> = parts
            .iter()
            .filter(|s| s.properties.contains_key(identity::CHECK_FIELD))
            .collect();
        let mut pins: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut pads: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if !checked.is_empty() {
            let ids: Vec<kicad_domain::LibraryId> = checked
                .iter()
                .filter_map(|s| kicad_domain::LibraryId::parse(&s.library_id).ok())
                .collect();
            if let Ok(lib) = session.library_symbols(&ids).await {
                for (id, sym) in lib {
                    pins.insert(id.to_string(), sym.pins.iter().map(|p| p.number.clone()).collect());
                }
            }
            let fps = self.footprint_libraries_in(Some(&dir)).await;
            for s in &checked {
                if let Some(text) = fps.text(&s.footprint) {
                    if let Ok(f) = kicad_sexpr::library::footprint_facts(&text, &s.footprint) {
                        pads.insert(s.footprint.clone(), f.pads.iter().map(|p| p.number.clone()).collect());
                    }
                }
            }
        }
        let ids: Vec<identity::IdentityPart> = parts
            .iter()
            .map(|s| identity::IdentityPart {
                reference: s.reference.clone(),
                library_id: s.library_id.clone(),
                footprint: s.footprint.clone(),
                fields: s.properties.clone(),
                pins: pins.get(&s.library_id).cloned(),
                pads: pads.get(&s.footprint).cloned(),
            })
            .collect();
        let (list, fs) = identity::review(&ids);
        extra.extend(fs);
        checks.push(Check::ran("part identity", Stage::Parts));
        review["identity"] = json!(list.iter().filter(|p| p.state != "unverified").collect::<Vec<_>>());
        review["identity_unverified"] = json!(list.iter().filter(|p| p.state == "unverified").count());
        if let Some(issues) = review["issues"].as_array_mut() {
            for f in &extra {
                issues.push(json!({
                    "code": f.code, "severity": f.severity, "message": f.message, "references": f.objects,
                }));
            }
        }
        let mut items = Vec::new();
        for i in review["issues"].as_array().into_iter().flatten() {
            items.push(Item::new(
                i["code"].as_str().unwrap_or_default(),
                sev(i["severity"].as_str().unwrap_or_default()),
                i["message"].as_str().unwrap_or_default().to_owned(),
                strs(&i["references"]),
                Stage::Parts,
            ));
        }
        readiness_value(&dir, &items, &checks, &design_fingerprints(design))
    }
}

/// The readiness of several reviews, gathered for design_readiness.
#[derive(Default)]
struct Gathered {
    items: Vec<Item>,
    checks: Vec<Check>,
    fingerprints: BTreeMap<String, String>,
    reviews: Vec<Value>,
    provenance: Vec<Value>,
}

impl Gathered {
    fn take(&mut self, name: &str, r: &CallToolResult, stage: Stage) {
        let env = r.structured_content.clone().unwrap_or_default();
        match env["result"].get("readiness") {
            Some(rd) if env["ok"].as_bool() == Some(true) => {
                let (i, c, f) = parts_of(rd);
                self.items.extend(i);
                self.checks.extend(c);
                self.fingerprints.extend(f);
                self.reviews.push(json!({ "review": name, "verdict": rd["verdict"] }));
                if let Some(p) = env["provenance"].as_array() {
                    self.provenance.extend(p.iter().cloned());
                }
            }
            _ => {
                let why = env["error"]["message"]
                    .as_str()
                    .unwrap_or("it gave no readiness")
                    .to_owned();
                self.checks.push(Check::not_run(name, stage, why.clone()));
                self.reviews
                    .push(json!({ "review": name, "verdict": null, "not_run": why }));
            }
        }
    }
}

/// Parts with the nets on their pins, for hazard detection.
fn part_views(d: &kicad_domain::SchematicDesign, nets: &[kicad_domain::NetInfo]) -> Vec<hazards::PartView> {
    let mut on: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for n in nets {
        for p in &n.pins {
            on.entry(p.reference.as_str()).or_default().insert(n.name.clone());
        }
    }
    let mut seen = BTreeSet::new();
    d.symbols
        .iter()
        .filter(|s| !s.reference.starts_with('#') && seen.insert(s.reference.clone()))
        .map(|s| hazards::PartView {
            reference: s.reference.clone(),
            lib_id: s.library_id.clone(),
            value: s.value.clone(),
            description: s.properties.get("Description").cloned().unwrap_or_default(),
            nets: on
                .get(s.reference.as_str())
                .map(|n| n.iter().cloned().collect())
                .unwrap_or_default(),
        })
        .collect()
}

#[tool_router(router = readiness_router, vis = "pub(crate)")]
impl KicadAiServer {
    #[tool(
        name = "design_readiness",
        description = "Is the design done? One verdict for the whole design and one per stage (schematic, parts, \
placement, routing, rules, fabrication, safety): ready (every check ran, nothing blocks, every warning fixed or \
accepted), candidate (usable, but warnings remain or a check could not run), blocked (something must be fixed: \
each with its code, the tool that fixes it, and whether retrying helps), or needs_input (only the user can \
answer: an undeclared mains or battery net, a part with no value). Runs sch_review, bom_review (ratings, part \
identity), and pcb_review (DRC, layout, intent, estimates, hazards) on the sessions given, lists every check \
and whether it ran, and the next three things to do. The verdict covers these checks only; it never says a \
design works or is safe. record: true keeps it in the project's journal. Read-only."
    )]
    pub async fn design_readiness(&self, Parameters(args): Parameters<DesignReadinessArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if args.session_id.is_none() && args.board_session_id.is_none() {
            return envelope::error(
                &cid,
                &bad("give session_id (the schematic), board_session_id (the board), or both"),
            );
        }
        let mut acc = Gathered::default();
        let mut dir = None;
        match &args.session_id {
            Some(id) => {
                if let Ok(s) = self.session(id).await {
                    dir = Some(project_dir(s.document_path()));
                }
                let r = self
                    .sch_review(Parameters(super::SchReviewArgs {
                        session_id: id.clone(),
                        sheet: None,
                        record: false,
                    }))
                    .await;
                acc.take("sch_review", &r, Stage::Schematic);
                let r = self
                    .bom_review(Parameters(super::BomReviewArgs {
                        session_id: id.clone(),
                        record: false,
                    }))
                    .await;
                acc.take("bom_review", &r, Stage::Parts);
            }
            None => {
                acc.checks.push(Check::not_run(
                    "sch_review",
                    Stage::Schematic,
                    "no schematic session given (session_id)",
                ));
                acc.checks.push(Check::not_run(
                    "bom_review",
                    Stage::Parts,
                    "no schematic session given (session_id)",
                ));
            }
        }
        match &args.board_session_id {
            Some(id) => {
                if let Ok(b) = self.board(id).await {
                    dir = Some(project_dir(b.document_path()));
                }
                let r = self
                    .pcb_review(Parameters(super::pcb_tools::PcbReviewArgs {
                        session_id: id.clone(),
                        schematic_path: None,
                        currents: vec![],
                        stitch_cell_mm: None,
                        return_via_mm: None,
                        record: false,
                    }))
                    .await;
                acc.take("pcb_review", &r, Stage::Routing);
            }
            None => acc.checks.push(Check::not_run(
                "pcb_review",
                Stage::Routing,
                "no board session given (board_session_id)",
            )),
        }
        let Some(dir) = dir else {
            return envelope::error(&cid, &bad("no open session has that id (session_status lists them)"));
        };
        let mut v = readiness_value(&dir, &acc.items, &acc.checks, &acc.fingerprints);
        v["reviews"] = json!(acc.reviews);
        v["fabrication"] =
            json!("pcb_fab_package runs its own checks (outline, silkscreen, holes, BOM lines, DRC) before it exports");
        let provenance: Vec<kicad_domain::Provenance> = acc
            .provenance
            .into_iter()
            .filter_map(|p| serde_json::from_value(p).ok())
            .collect();
        envelope::ok(&cid, v, provenance, vec![])
    }

    #[tool(
        name = "readiness_accept",
        description = "Accept a warning the user has looked at and decided is fine, so it no longer keeps the design \
from ready: by its code and object as a readiness block lists them, with the user's reason (and who). Kept in the \
project's .thingsvu/accepted.json and journal, and listed as accepted in every verdict. The acceptance lapses when \
the object changes (a part moved, a net rerouted). Only warnings can be accepted: blocking findings are fixed, and \
hazards are declared (pcb_intent_plan). remove: true takes an acceptance back. Call it only on the user's word."
    )]
    pub async fn readiness_accept(&self, Parameters(args): Parameters<ReadinessAcceptArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        let result = async {
            let code = args.code.trim();
            if code.is_empty() || code.len() > 80 {
                return Err(bad("code is the warning's code, as listed"));
            }
            if !args.remove && args.reason.trim().is_empty() {
                return Err(bad("give the user's reason for accepting it"));
            }
            if args.reason.len() > 500 || args.object.len() > 200 {
                return Err(bad("reason is at most 500 characters, object 200"));
            }
            if let Some(e) = findings::entry(code) {
                match e.weight {
                    Weight::Blocks => {
                        return Err(bad(format!(
                            "{code} blocks the design and cannot be accepted; fix it ({})",
                            e.fix
                        )))
                    }
                    Weight::Asks => {
                        return Err(bad(format!(
                            "{code} needs the user's answer, not an acceptance: {}",
                            e.fix
                        )))
                    }
                    _ => {}
                }
            } else if !["drc:", "erc:", "fab:"].iter().any(|p| code.starts_with(p)) {
                return Err(bad(format!("{code} is not a finding code the tools emit")));
            }
            // The object as it is now, so the acceptance lapses when it changes.
            let (dir, fingerprint, prov) = if let Ok(b) = self.board(&args.session_id).await {
                let data = b.read().await?;
                (
                    project_dir(b.document_path()),
                    board_fingerprints(&data).get(&args.object).cloned(),
                    super::pcb_tools::board_provenance(&b),
                )
            } else {
                let s = self.session(&args.session_id).await?;
                let d = self.project_design(&s).await?;
                (
                    project_dir(s.document_path()),
                    design_fingerprints(&d).get(&args.object).cloned(),
                    super::live(&s),
                )
            };
            let path = accepted_path(&dir);
            let mut file: AcceptedFile = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            file.version = 1;
            let before = file.accepted.len();
            file.accepted.retain(|a| !(a.code == code && a.object == args.object));
            if args.remove {
                if file.accepted.len() == before {
                    return Err(bad(format!("{code} on '{}' is not accepted", args.object)));
                }
            } else {
                file.accepted.push(Acceptance {
                    code: code.to_owned(),
                    object: args.object.clone(),
                    reason: args.reason.trim().to_owned(),
                    by: args.by.clone().unwrap_or_else(|| "user".into()),
                    at: kicad_domain::stamp::utc_now(),
                    fingerprint: fingerprint.clone(),
                });
            }
            if let Some(d) = path.parent() {
                std::fs::create_dir_all(d).map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?;
            }
            std::fs::write(&path, serde_json::to_string_pretty(&file).unwrap_or_default())
                .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot write {}: {e}", path.display())))?;
            Ok::<_, ToolError>((file, fingerprint.is_some(), prov))
        }
        .await;
        match result {
            Ok((file, tracked, prov)) => envelope::ok(
                &cid,
                json!({
                    "accepted": file.accepted,
                    "removed": args.remove,
                    "lapses_when_changed": tracked,
                    "note": if tracked { "It lapses when the object changes." } else { "The object is not one the reviews track by its state, so it stays accepted until removed." },
                }),
                prov,
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "journal_list",
        description = "Read the project's journal (.thingsvu/journal.jsonl): every applied plan with what it \
changed, the checks it ran and their results, DRC before and after, what the server assumed and what it \
skipped, the KiCad version and provider, the files' hashes, and the checkpoint if one was taken; plus \
recorded reviews and verdicts (record: true) and accepted warnings. Newest first; filter by tool, kind \
(apply, review, accept), since, until, or object (a part, net, or plan id). Read-only."
    )]
    pub async fn journal_list(&self, Parameters(args): Parameters<JournalListArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let dir = match (&args.session_id, &args.project_path) {
            (Some(id), None) => match self.project_dir_of(id).await {
                Some(d) => d,
                None => return envelope::error(&cid, &bad(format!("no session '{id}'"))),
            },
            (None, Some(p)) => {
                let p = PathBuf::from(p);
                if p.is_dir() {
                    p
                } else {
                    project_dir(&p)
                }
            }
            _ => return envelope::error(&cid, &bad("give session_id or project_path")),
        };
        let filter = journal::Filter {
            tool: args.tool.clone(),
            kind: args.kind.clone(),
            since: args.since.clone(),
            until: args.until.clone(),
            object: args.object.clone(),
            limit: args.limit.unwrap_or(50).clamp(1, 500),
        };
        let (entries, bad_lines) = journal::read(&dir, &filter);
        let file = journal::dir(&dir).join(journal::FILE);
        envelope::ok(
            &cid,
            json!({
                "journal": file.display().to_string(),
                "exists": file.is_file(),
                "entries": entries,
                "unreadable_lines": bad_lines,
                "enabled": !self.state.options.no_journal,
            }),
            vec![],
            vec![],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_circuit_counts_as_a_change_only_when_applied() {
        let applies = |tool, args: Value| is_apply(tool, args.as_object().unwrap());
        assert!(applies("sch_create_demo_circuit", json!({ "apply": true })));
        assert!(!applies("sch_create_demo_circuit", json!({ "apply": false })));
        assert!(!applies("sch_create_demo_circuit", json!({})));
        assert!(applies("pcb_apply_plan", json!({})));
        assert!(!applies("pcb_move_plan", json!({ "apply": true })));
    }
}
