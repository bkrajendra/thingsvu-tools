// SPDX-License-Identifier: GPL-3.0-or-later
//! Repair plans (Phase 22.4, G4; Y4): `sch_repair_plan` and `pcb_repair_plan` turn review findings
//! into one plan made of the existing plans, only for fixes with a single right answer. Applied
//! with the usual sch_apply_plan or pcb_apply_plan: each step is planned again just before it is
//! applied (the earlier steps change the design), then the review runs again and every finding is
//! reported `fixed`, `remaining`, or `new`. One round by default, at most three, stopping when a
//! round fixes nothing. Locked items are never touched.

use std::collections::{BTreeMap, BTreeSet};

use kicad_domain::findings::Item;
use kicad_domain::repair::{self, Repair};
use kicad_domain::{ErrorCode, ToolError};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::readiness_tools::{body, project_dir};
use super::{envelope, KicadAiServer};

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, m)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepairPlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Only the findings with these codes (default: every repairable finding of a fresh review).
    #[serde(default)]
    pub codes: Vec<String>,
    /// Rounds of repair and review when applied: 1 (default) to 3. Rounds stop when one fixes nothing.
    #[serde(default)]
    pub rounds: Option<u32>,
}

/// A repair plan waiting to be applied.
#[derive(Debug, Clone)]
pub struct RepairPending {
    pub session_id: String,
    pub board: bool,
    pub codes: Vec<String>,
    pub rounds: u32,
    pub applied: Option<(String, Value)>,
}

/// One step: the tool and its arguments, and the findings it is for.
struct Step {
    repair: Repair,
    tool: &'static str,
    args: Value,
    fixes: Vec<Item>,
}

fn key_of(i: &Item) -> Value {
    json!({ "code": i.code, "objects": i.objects })
}

impl KicadAiServer {
    /// The review's findings now: the board's (pcb_review), or the schematic's and its parts'.
    async fn review_items(&self, session_id: &str, board: bool) -> Result<Vec<Item>, ToolError> {
        let mut out = Vec::new();
        let results = if board {
            vec![
                self.pcb_review(Parameters(super::pcb_tools::PcbReviewArgs {
                    session_id: session_id.to_owned(),
                    schematic_path: None,
                    currents: vec![],
                    stitch_cell_mm: None,
                    return_via_mm: None,
                    record: false,
                }))
                .await,
            ]
        } else {
            vec![
                self.sch_review(Parameters(super::SchReviewArgs {
                    session_id: session_id.to_owned(),
                    sheet: None,
                    record: false,
                }))
                .await,
                self.bom_review(Parameters(super::BomReviewArgs {
                    session_id: session_id.to_owned(),
                    record: false,
                }))
                .await,
            ]
        };
        for r in results {
            let env = r.structured_content.clone().unwrap_or_default();
            if env["ok"].as_bool() != Some(true) {
                return Err(ToolError::new(
                    ErrorCode::KicadError,
                    format!(
                        "the review could not run: {}",
                        env["error"]["message"].as_str().unwrap_or("unknown error")
                    ),
                ));
            }
            let rd = &env["result"]["readiness"];
            for k in ["blocking", "needs_input", "warnings", "informs"] {
                if let Ok(list) = serde_json::from_value::<Vec<Item>>(rd[k].clone()) {
                    out.extend(list);
                }
            }
        }
        Ok(out)
    }

