// SPDX-License-Identifier: GPL-3.0-or-later
//! The intent tools (Phase 20.2): `pcb_intent_plan` sets what each net class needs and derives
//! its rules; `pcb_intent` reads the intent and says which derived rules are stale. The intent is
//! kept in `<project>/.thingsvu/intent.json` (X1); the rules go through the rules plan.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kicad_domain::intent::{self, ClassIntent, IntentFile, Limits};
use kicad_domain::rules::{self, ClassField, MinField};
use kicad_domain::{ErrorCode, ToolError};
use kicad_session::BoardSession;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    bad_arg, board_provenance, envelope, rule_change_json, rules_fingerprint, KicadAiServer, PendingUpdate, PendingWork,
};

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum IntentKindArg {
    /// A supply: amps, temperature_rise_c (default 10); max_drop_mv, source, loads kept for estimates.
    Power,
    /// Single-ended controlled impedance: z0_ohm, tolerance_pct (default 10).
    Impedance,
    /// A differential pair: zdiff_ohm, tolerance_pct, gap_mm, max_skew_mm, max_uncoupled_mm.
    DiffPair,
    /// Lengths: max_mm, min_mm, match_tolerance_mm.
    Length,
    /// A net poured on layers.
    Plane,
    /// Mains or high voltage: volts (working; RMS with ac: true), where (internal,
    /// external_uncoated, external_coated). Clearance and creepage to every other net from
    /// IPC-2221 Table 6-1.
    HighVoltage,
    /// Nothing beyond the board's rules.
    Default,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DeclarationKindArg {
    /// The nets are a battery's (give protected, and how in protection; volts for the ratings check).
    Battery,
    /// The nets or parts only look like a hazard (give the reason).
    LowVoltage,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeclarationArg {
    pub kind: DeclarationKindArg,
    #[serde(default)]
    pub nets: Vec<String>,
    #[serde(default)]
    pub patterns: Vec<String>,
    /// Parts (references), for low_voltage.
    #[serde(default)]
    pub parts: Vec<String>,
    /// Why: required for low_voltage.
    #[serde(default)]
    pub reason: Option<String>,
    /// Battery: whether it is protected (required).
    #[serde(default)]
    pub protected: Option<bool>,
    /// Battery: how (a protection IC, a fuse, a reverse-polarity FET).
    #[serde(default)]
    pub protection: Option<String>,
    /// Battery: its voltage.
    #[serde(default)]
    pub volts: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClassIntentArg {
    /// The net class (made when it is not on the board).
    pub class: String,
    pub kind: IntentKindArg,
    /// Nets put in the class by name.
    #[serde(default)]
    pub nets: Vec<String>,
    /// Wildcard patterns put in the class (`/USB_D*`).
    #[serde(default)]
    pub patterns: Vec<String>,
    #[serde(default)]
    pub amps: Option<f64>,
    #[serde(default)]
    pub temperature_rise_c: Option<f64>,
    #[serde(default)]
    pub max_drop_mv: Option<f64>,
    /// The pad feeding the rail, REF.PAD.
    #[serde(default)]
    pub source: Option<String>,
    /// Pads drawing from it, REF.PAD.
    #[serde(default)]
    pub loads: Vec<String>,
    #[serde(default)]
    pub z0_ohm: Option<f64>,
    #[serde(default)]
    pub zdiff_ohm: Option<f64>,
    #[serde(default)]
    pub tolerance_pct: Option<f64>,
    #[serde(default)]
    pub gap_mm: Option<f64>,
    #[serde(default)]
    pub max_skew_mm: Option<f64>,
    #[serde(default)]
    pub max_uncoupled_mm: Option<f64>,
    #[serde(default)]
    pub max_mm: Option<f64>,
    #[serde(default)]
    pub min_mm: Option<f64>,
    #[serde(default)]
    pub match_tolerance_mm: Option<f64>,
    /// The copper layers a plane is poured on.
    #[serde(default)]
    pub layers: Vec<String>,
    /// Power: the rail's voltage (for the ratings check). High voltage: the working voltage.
    #[serde(default)]
    pub volts: Option<f64>,
    /// High voltage: AC (volts is RMS; the peak is used).
    #[serde(default)]
    pub ac: Option<bool>,
    /// High voltage: internal, external_uncoated (default), or external_coated.
    #[serde(default, rename = "where")]
    pub where_: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbIntentPlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Intents to set; a class already in the intent is replaced. Give neither this nor
    /// remove_classes to derive the kept intent again (after a stackup change).
    #[serde(default)]
    pub classes: Vec<ClassIntentArg>,
    /// Classes whose intent is dropped (their derived rules go; the net class stays).
    #[serde(default)]
    pub remove_classes: Vec<String>,
    /// Declarations to add (Phase 22.3): battery nets, or nets and parts that only look like a
    /// hazard (low_voltage, with a reason). One declaration per net clears its hazard.
    #[serde(default)]
    pub declare: Vec<DeclarationArg>,
    /// Drop the declarations that name these nets, patterns, or parts.
    #[serde(default)]
    pub remove_declarations: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbIntentArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
}

/// An intent plan waiting to be applied: the rules it implies and the file it writes.
pub struct IntentPending {
    pub rules: rules::RulesPlan,
    pub file: IntentFile,
    pub path: PathBuf,
}

/// Where a board's project keeps its intent.
pub fn intent_path(board: &BoardSession) -> PathBuf {
    board
        .document_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
        .join(".thingsvu")
        .join("intent.json")
}

pub fn read_intent(path: &Path) -> Result<Option<IntentFile>, ToolError> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| {
            ToolError::new(
                ErrorCode::InvalidArgument,
                format!("{} cannot be read ({e}); fix or delete it", path.display()),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ToolError::new(
            ErrorCode::KicadError,
            format!("cannot read {}: {e}", path.display()),
        )),
    }
}

/// Writes the intent file beside its old one, keeping that as `.bak`.
pub fn write_intent(path: &Path, file: &IntentFile) -> Result<(), ToolError> {
    let kerr =
        |e: std::io::Error| ToolError::new(ErrorCode::KicadError, format!("cannot write {}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(kerr)?;
    }
    if path.exists() {
        std::fs::copy(path, path.with_extension("json.bak")).map_err(kerr)?;
    }
    let tmp = path.with_extension("json.new");
    let text = serde_json::to_string_pretty(file).unwrap_or_default();
    std::fs::write(&tmp, text).map_err(kerr)?;
    std::fs::rename(&tmp, path).map_err(kerr)
}

fn class_intent(a: &ClassIntentArg) -> Result<ClassIntent, ToolError> {
    let mut v = serde_json::to_value(json!({
        "class": a.class.trim(),
        "nets": a.nets,
        "patterns": a.patterns,
    }))
    .unwrap_or_default();
    let kind = match a.kind {
        IntentKindArg::Power => json!({ "kind": "power", "amps": a.amps, "temperature_rise_c": a.temperature_rise_c,
            "max_drop_mv": a.max_drop_mv, "source": a.source, "loads": a.loads, "volts": a.volts }),
        IntentKindArg::HighVoltage => {
            json!({ "kind": "high_voltage", "volts": a.volts, "ac": a.ac, "where": a.where_ })
        }
        IntentKindArg::Impedance => {
            json!({ "kind": "impedance", "z0_ohm": a.z0_ohm, "tolerance_pct": a.tolerance_pct })
        }
        IntentKindArg::DiffPair => {
            json!({ "kind": "diff_pair", "zdiff_ohm": a.zdiff_ohm, "tolerance_pct": a.tolerance_pct,
            "gap_mm": a.gap_mm, "max_skew_mm": a.max_skew_mm, "max_uncoupled_mm": a.max_uncoupled_mm })
        }
        IntentKindArg::Length => json!({ "kind": "length", "max_mm": a.max_mm, "min_mm": a.min_mm,
            "match_tolerance_mm": a.match_tolerance_mm }),
        IntentKindArg::Plane => json!({ "kind": "plane", "layers": a.layers }),
        IntentKindArg::Default => json!({ "kind": "default" }),
    };
    // Values another kind takes are refused, so nothing given is silently ignored.
    let given: Vec<&str> = [
        ("amps", a.amps.is_some()),
        ("temperature_rise_c", a.temperature_rise_c.is_some()),
        ("max_drop_mv", a.max_drop_mv.is_some()),
        ("source", a.source.is_some()),
        ("loads", !a.loads.is_empty()),
        ("z0_ohm", a.z0_ohm.is_some()),
        ("zdiff_ohm", a.zdiff_ohm.is_some()),
        ("tolerance_pct", a.tolerance_pct.is_some()),
        ("gap_mm", a.gap_mm.is_some()),
        ("max_skew_mm", a.max_skew_mm.is_some()),
        ("max_uncoupled_mm", a.max_uncoupled_mm.is_some()),
        ("max_mm", a.max_mm.is_some()),
        ("min_mm", a.min_mm.is_some()),
        ("match_tolerance_mm", a.match_tolerance_mm.is_some()),
        ("layers", !a.layers.is_empty()),
        ("volts", a.volts.is_some()),
        ("ac", a.ac.is_some()),
        ("where", a.where_.is_some()),
    ]
    .into_iter()
    .filter(|(_, g)| *g)
    .map(|(n, _)| n)
    .collect();
    let kind_name = kind["kind"].as_str().unwrap_or_default().to_owned();
    let mut map = kind.as_object().cloned().unwrap_or_default();
    for g in given {
        if !map.contains_key(g) {
            return Err(bad_arg(format!("{}: {g} is not used by a {kind_name} intent", a.class)));
        }
    }
    map.retain(|_, v| !v.is_null() && v != &json!([]));
    if let Value::Object(o) = &mut v {
        o.extend(map);
    }
    serde_json::from_value(v).map_err(|e| bad_arg(format!("{}: {e}", a.class)))
}

fn declaration(a: &DeclarationArg) -> Result<intent::Declaration, ToolError> {
    let kind = match a.kind {
        DeclarationKindArg::Battery => {
            let protected = a.protected.ok_or_else(|| {
                bad_arg("a battery declaration says whether it is protected (protected: true or false)")
            })?;
            intent::DeclarationKind::Battery {
                protected,
                protection: a.protection.clone().unwrap_or_default(),
                volts: a.volts,
            }
        }
        DeclarationKindArg::LowVoltage => {
            if a.protected.is_some() || a.protection.is_some() || a.volts.is_some() {
                return Err(bad_arg(
                    "protected, protection, and volts belong to a battery declaration",
                ));
            }
            intent::DeclarationKind::LowVoltage
        }
    };
    let reason = a.reason.clone().unwrap_or_default();
    if reason.len() > 500 || a.protection.as_ref().is_some_and(|p| p.len() > 500) {
        return Err(bad_arg("reason and protection are at most 500 characters"));
    }
    Ok(intent::Declaration {
        nets: a.nets.clone(),
        patterns: a.patterns.clone(),
        parts: a.parts.clone(),
        kind,
        reason: reason.trim().to_owned(),
        at: kicad_domain::stamp::utc_now(),
    })
}

/// The board's limits from its rules.
pub(crate) fn limits(state: &rules::RulesState) -> Limits {
    let min = |f: MinField, d: f64| state.minimums.get(&f).map(|v| v.to_mm()).unwrap_or(d);
    let default = state.class(rules::DEFAULT_CLASS);
    let class = |f: ClassField, d: f64| default.and_then(|c| c.values.get(&f)).map(|v| v.to_mm()).unwrap_or(d);
    Limits {
        min_track_mm: min(MinField::TrackWidth, 0.0).max(0.0),
        min_clearance_mm: class(ClassField::Clearance, min(MinField::Clearance, 0.2)),
        via_mm: (class(ClassField::ViaDiameter, 0.6), class(ClassField::ViaDrill, 0.3)),
    }
}

impl KicadAiServer {
    /// The intent, derived now from the board's stackup, with what is stale.
    async fn intent_now(
        &self,
        board: &Arc<BoardSession>,
    ) -> Result<Option<(IntentFile, intent::Derivation, Vec<(String, String)>, rules::RulesState)>, ToolError> {
        let Some(file) = read_intent(&intent_path(board))? else {
            return Ok(None);
        };
        let state = board.read_rules().await?;
        let stackup = board.stackup().await?;
        let (now, _) = intent::derive(&file.classes, &stackup, &limits(&state));
        let stale = intent::stale(file.derived.as_ref(), &now, &state);
        Ok(Some((file, now, stale, state)))
    }

    /// For pcb_autoroute_plan by_intent (Phase 20.4): refuses while a pair with intent is not
    /// routed and locked; otherwise leaves pairs and plane nets alone. Says what it did.
    pub(crate) async fn intent_route_scope(
        &self,
        board: &Arc<BoardSession>,
        data: &kicad_domain::board::Board,
        args: &mut super::PcbAutorouteArgs,
    ) -> Result<(Value, Vec<(String, Vec<String>)>), ToolError> {
        let file = read_intent(&intent_path(board))?.ok_or_else(|| {
            bad_arg("the board has no intent yet: set it with pcb_intent_plan, or route without by_intent")
        })?;
        let state = board.read_rules().await?;
        let pairs = intent::intent_pairs(data, &file.classes, &state);
        let mut not_ready = Vec::new();
        let mut leave = Vec::new();
        for (class, p) in &pairs {
            let tracks: Vec<_> = data.tracks.iter().filter(|t| t.net == p.p || t.net == p.n).collect();
            let sides = [&p.p, &p.n].iter().all(|n| tracks.iter().any(|t| &&t.net == n));
            if !sides || tracks.iter().any(|t| !t.locked) {
                not_ready.push(format!(
                    "{} ({class}: {})",
                    p.name,
                    if !sides { "not routed" } else { "not locked" }
                ));
            }
            leave.push(p.p.clone());
            leave.push(p.n.clone());
        }
        if !not_ready.is_empty() {
            return Err(bad_arg(format!(
                "route these pairs first with pcb_diff_pair_plan (from waypoints, locked: true), or lock them with pcb_track_edit_plan: {}",
                not_ready.join(", ")
            )));
        }
        // Classes kept on the layers where their class width meets the intent: power on the outer
        // layers (inner copper is thinner), an impedance where its derived width is the class's.
        let stackup = board.stackup().await?;
        let (derived, _) = intent::derive(&file.classes, &stackup, &limits(&state));
        let copper = stackup.copper_layers();
        let outer: Vec<String> = [copper.first(), copper.last()]
            .into_iter()
            .flatten()
            .map(|s| s.to_string())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut kept_on = Vec::new();
        for (c, d) in file.classes.iter().zip(&derived.classes) {
            let layers: Vec<String> = match c.intent {
                intent::IntentKind::Power { .. } => outer.clone(),
                intent::IntentKind::Impedance { .. } => {
                    let w = d.class_values_mm.get("track_width").copied().unwrap_or(0.0);
                    d.layers
                        .iter()
                        .filter(|v| (v.width_mm - w).abs() <= w * 0.05)
                        .map(|v| v.layer.clone())
                        .collect()
                }
                _ => continue,
            };
            if !layers.is_empty() && layers.len() < copper.len() {
                kept_on.push((c.class.clone(), layers));
            }
        }
        let mut planes = Vec::new();
        let mut lengths = Vec::new();
        for c in &file.classes {
            let nets: Vec<String> = data
                .nets
                .iter()
                .filter(|n| intent::class_of(&state, n) == c.class)
                .cloned()
                .collect();
            match c.intent {
                intent::IntentKind::Plane { .. } => planes.extend(nets),
                intent::IntentKind::Length { .. } => lengths.push(c.class.clone()),
                _ => {}
            }
        }
        for n in leave.iter().chain(&planes) {
            if !args.exclude_nets.contains(n) {
                args.exclude_nets.push(n.clone());
            }
        }
        args.nets.retain(|n| !args.exclude_nets.contains(n));
        Ok((
            json!({
                "pairs_kept": pairs.iter().map(|(_, p)| p.name.clone()).collect::<Vec<_>>(),
                "classes_kept_on_layers": kept_on.iter().map(|(c, l)| json!({ "class": c, "layers": l })).collect::<Vec<_>>(),
                "plane_nets_left_for_pours": planes,
                "length_classes_to_match": lengths,
                "note": "Pairs stay as routed and locked; plane nets are left for pours (pcb_zone_plan); the rest is routed at its classes' widths, power and impedance classes only on the layers where that width meets their intent. Match lengths afterwards with pcb_length_match_plan, then check with pcb_review.",
            }),
            kept_on,
        ))
    }

    /// For pcb_review (Phase 20.5): the board checked against its intent, if it has one.
    pub(crate) async fn intent_findings(
        &self,
        board: &Arc<BoardSession>,
        data: &kicad_domain::board::Board,
    ) -> Result<Option<Vec<kicad_domain::board::BoardIssue>>, ToolError> {
        let Some((file, now, stale, state)) = self.intent_now(board).await? else {
            return Ok(None);
        };
        let stackup = board.stackup().await?;
        let via_mm = stackup.thickness_mm();
        let mut reports = Vec::new();
        for (class, pair) in intent::intent_pairs(data, &file.classes, &state) {
            let d = now.classes.iter().find(|c| c.class == class);
            let lv = d.and_then(|d| d.layers.first());
            let w = lv.map(|v| v.width_mm).unwrap_or(0.2);
            let g = lv.and_then(|v| v.gap_mm).unwrap_or(0.2);
            let delay = data
                .copper_layers
                .first()
                .and_then(|l| stackup.geometry(l))
                .map(|g| g.line(w, None).delay_ps_per_mm)
                .unwrap_or(6.0);
            let skew = file
                .classes
                .iter()
                .find(|c| c.class == class)
                .and_then(|c| match &c.intent {
                    intent::IntentKind::DiffPair { max_skew_mm, .. } => *max_skew_mm,
                    _ => None,
                })
                .unwrap_or(1000.0);
            reports.push(kicad_domain::diff_pairs::measure(
                data,
                &pair,
                kicad_domain::Nm((w * 1e6) as i64),
                kicad_domain::Nm((g * 1e6) as i64),
                via_mm,
                delay,
                skew,
            ));
        }
        let mut issues = intent::check(data, &file.classes, &now, &state, &stackup, &reports, via_mm);
        for (class, why) in stale {
            issues.push(kicad_domain::board::BoardIssue {
                code: "INTENT_STALE",
                severity: kicad_domain::Severity::Warning,
                message: format!("{class}: {why}; run pcb_intent_plan again to derive its rules"),
                references: vec![class],
            });
        }
        Ok(Some(issues))
    }
}

fn derived_json(d: &intent::ClassDerived) -> Value {
    serde_json::to_value(d).unwrap_or_default()
}

#[tool_router(router = intent_router, vis = "pub(crate)")]
impl KicadAiServer {
    #[tool(
        name = "pcb_intent_plan",
        description = "Say what each group of nets needs, and get the rules that follow, on every layer. This is the \
first tool for routing rules: per net class, kind power (amps, temperature_rise_c: widths per layer by IPC-2221, \
vias per layer change), impedance (z0_ohm, tolerance_pct: widths per layer from the stackup), diff_pair \
(zdiff_ohm, gap_mm, max_skew_mm, max_uncoupled_mm: width and gap per layer, skew and uncoupled rules), length \
(max_mm, min_mm, match_tolerance_mm), plane (layers), high_voltage (volts, ac, where: internal, external_uncoated, \
external_coated; clearance and creepage to every other net from IPC-2221 Table 6-1, as thingsvu:<class>:clearance \
and :creepage rules DRC checks), or default; nets and patterns put nets in the class. declare adds battery \
declarations (protected: true or false, protection, volts) and low_voltage ones (nets or parts that only look like \
a hazard, with a reason); each clears pcb_review's HAZARD_UNDECLARED for its nets. Declare only what the user said. \
Every derived value comes with its formula and inputs. The plan lists the rules it implies: net class \
values, assignments, and custom DRC rules named thingsvu:<class>:…, so KiCad's DRC checks them. Apply with \
pcb_apply_plan: the rules are written (as pcb_rules_plan's are) and the intent kept in the project's \
.thingsvu/intent.json. After a stackup change, plan again: pcb_intent says what is stale. Then route pairs \
with pcb_diff_pair_plan and lock them, and pcb_autoroute_plan with by_intent; pcb_review checks the routing \
against the intent. pcb_impedance, pcb_rules_plan, pcb_diff_pair_plan, and pcb_length_match_plan are the \
lower-level tools this uses."
    )]
    pub async fn pcb_intent_plan(&self, Parameters(args): Parameters<PcbIntentPlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let path = intent_path(&board);
            let stored = read_intent(&path)?;
            if args.classes.is_empty()
                && args.remove_classes.is_empty()
                && args.declare.is_empty()
                && args.remove_declarations.is_empty()
                && stored.is_none()
            {
                return Err(bad_arg(
                    "the board has no intent yet: give classes (intents to set) or declare",
                ));
            }
            // With neither, the intent kept is derived again (after a stackup change).
            let mut file = stored.unwrap_or_default();
            let before = file.clone();
            for name in &args.remove_classes {
                if !file.classes.iter().any(|c| &c.class == name) {
                    return Err(bad_arg(format!("class {name} has no intent")));
                }
                file.classes.retain(|c| &c.class != name);
            }
            for a in &args.classes {
                let c = class_intent(a)?;
                match file.classes.iter_mut().find(|x| x.class == c.class) {
                    Some(x) => *x = c,
                    None => file.classes.push(c),
                }
            }
            for name in &args.remove_declarations {
                let before = file.declarations.len();
                file.declarations
                    .retain(|d| !(d.nets.contains(name) || d.patterns.contains(name) || d.parts.contains(name)));
                if file.declarations.len() == before {
                    return Err(bad_arg(format!("no declaration names {name}")));
                }
            }
            for d in &args.declare {
                file.declarations.push(declaration(d)?);
            }
            let state = board.read_rules().await?;
            let data = board.read().await?;
            let stackup = board.stackup().await?;
            let mut findings = intent::validate(&file.classes, &data.nets, &stackup)?;
            findings.extend(intent::validate_declarations(
                &file.declarations,
                &file.classes,
                &data.nets,
            )?);
            let (derivation, more) = intent::derive(&file.classes, &stackup, &limits(&state));
            findings.extend(more);
            let stale_before = intent::stale(before.derived.as_ref(), &derivation, &state);
            // The rules the intent implies.
            let mut request = rules::RulesRequest::default();
            for d in &derivation.classes {
                let mut values = intent::class_fields(d);
                if state.class(&d.class).is_none() && values.is_empty() {
                    // A class with no derived values is made like the Default class.
                    if let Some(def) = state.class(rules::DEFAULT_CLASS) {
                        if let Some(v) = def.values.get(&ClassField::Clearance) {
                            values.insert(ClassField::Clearance, *v);
                        }
                    }
                    if values.is_empty() {
                        values.insert(ClassField::Clearance, kicad_domain::Nm(200_000));
                    }
                }
                if d.class != rules::DEFAULT_CLASS {
                    request.classes.push(rules::ClassRequest {
                        name: d.class.clone(),
                        priority: None,
                        values,
                    });
                }
            }
            for c in &file.classes {
                for n in &c.nets {
                    request.assign.push(rules::AssignRequest {
                        net: Some(n.clone()),
                        pattern: None,
                        class: c.class.clone(),
                    });
                }
                for p in &c.patterns {
                    request.assign.push(rules::AssignRequest {
                        net: None,
                        pattern: Some(p.clone()),
                        class: c.class.clone(),
                    });
                }
            }
            request.custom_rules = intent::custom_rules(&file.classes, &derivation);
            // Derived rules no longer wanted: those of removed classes, and old ones of kept classes.
            let wanted: Vec<&str> = request.custom_rules.iter().map(|r| r.name.as_str()).collect();
            let ours: Vec<String> = before
                .classes
                .iter()
                .chain(&file.classes)
                .map(|c| intent::rule_prefix(&c.class))
                .collect();
            request.remove_custom_rules = state
                .custom_rules
                .iter()
                .filter(|r| ours.iter().any(|p| r.name.starts_with(p.as_str())) && !wanted.contains(&r.name.as_str()))
                .map(|r| r.name.clone())
                .collect();
            let plan = match rules::plan_rules(&state, &data.nets, &request) {
                Ok(p) => p,
                Err(e) if e.message.contains("already as asked") => rules::RulesPlan {
                    changes: Vec::new(),
                    warnings: Vec::new(),
                },
                Err(e) => return Err(e),
            };
            file.derived = Some(derivation.clone());
            file.version = intent::VERSION;
            Ok::<_, ToolError>((
                file,
                derivation,
                findings,
                stale_before,
                plan,
                rules_fingerprint(&state),
                path,
            ))
        }
        .await;
        let (file, derivation, findings, stale_before, plan, fp, path) = match result {
            Ok(r) => r,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan_id = self.next_pcb_plan_id();
        let mut warnings: Vec<String> = findings.iter().map(|f| f.message.clone()).collect();
        warnings.extend(plan.warnings.iter().cloned());
        let body = json!({
            "plan_id": plan_id,
            "kind": "intent",
            "can_apply": true,
            "intent": file.classes,
            "assumed": findings
                .iter()
                .filter(|f| f.code == "INTENT_DEFAULT_STACKUP")
                .map(|f| f.message.clone())
                .chain(std::iter::once("each derived value uses the formula and inputs listed with it".to_owned()))
                .collect::<Vec<_>>(),
            "declarations": file.declarations,
            "derived": derivation.classes.iter().map(derived_json).collect::<Vec<_>>(),
            "findings": findings,
            "stale_before": stale_before.iter().map(|(c, w)| json!({ "class": c, "why": w })).collect::<Vec<_>>(),
            "rule_changes": plan.changes.iter().map(rule_change_json).collect::<Vec<_>>(),
            "intent_file": path.display().to_string(),
            "note": "Nothing has changed. Apply with pcb_apply_plan after the user confirms: the rules change on the board and the intent is kept in the intent file.",
        });
        self.state.pending_updates.lock().await.insert(
            plan_id,
            PendingUpdate {
                session_id: board.id().to_owned(),
                fingerprint: fp,
                applied_with: None,
                work: PendingWork::Intent(Box::new(IntentPending {
                    rules: plan,
                    file,
                    path,
                })),
            },
        );
        envelope::ok(&cid, body, board_provenance(&board), warnings)
    }

    #[tool(
        name = "pcb_intent",
        description = "Read the board's design intent (what each net class needs, from the project's \
.thingsvu/intent.json), the rules it gives with the board's stackup now (per layer, with formulas), which \
nets each class holds, its pairs and whether they are routed and locked, and what is stale: rules derived \
from an older stackup, a class value changed by hand, a derived rule missing. Read-only; change it with \
pcb_intent_plan."
    )]
    pub async fn pcb_intent(&self, Parameters(args): Parameters<PcbIntentArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let now = self.intent_now(&board).await?;
            let data = board.read().await?;
            Ok::<_, ToolError>((now, data))
        }
        .await;
        match result {
            Ok((None, _)) => envelope::ok(
                &cid,
                json!({ "intent": [], "intent_file": intent_path(&board).display().to_string(),
                        "note": "No intent yet: set it with pcb_intent_plan (power, impedance, diff_pair, length, plane)." }),
                board_provenance(&board),
                vec![],
            ),
            Ok((Some((file, now, stale, state)), data)) => {
                let mut members: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for n in &data.nets {
                    members.entry(intent::class_of(&state, n)).or_default().push(n.clone());
                }
                let pairs: Vec<Value> = intent::intent_pairs(&data, &file.classes, &state)
                    .into_iter()
                    .map(|(class, p)| {
                        let tracks: Vec<_> = data.tracks.iter().filter(|t| t.net == p.p || t.net == p.n).collect();
                        json!({
                            "class": class, "pair": p.name, "p": p.p, "n": p.n,
                            "routed": !tracks.is_empty(),
                            "locked": !tracks.is_empty() && tracks.iter().all(|t| t.locked),
                        })
                    })
                    .collect();
                let classes: Vec<Value> = file
                    .classes
                    .iter()
                    .zip(&now.classes)
                    .map(|(c, d)| {
                        json!({
                            "intent": c,
                            "nets": members.get(&c.class).cloned().unwrap_or_default(),
                            "derived": derived_json(d),
                        })
                    })
                    .collect();
                envelope::ok(
                    &cid,
                    json!({
                        "classes": classes,
                        "pairs": pairs,
                        "stale": stale.iter().map(|(c, w)| json!({ "class": c, "why": w })).collect::<Vec<_>>(),
                        "intent_file": intent_path(&board).display().to_string(),
                    }),
                    board_provenance(&board),
                    stale.iter().map(|(c, w)| format!("{c}: {w}")).collect(),
                )
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }
}
