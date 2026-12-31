// SPDX-License-Identifier: GPL-3.0-or-later
//! What happens around an apply: `sch_apply_plan` and `pcb_apply_plan` with `save` and `check`
//! save the document and report only the ERC or DRC findings that are new, in the same call, and a
//! call repeated with its key gets the first one's answer.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kicad_cli_runner::compare::{drc_findings, erc_findings, new_findings, Finding};
use kicad_cli_runner::erc::ErcReport;
use kicad_cli_runner::pcb::DrcReport;
use kicad_domain::{ErrorCode, ResultState, ToolError};
use kicad_session::{AnySession, BoardSession};
use rmcp::model::CallToolResult;
use serde_json::{json, Value};
use sha2::Digest as _;

use super::KicadAiServer;

/// How many new findings an answer lists.
const LISTED: usize = 30;

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// An apply that was made: its session, its key, and what it answered.
pub(super) struct Applied {
    session_id: String,
    key: String,
    answer: Value,
}

/// The document a plan changes.
#[derive(Clone)]
pub(super) enum Target {
    Schematic(Arc<AnySession>),
    Board(Arc<BoardSession>),
}

/// What the caller wants done with a change that was applied.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Then {
    pub save: bool,
    pub check: bool,
}

enum Report {
    Erc(ErcReport),
    Drc(DrcReport),
}

impl Report {
    fn findings(&self) -> Vec<Finding<'_>> {
        match self {
            Report::Erc(r) => erc_findings(r),
            Report::Drc(r) => drc_findings(r),
        }
    }

    fn unrouted(&self) -> Option<usize> {
        match self {
            Report::Erc(_) => None,
            Report::Drc(r) => Some(r.unconnected_items.len()),
        }
    }
}

fn finding_json(f: &Finding) -> Value {
    let mut v = json!({
        "type": f.kind,
        "severity": f.severity,
        "description": f.description,
        "items": f.items.iter().map(|i| json!({
            "what": i.description,
            "at": i.at.map(|(x, y)| json!({ "x": x, "y": y })),
        })).collect::<Vec<_>>(),
    });
    if !f.sheet.is_empty() {
        v["sheet"] = f.sheet.into();
    }
    v
}

/// The findings that are new, with those that were there before only counted.
fn check_json(tool: &str, before: &Report, after: &Report) -> Value {
    let findings = after.findings();
    let new = new_findings(&before.findings(), &findings);
    let count = |list: &[Finding], severity: &str| list.iter().filter(|f| f.severity == severity).count();
    let mut v = json!({
        "state": "done",
        "tool": tool,
        "new_errors": count(&new, "error"),
        "new_warnings": count(&new, "warning"),
        "new": new.iter().take(LISTED).map(finding_json).collect::<Vec<_>>(),
        "known": findings.len() - new.len(),
        "errors": count(&findings, "error"),
        "warnings": count(&findings, "warning"),
    });
    if new.len() > LISTED {
        v["note"] = format!("{} more new findings are not listed", new.len() - LISTED).into();
    }
    if let (Some(b), Some(a)) = (before.unrouted(), after.unrouted()) {
        v["unrouted"] = json!({ "before": b, "after": a });
    }
    v
}

impl Target {
    pub(super) fn id(&self) -> &str {
        match self {
            Target::Schematic(s) => s.id(),
            Target::Board(b) => b.id(),
        }
    }

    fn document(&self) -> &Path {
        match self {
            Target::Schematic(s) => s.document_path(),
            Target::Board(b) => b.document_path(),
        }
    }

    fn check_name(&self) -> &'static str {
        match self {
            Target::Schematic(_) => "ERC",
            Target::Board(_) => "DRC",
        }
    }

    fn check_tool(&self) -> &'static str {
        match self {
            Target::Schematic(_) => "sch_run_erc",
            Target::Board(_) => "pcb_run_drc",
        }
    }

    fn save_tool(&self) -> &'static str {
        match self {
            Target::Schematic(_) => "sch_save",
            Target::Board(_) => "pcb_save",
        }
    }

    /// The files a save of the document can write, with their hashes.
    fn files(&self) -> BTreeMap<PathBuf, String> {
        let document = self.document();
        let mut paths = vec![document.to_owned(), document.with_extension("kicad_pro")];
        match self {
            Target::Schematic(_) => {
                if let Ok(sheets) = kicad_sexpr::hierarchy::load(document) {
                    paths.extend(sheets.files.into_values().map(|(path, _)| path));
                }
            }
            Target::Board(_) => paths.push(document.with_extension("kicad_dru")),
        }
        paths
            .into_iter()
            .filter_map(|p| std::fs::read(&p).ok().map(|bytes| (p, sha256_hex(&bytes))))
            .collect()
    }
}