    /// The steps for `repairs`, with what is left to the user.
    async fn steps_for(
        &self,
        session_id: &str,
        repairs: BTreeMap<Repair, Vec<Item>>,
    ) -> Result<(Vec<Step>, Vec<Value>), ToolError> {
        let mut steps = Vec::new();
        let mut manual = Vec::new();
        for (r, fixes) in repairs {
            let sid = session_id.to_owned();
            match r {
                Repair::SchFootprint => {
                    // The footprint the library symbol names, where it names exactly one.
                    let session = self.session(session_id).await?;
                    let design = self.project_design(&session).await?;
                    let dir = project_dir(session.document_path());
                    let libs = kicad_session::symbols::SymbolLibraries::discover(self.installs().await, Some(&dir));
                    let mut assign = Vec::new();
                    let mut assigned = BTreeSet::new();
                    for f in &fixes {
                        for reference in &f.objects {
                            let Some(s) = design.symbols.iter().find(|s| &s.reference == reference) else {
                                continue;
                            };
                            let named = libs
                                .get(&s.library_id)
                                .ok()
                                .map(|d| d.entry.footprint.trim().to_owned());
                            match named.filter(|n| n.contains(':') && !n.contains(' ')) {
                                Some(fp) => {
                                    if assigned.insert(reference.clone()) {
                                        assign.push(json!({ "reference": reference, "footprint": fp }));
                                    }
                                }
                                None => manual.push(json!({
                                    "code": "REPAIR_NOT_AUTOMATIC",
                                    "finding": f.code, "objects": [reference],
                                    "fix": "fp_search, then sch_footprint_plan (assign)",
                                    "message": format!("{reference}'s library symbol {} names no single footprint; choose one", s.library_id),
                                })),
                            }
                        }
                    }
                    if !assign.is_empty() {
                        steps.push(Step {
                            repair: r,
                            tool: r.tool(),
                            args: json!({ "session_id": sid, "assign": assign }),
                            fixes,
                        });
                    }
                }
                Repair::SchDeclutter | Repair::SchAnnotate | Repair::PcbIntent => steps.push(Step {
                    repair: r,
                    tool: r.tool(),
                    args: json!({ "session_id": sid }),
                    fixes,
                }),
                Repair::PcbSilkTidy => steps.push(Step {
                    repair: r,
                    tool: r.tool(),
                    args: json!({ "session_id": sid, "allow_locked": false }),
                    fixes,
                }),
                Repair::PcbFootprintUpdate => steps.push(Step {
                    repair: r,
                    tool: r.tool(),
                    args: json!({ "session_id": sid, "mismatched": true, "allow_locked": false }),
                    fixes,
                }),
                Repair::PcbTrackCleanup => steps.push(Step {
                    repair: r,
                    tool: r.tool(),
                    args: json!({ "session_id": sid, "cleanup": ["dangling_vias", "zero_length", "duplicates"] }),
                    fixes,
                }),
                Repair::PcbTrackWidth => {
                    // Each unlocked track narrower than its intent's width on its layer, widened to it.
                    let board = self.board(session_id).await?;
                    let Some(file) = super::pcb_tools::intent_tools::read_intent(
                        &super::pcb_tools::intent_tools::intent_path(&board),
                    )?
                    else {
                        continue;
                    };
                    let state = board.read_rules().await?;
                    let stackup = board.stackup().await?;
                    let data = board.read().await?;
                    let (derived, _) = kicad_domain::intent::derive(
                        &file.classes,
                        &stackup,
                        &super::pcb_tools::intent_tools::limits(&state),
                    );
                    let nets: BTreeSet<&String> = fixes.iter().flat_map(|f| f.objects.iter()).collect();
                    let mut locked = Vec::new();
                    for net in nets {
                        let class = kicad_domain::intent::class_of(&state, net);
                        let Some(d) = derived.classes.iter().find(|d| d.class == class) else {
                            continue;
                        };
                        for v in &d.layers {
                            let narrow: Vec<&kicad_domain::board::BoardTrack> = data
                                .tracks
                                .iter()
                                .filter(|t| {
                                    &t.net == net && t.layer == v.layer && t.width.to_mm() + 1e-4 < v.min_width_mm
                                })
                                .collect();
                            locked.extend(narrow.iter().filter(|t| t.locked).map(|t| t.id.clone()));
                            let ids: Vec<&String> = narrow.iter().filter(|t| !t.locked).map(|t| &t.id).collect();
                            if !ids.is_empty() {
                                steps.push(Step {
                                    repair: r,
                                    tool: r.tool(),
                                    args: json!({
                                        "session_id": sid,
                                        "select": { "ids": ids, "vias": false },
                                        "action": "set_width",
                                        "width_mm": v.width_mm,
                                    }),
                                    fixes: fixes.iter().filter(|f| f.objects.contains(net)).cloned().collect(),
                                });
                            }
                        }
                    }
                    if !locked.is_empty() {
                        manual.push(json!({
                            "code": "REPAIR_NOT_AUTOMATIC",
                            "finding": "INTENT_WIDTH", "objects": locked,
                            "fix": "pcb_track_edit_plan (unlock), then pcb_repair_plan",
                            "message": "these narrow tracks are locked, and repairs never touch locked items",
                        }));
                    }
                }
            }
        }
        Ok((steps, manual))
    }

    /// Runs one planning tool by name with its arguments.
    async fn run_planner(&self, tool: &str, args: Value) -> CallToolResult {
        let cid = envelope::correlation_id();
        macro_rules! call {
            ($m:ident) => {
                match serde_json::from_value(args) {
                    Ok(a) => self.$m(Parameters(a)).await,
                    Err(e) => envelope::error(&cid, &bad(format!("{tool}: {e}"))),
                }
            };
        }
        match tool {
            "sch_footprint_plan" => call!(sch_footprint_plan),
            "sch_declutter_plan" => call!(sch_declutter_plan),
            "sch_annotate_plan" => call!(sch_annotate_plan),
            "pcb_silk_tidy_plan" => call!(pcb_silk_tidy_plan),
            "pcb_footprint_update_plan" => call!(pcb_footprint_update_plan),
            "pcb_intent_plan" => call!(pcb_intent_plan),
            "pcb_track_edit_plan" => call!(pcb_track_edit_plan),
            _ => envelope::error(&cid, &bad(format!("no planner {tool}"))),
        }
    }

    async fn repair_plan(&self, args: RepairPlanArgs, board: bool) -> CallToolResult {
        let cid = envelope::correlation_id();
        let rounds = args.rounds.unwrap_or(1);
        if !(1..=3).contains(&rounds) {
            return envelope::error(&cid, &bad("rounds is 1 to 3"));
        }
        let result = async {
            if board {
                self.board(&args.session_id).await?;
            } else {
                self.session(&args.session_id).await?;
            }
            let items = self.review_items(&args.session_id, board).await?;
            let wanted: Vec<Item> = items
                .into_iter()
                .filter(|i| args.codes.is_empty() || args.codes.contains(&i.code))
                .collect();
            let (repairs, manual_items) = repair::plan(&wanted, board);
            let (steps, mut manual) = self.steps_for(&args.session_id, repairs).await?;
            for i in manual_items {
                manual.push(json!({
                    "code": "REPAIR_NOT_AUTOMATIC",
                    "finding": i.code, "objects": i.objects, "fix": i.fix, "message": i.message,
                }));
            }
            // Each step planned now, to show what it would change; it is planned again when applied.
            let mut shown = Vec::new();
            for s in &steps {
                let r = self.run_planner(s.tool, s.args.clone()).await;
                let env = r.structured_content.clone().unwrap_or_default();
                shown.push(json!({
                    "repair": s.repair,
                    "tool": s.tool,
                    "arguments": s.args,
                    "for": s.fixes.iter().map(key_of).collect::<Vec<_>>(),
                    "preview": if env["ok"].as_bool() == Some(true) { env["result"].clone() } else { json!({ "not_possible": env["error"]["message"] }) },
                }));
            }
            Ok::<_, ToolError>((shown, manual))
        }
        .await;
        let (shown, manual) = match result {
            Ok(r) => r,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan_id = format!("repairplan-{}", self.next_pcb_plan_id().trim_start_matches("pcbplan-"));
        self.state.repairs.lock().await.insert(
            plan_id.clone(),
            RepairPending {
                session_id: args.session_id.clone(),
                board,
                codes: args.codes.clone(),
                rounds,
                applied: None,
            },
        );
        let apply_with = if board { "pcb_apply_plan" } else { "sch_apply_plan" };
        envelope::ok(
            &cid,
            json!({
                "plan_id": plan_id,
                "kind": "repair",
                "can_apply": !shown.is_empty(),
                "steps": shown,
                "not_automatic": manual,
                "rounds": rounds,
                "note": format!("Nothing has changed. Apply with {apply_with} after the user confirms: each step is planned again and applied in turn (never on locked items), then the review runs again and each finding is reported fixed, remaining, or new."),
            }),
            self.provenance_of(&args.session_id, board).await,
            vec![],
        )
    }

    /// Applies a repair plan (from sch_apply_plan or pcb_apply_plan).
    pub(super) async fn apply_repair(
        &self,
        session_id: &str,
        plan_id: &str,
        key: &str,
        checkpoint: Option<String>,
        keep_if_unverified: bool,
    ) -> CallToolResult {
        let cid = envelope::correlation_id();
        let pending = {
            let store = self.state.repairs.lock().await;
            match store.get(plan_id) {
                Some(p) => p.clone(),
                None => {
                    return envelope::error(
                        &cid,
                        &ToolError::new(ErrorCode::StalePlan, format!("no plan '{plan_id}'; make a new plan")),
                    )
                }
            }
        };
        if pending.session_id != session_id {
            return envelope::error(&cid, &bad(format!("{plan_id} belongs to another session")));
        }
        if let Some((used, result)) = &pending.applied {
            if used == key {
                let mut r = result.clone();
                r["replayed"] = true.into();
                return envelope::ok(
                    &cid,
                    r,
                    vec![],
                    vec!["replayed: this idempotency key was already applied; nothing was changed".into()],
                );
            }
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::StalePlan,
                    format!("{plan_id} was already applied (key {used}); make a new plan"),
                ),
            );
        }
        let mut checkpoint_json = Value::Null;
        if let (Some(label), true) = (&checkpoint, pending.board) {
            let board = match self.board(session_id).await {
                Ok(b) => b,
                Err(e) => return envelope::error(&cid, &e),
            };
            match self.checkpoint_before_apply(&board, label).await {
                Ok(c) => checkpoint_json = c,
                Err(e) => return envelope::error(&cid, &e),
            }
        }
        let first = match self.review_items(session_id, pending.board).await {
            Ok(i) => i,
            Err(e) => return envelope::error(&cid, &e),
        };
        let mut before = first.clone();
        let mut after = first.clone();
        let mut done = Vec::new();
        let mut problems = Vec::new();
        let mut rounds_run = 0;
        let mut all_verified = true;
        for round in 1..=pending.rounds {
            let wanted: Vec<Item> = before
                .iter()
                .filter(|i| pending.codes.is_empty() || pending.codes.contains(&i.code))
                .cloned()
                .collect();
            let (repairs, _) = repair::plan(&wanted, pending.board);
            if repairs.is_empty() {
                break;
            }
            let steps = match self.steps_for(session_id, repairs).await {
                Ok((s, _)) => s,
                Err(e) => {
                    problems.push(format!("round {round}: {}", e.message));
                    break;
                }
            };
            if steps.is_empty() {
                break;
            }
            rounds_run = round;
            for (n, s) in steps.iter().enumerate() {
                let planned = self.run_planner(s.tool, s.args.clone()).await;
                let pid = body(&planned).and_then(|b| b["plan_id"].as_str()).map(str::to_owned);
                let Some(pid) = pid else {
                    let why = planned
                        .structured_content
                        .as_ref()
                        .and_then(|e| e["error"]["message"].as_str())
                        .unwrap_or("no plan was made")
                        .to_owned();
                    done.push(
                        json!({ "round": round, "repair": s.repair, "tool": s.tool, "applied": false, "why": why }),
                    );
                    continue;
                };
                let step_key = format!("{key}-r{round}s{n}");
                let applied = if pending.board {
                    self.apply_plan_core(super::pcb_tools::PcbApplyArgs {
                        session_id: session_id.to_owned(),
                        plan_id: pid.clone(),
                        confirm: true,
                        idempotency_key: step_key,
                        keep_if_unverified,
                        checkpoint: None,
                        save: false,
                        check: false,
                    })
                    .await
                } else {
                    match self.session(session_id).await {
                        Ok(session) => self.apply_planned(&cid, &session, &pid, &step_key).await,
                        Err(e) => envelope::error(&cid, &e),
                    }
                };
                let env = applied.structured_content.clone().unwrap_or_default();
                let ok = env["ok"].as_bool() == Some(true);
                let verified = env["result"]["verified"].as_bool().unwrap_or(ok);
                all_verified &= ok && verified;
                if !ok {
                    problems.push(format!(
                        "{} ({}): {}",
                        s.tool,
                        pid,
                        env["error"]["message"].as_str().unwrap_or("failed")
                    ));
                }
                for p in env["result"]["problems"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p.as_str())
                {
                    problems.push(format!("{}: {p}", s.tool));
                }
                done.push(json!({
                    "round": round, "repair": s.repair, "tool": s.tool, "plan_id": pid,
                    "applied": ok, "result_state": env["result_state"], "verified": verified,
                    "for": s.fixes.iter().map(key_of).collect::<Vec<_>>(),
                }));
                if !ok {
                    break;
                }
            }
            after = match self.review_items(session_id, pending.board).await {
                Ok(i) => i,
                Err(e) => {
                    problems.push(format!("the review after round {round} could not run: {}", e.message));
                    break;
                }
            };
            let fixed = repair::compare(&before, &after)
                .iter()
                .filter(|o| o.result == "fixed")
                .count();
            if fixed == 0 || !problems.is_empty() {
                break;
            }
            before = after.clone();
        }
        let outcomes = repair::compare(&first, &after);
        let count = |r: &str| outcomes.iter().filter(|o| o.result == r).count();
        let body = json!({
            "applied": !done.is_empty(),
            "verified": all_verified && problems.is_empty(),
            "kind": "repair",
            "rounds_run": rounds_run,
            "steps": done,
            "outcomes": outcomes,
            "fixed": count("fixed"),
            "remaining": count("remaining"),
            "new": count("new"),
            "problems": problems,
            "checkpoint": checkpoint_json,
            "note": "Fixed means the review after the repair no longer reports it; the board or schematic is not saved (pcb_save or sch_save).",
        });
        if let Some(p) = self.state.repairs.lock().await.get_mut(plan_id) {
            p.applied = Some((key.to_owned(), body.clone()));
        }
        let state = if body["verified"].as_bool() == Some(true) {
            kicad_domain::ResultState::Done
        } else {
            kicad_domain::ResultState::Partial
        };
        let provenance = self.provenance_of(session_id, pending.board).await;
        envelope::ok_with_state(&cid, state, body, provenance, vec![])
    }

    async fn provenance_of(&self, session_id: &str, board: bool) -> Vec<kicad_domain::Provenance> {
        if board {
            self.board(session_id)
                .await
                .map(|b| super::pcb_tools::board_provenance(&b))
                .unwrap_or_default()
        } else {
            self.session(session_id)
                .await
                .map(|s| super::live(&s))
                .unwrap_or_default()
        }
    }
}