impl KicadAiServer {
    /// ERC on a snapshot of the schematic as it is now, so the user's file is not touched.
    pub(super) async fn run_erc(&self, cid: &str, session: &AnySession) -> Result<ErcReport, ToolError> {
        let cli = session
            .cli()
            .cloned()
            .ok_or_else(|| ToolError::new(ErrorCode::ErcUnavailable, "no matching kicad-cli install"))?;
        let dir = self.scratch_dir(session.id(), "erc", cid)?;
        let result = async {
            let copy = session.save_copy(&dir).await?;
            bring_library_tables(session.document_path(), &dir);
            kicad_cli_runner::erc::run_erc(&cli, &copy, &dir.join("erc.json"), Duration::from_secs(180))
                .await
                .map_err(|e| ToolError::new(ErrorCode::ErcUnavailable, e.to_string()))
        }
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    async fn check_now(&self, cid: &str, target: &Target) -> Result<Report, ToolError> {
        match target {
            Target::Schematic(s) => self.run_erc(cid, s).await.map(Report::Erc),
            Target::Board(b) => self.run_drc(cid, b, false, true).await.map(Report::Drc),
        }
    }

    /// The lock that keeps applies to one session apart, so that a repeated call waits for the
    /// first one's answer and no other change falls between a check before and the one after.
    async fn turn_of(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut turns = self.state.apply_turns.lock().await;
        turns.entry(session_id.to_owned()).or_default().clone()
    }

    /// Runs `apply` once for its key, then saves and checks as asked.
    pub(super) async fn apply_then(
        &self,
        cid: &str,
        target: &Target,
        plan_id: &str,
        key: &str,
        then: Then,
        apply: impl Future<Output = CallToolResult>,
    ) -> CallToolResult {
        let turn = self.turn_of(target.id()).await;
        let _turn = turn.lock().await;
        if let Some(answer) = self.earlier_answer(target, plan_id, key, then).await {
            return answer;
        }
        // Nothing is run for a plan that cannot be applied.
        let planned = self.has_plan(target, plan_id).await;
        let files = if then.save && planned {
            target.files()
        } else {
            BTreeMap::new()
        };
        let before = match then.check && planned && !self.compares_drc_itself(plan_id).await {
            true => Some(self.check_now(cid, target).await),
            false => None,
        };
        let mut result = apply.await;
        let Some(mut answer) = result.structured_content.clone().filter(|a| a["ok"] == true) else {
            return result;
        };
        if then.save || then.check {
            self.finish(cid, target, then, &files, before, &mut answer).await;
        }
        // A board change always notes its check; it is only for those who asked.
        for drc in ["/result/drc", "/result/swap/drc"] {
            if let Some(drc) = answer.pointer_mut(drc).and_then(Value::as_object_mut) {
                drc.remove("check");
            }
        }
        result.content = vec![rmcp::model::ContentBlock::text(answer.to_string())];
        result.structured_content = Some(answer.clone());
        self.state.applied.lock().await.insert(
            plan_id.to_owned(),
            Applied {
                session_id: target.id().to_owned(),
                key: key.to_owned(),
                answer,
            },
        );
        result
    }

    /// The answer of an earlier call with the same plan and key.
    async fn earlier_answer(&self, target: &Target, plan_id: &str, key: &str, then: Then) -> Option<CallToolResult> {
        let applied = self.state.applied.lock().await;
        let earlier = applied
            .get(plan_id)
            .filter(|a| a.key == key && a.session_id == target.id())?;
        let mut answer = earlier.answer.clone();
        let body = &answer["result"];
        let mut warnings = vec![
            "replayed: this idempotency key was used before; this is the first answer, and nothing was done again"
                .to_owned(),
        ];
        for (asked, name, tool) in [
            (then.save, "save", target.save_tool()),
            (then.check, "check", target.check_tool()),
        ] {
            if asked && body.get(name).is_none() {
                warnings.push(format!(
                    "the first call did not ask for {name}, so it was not done; use {tool}"
                ));
            }
        }
        if let Some(list) = answer["warnings"].as_array_mut() {
            list.extend(warnings.into_iter().map(Value::from));
        }
        Some(CallToolResult::structured(answer))
    }

    /// Drops what is kept for a session that was closed.
    pub(super) async fn forget_applies(&self, session_id: &str) {
        self.state
            .applied
            .lock()
            .await
            .retain(|_, a| a.session_id != session_id);
        self.state.apply_turns.lock().await.remove(session_id);
    }

    async fn has_plan(&self, target: &Target, plan_id: &str) -> bool {
        if plan_id.starts_with("repairplan-") {
            return self.state.repairs.lock().await.contains_key(plan_id);
        }
        match target {
            Target::Schematic(_) => self.state.plans.lock().await.get(plan_id).is_some(),
            Target::Board(_) => self.state.pending_updates.lock().await.contains_key(plan_id),
        }
    }

    /// Saves and checks after an apply that worked, and says in `answer` what came of each.
    async fn finish(
        &self,
        cid: &str,
        target: &Target,
        then: Then,
        files_before: &BTreeMap<PathBuf, String>,
        before: Option<Result<Report, ToolError>>,
        answer: &mut Value,
    ) {
        let (save_tool, check_tool, check_name) = (target.save_tool(), target.check_tool(), target.check_name());
        let mut warnings = Vec::new();
        let mut failed = false;
        // A change that was rolled back, or that failed its own checks, is not written to the file.
        let worked = answer["result_state"] == json!(ResultState::Done);
        let mut save = Value::Null;
        let mut check = Value::Null;
        if !worked {
            let kept = answer["result"]["applied"] != false;
            let why = if kept {
                "the change did not pass its checks; see problems and verification"
            } else {
                "the change was taken back"
            };
            if then.save {
                save = json!({ "state": "not_run", "why": why });
                if kept {
                    warnings.push(format!("not saved: {why}. {save_tool} saves it as it is"));
                }
            }
            if then.check {
                check = json!({ "state": "not_run", "why": why });
            }
        } else {
            if then.save {
                save = match self.save_target(target).await {
                    Ok((zones_refilled, more)) => {
                        warnings.extend(more);
                        saved_json(target, files_before, zones_refilled)
                    }
                    Err(e) => {
                        failed = true;
                        warnings.push(format!("applied, but not saved: {}; try {save_tool}", e.message));
                        json!({ "state": "failed", "why": e.message })
                    }
                };
            }
            if then.check {
                check = self.check_after(cid, target, before, &mut answer["result"]).await;
                if check["state"] != "done" {
                    failed = true;
                    warnings.push(format!(
                        "applied, but {check_name} could not be compared with before: {}; try {check_tool}",
                        check["why"].as_str().unwrap_or_default()
                    ));
                } else if check["new_errors"].as_u64().unwrap_or(0) > 0 {
                    warnings.push(format!(
                        "{check_name} has {} new error(s) since the plan was made; see check.new",
                        check["new_errors"]
                    ));
                }
            }
        }
        let body = &mut answer["result"];
        if save["state"] == "saved" {
            drop_save_advice(body);
        }
        for (key, value) in [("save", save), ("check", check)] {
            if !value.is_null() {
                body[key] = value;
            }
        }
        if failed {
            answer["result_state"] = json!(ResultState::Partial);
        }
        if let Some(list) = answer["warnings"].as_array_mut() {
            list.extend(warnings.into_iter().map(Value::from));
        }
    }

    /// Saves the document. A board's pours are filled first: DRC looks at fresh ones, so the file
    /// must hold them too. Returns whether that was done, and what else to tell.
    async fn save_target(&self, target: &Target) -> Result<(bool, Vec<String>), ToolError> {
        match target {
            Target::Schematic(s) => s.save().await.map(|()| (false, vec![])),
            // Its rules are written when they are applied.
            Target::Board(b) if !b.is_live() => Ok((false, vec![])),
            Target::Board(b) => {
                let refill = !b.read().await?.zones.is_empty();
                self.save_board(b, refill).await.map(|warnings| (refill, warnings))
            }
        }
    }

    async fn check_after(
        &self,
        cid: &str,
        target: &Target,
        before: Option<Result<Report, ToolError>>,
        body: &mut Value,
    ) -> Value {
        let result = match before {
            // The apply ran DRC before and after by itself.
            None => return own_drc(body, target.check_tool()),
            Some(Err(e)) => Err(e),
            Some(Ok(before)) => self
                .check_now(cid, target)
                .await
                .map(|after| check_json(target.check_tool(), &before, &after)),
        };
        result.unwrap_or_else(|e| json!({ "state": "failed", "why": e.message }))
    }
}

/// The check from the comparison that a board change made of itself. The list moves there, so that
/// the answer holds it once.
fn own_drc(body: &mut Value, tool: &str) -> Value {
    let Some(drc) = body.get_mut("drc").and_then(Value::as_object_mut) else {
        return json!({ "state": "failed", "why": "DRC could not be run before and after the change" });
    };
    let mut check = drc.remove("check").unwrap_or_else(|| json!({}));
    drc.remove("new_violations");
    drc.remove("new_violations_note");
    check["tool"] = tool.into();
    check
}

/// A DRC before and after, for the answer's `check`.
pub(super) fn drc_check(before: &DrcReport, after: &DrcReport) -> Value {
    check_json("pcb_run_drc", &Report::Drc(before.clone()), &Report::Drc(after.clone()))
}

fn saved_json(target: &Target, before: &BTreeMap<PathBuf, String>, zones_refilled: bool) -> Value {
    let document = target.document();
    let folder = document.parent().unwrap_or(Path::new("."));
    let now = target.files();
    let name = |p: &Path| {
        p.strip_prefix(folder)
            .unwrap_or(p)
            .display()
            .to_string()
            .replace('\\', "/")
    };
    let mut v = json!({
        "state": "saved",
        "file": document.display().to_string(),
        "sha256": now.get(document),
        "changed": now.iter()
            .filter(|(p, hash)| before.get(*p) != Some(hash))
            .map(|(p, hash)| json!({ "file": name(p), "sha256": hash }))
            .collect::<Vec<_>>(),
    });
    if zones_refilled {
        v["zones_refilled"] = true.into();
    }
    v
}

/// Takes the advice to save out of an answer whose change is saved.
fn drop_save_advice(body: &mut Value) {
    let advises = |v: &Value| v.as_str().is_some_and(|s| s.contains("_save"));
    if let Some(list) = body.get_mut("next").and_then(Value::as_array_mut) {
        list.retain(|v| !advises(v));
    }
    if let Some(map) = body.as_object_mut() {
        for key in ["next", "undo", "note"] {
            if map.get(key).is_some_and(advises) {
                map.remove(key);
            }
        }
    }
}

/// Gives a copy of a document its project's library tables, with the project's folder written out:
/// without them ERC and DRC say of every part from the project's own library that it is missing.
pub(super) fn bring_library_tables(document: &Path, copy: &Path) {
    let Some(folder) = document.parent() else { return };
    let root = folder.display().to_string().replace('\\', "/");
    for table in ["sym-lib-table", "fp-lib-table"] {
        if let Ok(text) = std::fs::read_to_string(folder.join(table)) {
            let _ = std::fs::write(copy.join(table), text.replace("${KIPRJMOD}", &root));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_is_the_known_one() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_check_lists_what_is_new_and_counts_the_rest() {
        let report = |kinds: &[&str], open: usize| {
            let violation = |k: &&str| json!({ "type": k, "description": k, "severity": "error", "items": [] });
            let text = json!({
                "kicad_version": "11.0.0",
                "violations": kinds.iter().map(violation).collect::<Vec<_>>(),
                "unconnected_items": vec![violation(&"unconnected_items"); open],
            });
            DrcReport::parse(&text.to_string()).unwrap()
        };
        let check = drc_check(
            &report(&["clearance", "courtyard"], 5),
            &report(&["clearance", "drill"], 3),
        );
        assert_eq!(check["new"].as_array().unwrap().len(), 1, "{check}");
        assert_eq!(check["new"][0]["type"], "drill");
        assert_eq!(
            (&check["new_errors"], &check["known"], &check["errors"]),
            (&json!(1), &json!(1), &json!(2))
        );
        assert_eq!(check["unrouted"], json!({ "before": 5, "after": 3 }));
    }

    #[test]
    fn a_saved_change_is_not_told_to_be_saved() {
        let mut body = json!({
            "next": "Check with pcb_review or pcb_render, then save with pcb_save.",
            "undo": "one undo step in the PCB editor (Ctrl+Z)",
        });
        drop_save_advice(&mut body);
        assert_eq!(body, json!({ "undo": "one undo step in the PCB editor (Ctrl+Z)" }));
        let mut body = json!({ "next": ["route their nets", "then save with pcb_save"] });
        drop_save_advice(&mut body);
        assert_eq!(body["next"], json!(["route their nets"]));
    }

    #[test]
    fn the_project_folder_is_written_into_copied_library_tables() {
        let dir = std::env::temp_dir().join(format!("thingsvu-tables-{}", std::process::id()));
        let (project, copy) = (dir.join("project"), dir.join("copy"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(project.join("sym-lib-table"), "(uri \"${KIPRJMOD}/own.kicad_sym\")").unwrap();
        bring_library_tables(&project.join("a.kicad_sch"), &copy);
        let text = std::fs::read_to_string(copy.join("sym-lib-table")).unwrap();
        assert_eq!(
            text,
            format!(
                "(uri \"{}/own.kicad_sym\")",
                project.display().to_string().replace('\\', "/")
            )
        );
        assert!(!copy.join("fp-lib-table").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