#[tool_router(router = repair_router, vis = "pub(crate)")]
impl KicadAiServer {
    #[tool(
        name = "pcb_repair_plan",
        description = "Plan the board's repairs from a fresh pcb_review (or only the codes given): silkscreen on pads or \
off the board (pcb_silk_tidy_plan), footprints that differ from their library (pcb_footprint_update_plan, \
mismatched), stale intent rules (pcb_intent_plan), tracks narrower than their intent (pcb_track_edit_plan \
set_width, unlocked tracks only), dangling vias and zero-length or duplicate tracks (clean-ups). Only fixes with a \
single right answer are made; every other finding is listed under not_automatic with the tool to use. Locked \
items are never touched. Returns a plan_id: apply it with pcb_apply_plan after the user confirms; each step is \
planned again and applied in turn (DRC before and after, rolled back if worse), then the review runs again and \
each finding is reported fixed, remaining, or new. rounds (1 to 3, default 1) repeats while a round fixes something."
    )]
    pub async fn pcb_repair_plan(&self, Parameters(args): Parameters<RepairPlanArgs>) -> CallToolResult {
        self.repair_plan(args, true).await
    }

    #[tool(
        name = "sch_repair_plan",
        description = "Plan the schematic's repairs from a fresh sch_review and bom_review (or only the codes given): a \
missing footprint where the library symbol names one (sch_footprint_plan), overlapping text (sch_declutter_plan), \
repeated or missing references (sch_annotate_plan). Only fixes with a single right answer are made; every other \
finding is listed under not_automatic with the tool to use. Returns a plan_id: apply it with sch_apply_plan after \
the user confirms; each step is planned again and applied in turn, then the reviews run again and each finding is \
reported fixed, remaining, or new. rounds (1 to 3, default 1)."
    )]
    pub async fn sch_repair_plan(&self, Parameters(args): Parameters<RepairPlanArgs>) -> CallToolResult {
        self.repair_plan(args, false).await
    }
}
