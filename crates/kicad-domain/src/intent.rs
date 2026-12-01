// SPDX-License-Identifier: GPL-3.0-or-later
//! Design intent per net class (Phase 20): what a group of nets needs (a current, an impedance,
//! a differential pair, a length, a plane), and the rules that follow from it, each derived value
//! with its formula and inputs. Intent is kept in `<project>/.thingsvu/intent.json` (X1); the
//! derived values go where KiCad has a place for them (net class values, `thingsvu:` custom
//! rules), so KiCad's own DRC checks them, and can always be derived again.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::board::{Board, BoardIssue};
use crate::diff_pairs::{find_pairs, Pair, PairReport};
use crate::geometry::{Nm, Point};
use crate::impedance::{StackLayer, Stackup};
use crate::layout_checks::width_for_current;
use crate::result::{ErrorCode, ToolError};
use crate::rules::{glob_matches, ClassField, ConstraintKind, CustomRule, RuleConstraint, RulesState, DERIVED_PREFIX};
use crate::validation::Severity;

/// The intent file's format.
pub const VERSION: u32 = 1;
/// Plating in a via barrel assumed for its current (IPC-2221 class 2: 25 µm).
pub const VIA_PLATING_MM: f64 = 0.025;

fn ten() -> f64 {
    10.0
}

/// What a class of nets needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IntentKind {
    /// A supply: its current and the temperature rise allowed. `source` and `loads` (pads as
    /// REF.PAD) and `max_drop_mv` are kept for the estimates (Phase 21).
    Power {
        amps: f64,
        #[serde(default = "ten")]
        temperature_rise_c: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_drop_mv: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        loads: Vec<String>,
        /// The rail's voltage, for the ratings check (Phase 22.5; else read from the net's name).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        volts: Option<f64>,
    },
    /// A single-ended controlled impedance.
    Impedance {
        z0_ohm: f64,
        #[serde(default = "ten")]
        tolerance_pct: f64,
    },
    /// A differential pair: its impedance, and how far its sides may differ and run apart.
    DiffPair {
        zdiff_ohm: f64,
        #[serde(default = "ten")]
        tolerance_pct: f64,
        /// The gap to design for (default: the board's clearance, at least 0.15 mm).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gap_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_skew_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_uncoupled_mm: Option<f64>,
    },
    /// Lengths: a longest, a shortest, and how closely the class's nets match each other.
    Length {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        match_tolerance_mm: Option<f64>,
    },
    /// A net poured on these layers (a ground or supply plane).
    Plane { layers: Vec<String> },
    /// Mains or high voltage (Phase 22.3): the working voltage (RMS when `ac`), and where the
    /// class is routed. Its clearance and creepage to every other net come from IPC-2221
    /// Table 6-1.
    HighVoltage {
        volts: f64,
        #[serde(default)]
        ac: bool,
        #[serde(default, rename = "where")]
        placement: HvPlacement,
    },
    /// Nothing beyond the board's own rules.
    Default,
}

impl IntentKind {
    pub fn name(&self) -> &'static str {
        match self {
            IntentKind::Power { .. } => "power",
            IntentKind::Impedance { .. } => "impedance",
            IntentKind::DiffPair { .. } => "diff_pair",
            IntentKind::Length { .. } => "length",
            IntentKind::Plane { .. } => "plane",
            IntentKind::HighVoltage { .. } => "high_voltage",
            IntentKind::Default => "default",
        }
    }
}

/// Where a high-voltage class is routed, for IPC-2221 Table 6-1's column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HvPlacement {
    /// Inner layers only (B1).
    Internal,
    /// Outer layers with no coating, up to 3050 m (B2).
    #[default]
    ExternalUncoated,
    /// Outer layers with conformal coating over the assembly (A5).
    ExternalCoated,
}

impl HvPlacement {
    fn column(self) -> &'static str {
        match self {
            HvPlacement::Internal => "B1 (internal conductors)",
            HvPlacement::ExternalUncoated => "B2 (external, uncoated, sea level to 3050 m)",
            HvPlacement::ExternalCoated => "A5 (external, conformal coating over the assembly)",
        }
    }
}

/// IPC-2221 Table 6-1 (B1, B2, A5), mm, by the upper voltage of each row (DC or AC peak).
const IPC2221_SPACING: [(f64, f64, f64, f64); 9] = [
    (15.0, 0.05, 0.1, 0.13),
    (30.0, 0.05, 0.1, 0.13),
    (50.0, 0.1, 0.6, 0.13),
    (100.0, 0.1, 0.6, 0.13),
    (150.0, 0.2, 0.6, 0.4),
    (170.0, 0.2, 1.25, 0.4),
    (250.0, 0.2, 1.25, 0.4),
    (300.0, 0.2, 1.25, 0.4),
    (500.0, 0.25, 2.5, 0.8),
];
/// Above 500 V: mm per volt over 500 V (B1, B2, A5).
const IPC2221_PER_VOLT: (f64, f64, f64) = (0.0025, 0.005, 0.00305);

/// The minimum conductor spacing for `peak_volts` (DC or AC peak), with the table row used.
pub fn ipc2221_spacing(peak_volts: f64, placement: HvPlacement) -> (f64, String) {
    let pick = |r: (f64, f64, f64)| match placement {
        HvPlacement::Internal => r.0,
        HvPlacement::ExternalUncoated => r.1,
        HvPlacement::ExternalCoated => r.2,
    };
    let mut lower = 0.0;
    for (upper, b1, b2, a5) in IPC2221_SPACING {
        if peak_volts <= upper {
            let mm = pick((b1, b2, a5));
            let from = if lower == 0.0 { 0.0 } else { lower + 1.0 };
            return (
                mm,
                format!(
                    "IPC-2221 Table 6-1, {}, row {from}-{upper} V: {mm} mm",
                    placement.column()
                ),
            );
        }
        lower = upper;
    }
    let (_, b1, b2, a5) = IPC2221_SPACING[8];
    let base = pick((b1, b2, a5));
    let per = pick(IPC2221_PER_VOLT);
    let mm = base + (peak_volts - 500.0) * per;
    (
        mm,
        format!(
            "IPC-2221 Table 6-1, {}, above 500 V: {base} mm + {per} mm/V x ({peak_volts:.0} - 500) V = {mm:.2} mm",
            placement.column()
        ),
    )
}

/// What a declaration says about its nets (Phase 22.3): a battery, or that the nets are not a
/// hazard after all (with a reason).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeclarationKind {
    Battery {
        /// Whether the battery is protected (over-current, reverse polarity; for lithium cells
        /// over-charge and over-discharge), and how.
        protected: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        protection: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        volts: Option<f64>,
    },
    LowVoltage,
}

/// A declaration about nets or parts, kept in the intent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Declaration {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<String>,
    /// Parts (references) it covers (low_voltage only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    #[serde(flatten)]
    pub kind: DeclarationKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub at: String,
}

impl Declaration {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            DeclarationKind::Battery { .. } => "battery",
            DeclarationKind::LowVoltage => "low_voltage",
        }
    }

    pub fn covers(&self, net: &str) -> bool {
        self.nets.iter().any(|n| n == net) || self.patterns.iter().any(|p| glob_matches(p, net))
    }
}

/// The intent of one net class, and the nets in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassIntent {
    /// The net class (made when it is not there).
    pub class: String,
    /// Nets assigned to the class by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<String>,
    /// Wildcard patterns assigned to the class (`/USB_D*`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<String>,
    #[serde(flatten)]
    pub intent: IntentKind,
}

/// One derived value on one layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerValue {
    pub layer: String,
    /// The width to route.
    pub width_mm: f64,
    /// The narrowest width that still meets the intent, and the widest (impedance only).
    pub min_width_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_gap_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_gap_mm: Option<f64>,
    /// The impedance at `width_mm` (and `gap_mm`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z_ohm: Option<f64>,
    /// How the value was found, with its inputs.
    pub formula: String,
}

/// What a class's intent gives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassDerived {
    pub class: String,
    pub kind: String,
    pub layers: Vec<LayerValue>,
    /// The net class's own values (mm): what the router and the editor use.
    pub class_values_mm: BTreeMap<String, f64>,
    /// Vias per layer change (power).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vias_per_change: Option<u32>,
    /// The custom rule names derived for the class.
    pub rules: Vec<String>,
    pub notes: Vec<String>,
}

/// What derivation gives for the whole board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Derivation {
    /// The stackup it was derived from, as a key (see [`stackup_key`]).
    pub stackup: String,
    pub classes: Vec<ClassDerived>,
}

/// The intent file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntentFile {
    pub version: u32,
    pub classes: Vec<ClassIntent>,
    /// What was derived when the intent was last applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived: Option<Derivation>,
    /// Batteries and low-voltage declarations (Phase 22.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<Declaration>,
}

impl Default for IntentFile {
    fn default() -> Self {
        IntentFile {
            version: VERSION,
            classes: Vec::new(),
            derived: None,
            declarations: Vec::new(),
        }
    }
}

/// The board's limits a derivation keeps to.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub min_track_mm: f64,
    pub min_clearance_mm: f64,
    /// The Default class's via (diameter, drill).
    pub via_mm: (f64, f64),
}

/// A finding of the derivation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IntentFinding {
    pub severity: Severity,
    pub code: &'static str,
    pub class: String,
    pub message: String,
}

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, m)
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn nm(mm: f64) -> i64 {
    (mm * 1e6).round() as i64
}

/// A key that changes when anything the derivation reads from the stackup changes.
pub fn stackup_key(stackup: &Stackup) -> String {
    stackup
        .layers
        .iter()
        .map(|l| match l {
            StackLayer::Copper { name, thickness_mm } => format!("{name}:{thickness_mm:.4}"),
            StackLayer::Dielectric {
                thickness_mm,
                epsilon_r,
                ..
            } => format!("d:{thickness_mm:.4}:{epsilon_r:.3}"),
        })
        .collect::<Vec<_>>()
        .join("|")
}

/// The current one via carries for `rise_c` (IPC-2221 internal-conductor rule on the plated barrel).
pub fn via_amps(drill_mm: f64, rise_c: f64) -> f64 {
    let area_mm2 = std::f64::consts::PI * (drill_mm + VIA_PLATING_MM) * VIA_PLATING_MM;
    let area_mil2 = area_mm2 / (0.0254 * 0.0254);
    0.024 * rise_c.powf(0.44) * area_mil2.powf(0.725)
}

/// The class a net is in, as KiCad resolves it: a direct assignment, then the first pattern that
/// matches, else `Default`.
pub fn class_of(state: &RulesState, net: &str) -> String {
    state
        .assignments
        .get(net)
        .and_then(|v| v.first().cloned())
        .or_else(|| {
            state
                .patterns
                .iter()
                .find(|(p, _)| glob_matches(p, net))
                .map(|(_, c)| c.clone())
        })
        .unwrap_or_else(|| "Default".to_owned())
}

/// The nets an intent names (by name and by pattern) among `nets`.
pub fn nets_of(intent: &ClassIntent, nets: &[String]) -> Vec<String> {
    nets.iter()
        .filter(|n| intent.nets.contains(n) || intent.patterns.iter().any(|p| glob_matches(p, n)))
        .cloned()
        .collect()
}

/// Checks an intent before anything is derived from it.
pub fn validate(classes: &[ClassIntent], nets: &[String], stackup: &Stackup) -> Result<Vec<IntentFinding>, ToolError> {
    let mut findings = Vec::new();
    let mut names = BTreeSet::new();
    let mut owner: BTreeMap<String, String> = BTreeMap::new();
    let copper = stackup.copper_layers();
    for c in classes {
        let name = c.class.trim();
        if name.is_empty() || name.len() > 64 || name.contains('\'') || name.contains('"') {
            return Err(bad(format!(
                "class name '{}' is empty, too long, or has a quote",
                c.class
            )));
        }
        if name == "Default" && !matches!(c.intent, IntentKind::Default | IntentKind::Length { .. }) {
            return Err(bad(
                "the Default class holds every net no class claims; give the intent to a class of its own",
            ));
        }
        if !names.insert(name.to_owned()) {
            return Err(bad(format!("class {name} has two intents")));
        }
        for n in &c.nets {
            if !nets.contains(n) {
                return Err(bad(format!("{name}: the board has no net '{n}' (use pcb_list_nets)")));
            }
        }
        for p in &c.patterns {
            if !nets.iter().any(|n| glob_matches(p, n)) {
                findings.push(IntentFinding {
                    severity: Severity::Warning,
                    code: "INTENT_PATTERN_EMPTY",
                    class: name.to_owned(),
                    message: format!("{name}: the pattern '{p}' matches no net on the board yet"),
                });
            }
        }
        for n in nets_of(c, nets) {
            if let Some(other) = owner.insert(n.clone(), name.to_owned()) {
                return Err(bad(format!("{n} is in two intents: {other} and {name}")));
            }
        }
        let pct = |p: f64| (1.0..=50.0).contains(&p);
        match &c.intent {
            IntentKind::Power {
                amps,
                temperature_rise_c,
                ..
            } => {
                if !(*amps > 0.0 && *amps <= 100.0) || !(1.0..=100.0).contains(temperature_rise_c) {
                    return Err(bad(format!(
                        "{name}: amps is above 0 and at most 100, temperature_rise_c 1 to 100"
                    )));
                }
                if stackup.source == "default" {
                    findings.push(IntentFinding {
                        severity: Severity::Warning,
                        code: "INTENT_DEFAULT_STACKUP",
                        class: name.to_owned(),
                        message: format!("{name}: the board names no stackup, so KiCad's default copper (35 µm) is assumed; set it with pcb_stackup_plan"),
                    });
                }
            }
            IntentKind::Impedance { z0_ohm, tolerance_pct } => {
                if !(20.0..=150.0).contains(z0_ohm) || !pct(*tolerance_pct) {
                    return Err(bad(format!("{name}: z0_ohm is 20 to 150, tolerance_pct 1 to 50")));
                }
            }
            IntentKind::DiffPair {
                zdiff_ohm,
                tolerance_pct,
                gap_mm,
                max_skew_mm,
                max_uncoupled_mm,
            } => {
                if !(40.0..=200.0).contains(zdiff_ohm) || !pct(*tolerance_pct) {
                    return Err(bad(format!("{name}: zdiff_ohm is 40 to 200, tolerance_pct 1 to 50")));
                }
                if gap_mm.is_some_and(|g| !(0.05..=2.0).contains(&g))
                    || max_skew_mm.is_some_and(|s| !(0.0..=100.0).contains(&s))
                    || max_uncoupled_mm.is_some_and(|s| !(0.0..=1000.0).contains(&s))
                {
                    return Err(bad(format!(
                        "{name}: gap_mm is 0.05 to 2, max_skew_mm 0 to 100, max_uncoupled_mm 0 to 1000"
                    )));
                }
                let members = nets_of(c, nets);
                let pairs = find_pairs(&members);
                let paired: BTreeSet<&String> = pairs.iter().flat_map(|p| [&p.p, &p.n]).collect();
                let lonely: Vec<&String> = members.iter().filter(|n| !paired.contains(n)).collect();
                if !lonely.is_empty() {
                    return Err(bad(format!(
                        "{name}: {} have no partner in the class (a pair is two nets named …+/…- or …P/…N); add the other side or move them to another class",
                        lonely.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                    )));
                }
            }
            IntentKind::Length {
                max_mm,
                min_mm,
                match_tolerance_mm,
            } => {
                if max_mm.is_none() && min_mm.is_none() && match_tolerance_mm.is_none() {
                    return Err(bad(format!("{name}: give max_mm, min_mm, or match_tolerance_mm")));
                }
                if let (Some(lo), Some(hi)) = (min_mm, max_mm) {
                    if lo >= hi {
                        return Err(bad(format!("{name}: min_mm is below max_mm")));
                    }
                }
            }
            IntentKind::Plane { layers } => {
                if layers.is_empty() {
                    return Err(bad(format!("{name}: a plane names its layers")));
                }
                for l in layers {
                    if !copper.contains(&l.as_str()) {
                        return Err(bad(format!(
                            "{name}: {l} is not a copper layer of the board ({})",
                            copper.join(", ")
                        )));
                    }
                }
            }
            IntentKind::HighVoltage { volts, .. } => {
                if !(*volts > 0.0 && *volts <= 10_000.0) {
                    return Err(bad(format!("{name}: volts is above 0 and at most 10000")));
                }
            }
            IntentKind::Default => {}
        }
    }
    Ok(findings)
}

/// Checks the declarations against the board's nets and the classes.
pub fn validate_declarations(
    declarations: &[Declaration],
    classes: &[ClassIntent],
    nets: &[String],
) -> Result<Vec<IntentFinding>, ToolError> {
    let mut findings = Vec::new();
    for d in declarations {
        let what = d.kind_name();
        if d.nets.is_empty() && d.patterns.is_empty() && d.parts.is_empty() {
            return Err(bad(format!("a {what} declaration names nets, patterns, or parts")));
        }
        if matches!(d.kind, DeclarationKind::LowVoltage) && d.reason.trim().is_empty() {
            return Err(bad(
                "a low_voltage declaration gives a reason (why the net or part is not a hazard)",
            ));
        }
        if matches!(d.kind, DeclarationKind::Battery { .. }) && !d.parts.is_empty() {
            return Err(bad(
                "a battery declaration names nets (the battery's terminals), not parts",
            ));
        }
        if let DeclarationKind::Battery { volts: Some(v), .. } = d.kind {
            if !(v > 0.0 && v <= 1000.0) {
                return Err(bad("a battery's volts is above 0 and at most 1000"));
            }
        }
        for n in &d.nets {
            if !nets.contains(n) {
                return Err(bad(format!("{what}: the board has no net '{n}' (use pcb_list_nets)")));
            }
        }
        for p in &d.patterns {
            if !nets.iter().any(|n| glob_matches(p, n)) {
                findings.push(IntentFinding {
                    severity: Severity::Warning,
                    code: "INTENT_PATTERN_EMPTY",
                    class: what.to_owned(),
                    message: format!("{what}: the pattern '{p}' matches no net on the board yet"),
                });
            }
        }
        if matches!(d.kind, DeclarationKind::LowVoltage) {
            for c in classes
                .iter()
                .filter(|c| matches!(c.intent, IntentKind::HighVoltage { .. }))
            {
                for n in nets_of(c, nets) {
                    if d.covers(&n) {
                        return Err(bad(format!(
                            "{n} is in the high_voltage class {} and declared low voltage; it cannot be both",
                            c.class
                        )));
                    }
                }
            }
        }
    }
    Ok(findings)
}

/// What the intent declares about `nets`, for hazard detection.
pub fn declared(file: &IntentFile, nets: &[String]) -> crate::hazards::Declared {
    let mut out = crate::hazards::Declared::default();
    for c in &file.classes {
        if matches!(c.intent, IntentKind::HighVoltage { .. }) {
            for n in nets_of(c, nets) {
                out.high_voltage.insert(n, c.class.clone());
            }
        }
    }
    for d in &file.declarations {
        for n in nets.iter().filter(|n| d.covers(n)) {
            match &d.kind {
                DeclarationKind::Battery { protected, .. } => {
                    out.battery.insert(n.clone(), *protected);
                }
                DeclarationKind::LowVoltage => {
                    out.low_voltage.insert(n.clone(), d.reason.clone());
                }
            }
        }
        if matches!(d.kind, DeclarationKind::LowVoltage) {
            for p in &d.parts {
                out.low_voltage_parts.insert(p.clone(), d.reason.clone());
            }
        }
    }
    out
}

/// Each net's voltage the intent gives (a power class's or battery's `volts`, a high-voltage
/// class's peak voltage), with where it came from; and each net's current (a power class's).
pub fn rail_values(file: &IntentFile, nets: &[String]) -> (BTreeMap<String, (f64, String)>, BTreeMap<String, f64>) {
    let mut volts = BTreeMap::new();
    let mut amps = BTreeMap::new();
    for c in &file.classes {
        for n in nets_of(c, nets) {
            match &c.intent {
                IntentKind::Power { amps: a, volts: v, .. } => {
                    amps.insert(n.clone(), *a);
                    if let Some(v) = v {
                        volts.insert(n, (*v, format!("the intent of {}", c.class)));
                    }
                }
                IntentKind::HighVoltage { volts: v, ac, .. } => {
                    let peak = if *ac { v * std::f64::consts::SQRT_2 } else { *v };
                    volts.insert(n, (peak, format!("the intent of {} (peak)", c.class)));
                }
                _ => {}
            }
        }
    }
    for d in &file.declarations {
        if let DeclarationKind::Battery { volts: Some(v), .. } = d.kind {
            for n in nets.iter().filter(|n| d.covers(n)) {
                volts.insert(n.clone(), (v, "its battery declaration".to_owned()));
            }
        }
    }
    (volts, amps)
}

fn rule(name: String, class: &str, layer: Option<&str>, constraints: Vec<RuleConstraint>) -> CustomRule {
    CustomRule {
        name,
        condition: format!("A.NetClass == '{class}'"),
        layer: layer.map(str::to_owned),
        constraints,
        severity: None,
    }
}

fn constraint(kind: ConstraintKind, min: Option<f64>, opt: Option<f64>, max: Option<f64>) -> RuleConstraint {
    RuleConstraint {
        kind,
        min: min.map(nm),
        opt: opt.map(nm),
        max: max.map(nm),
    }
}

/// The prefix of the rules derived for `class`.
pub fn rule_prefix(class: &str) -> String {
    format!("{DERIVED_PREFIX}{class}:")
}

/// Derives the rules of each class from its intent and the stackup.
pub fn derive(classes: &[ClassIntent], stackup: &Stackup, limits: &Limits) -> (Derivation, Vec<IntentFinding>) {
    let mut out = Vec::new();
    let mut findings = Vec::new();
    let copper: Vec<String> = stackup.copper_layers().iter().map(|s| s.to_string()).collect();
    let outer = |l: &str| copper.first().is_some_and(|f| f == l) || copper.last().is_some_and(|f| f == l);
    for c in classes {
        let class = c.class.trim().to_owned();
        let mut d = ClassDerived {
            class: class.clone(),
            kind: c.intent.name().to_owned(),
            layers: Vec::new(),
            class_values_mm: BTreeMap::new(),
            vias_per_change: None,
            rules: Vec::new(),
            notes: Vec::new(),
        };
        let prefix = rule_prefix(&class);
        let mut warn = |code: &'static str, message: String| {
            findings.push(IntentFinding {
                severity: Severity::Warning,
                code,
                class: class.clone(),
                message,
            })
        };
        match &c.intent {
            IntentKind::Power {
                amps,
                temperature_rise_c,
                ..
            } => {
                for l in &copper {
                    let t = stackup.copper_thickness_mm(l).unwrap_or(0.035);
                    let w = width_for_current(*amps, *temperature_rise_c, t, outer(l)).max(limits.min_track_mm);
                    d.layers.push(LayerValue {
                        layer: l.clone(),
                        width_mm: r3(w),
                        min_width_mm: r3(w),
                        max_width_mm: None,
                        gap_mm: None,
                        min_gap_mm: None,
                        max_gap_mm: None,
                        z_ohm: None,
                        formula: format!(
                            "IPC-2221: I = k·ΔT^0.44·A^0.725, k {} ({} layer), I {amps} A, ΔT {temperature_rise_c} °C, copper {:.0} µm",
                            if outer(l) { "0.048" } else { "0.024" },
                            if outer(l) { "outer" } else { "inner" },
                            t * 1000.0
                        ),
                    });
                }
                // The class width is the outer layers' (where supplies are routed as tracks; thin
                // inner copper needs far wider tracks, and is usually poured). Per-layer rules hold
                // every layer to its own width, so DRC flags a track the router put inside too thin.
                let widest = d
                    .layers
                    .iter()
                    .filter(|v| outer(&v.layer))
                    .map(|v| v.width_mm)
                    .fold(0.0, f64::max);
                d.class_values_mm.insert("track_width".into(), widest);
                let inner_max = d
                    .layers
                    .iter()
                    .filter(|v| !outer(&v.layer))
                    .map(|v| v.width_mm)
                    .fold(0.0, f64::max);
                if inner_max > 0.0 {
                    d.notes.push(format!(
                        "inner layers need up to {inner_max:.2} mm for {amps} A (thinner copper): keep the class on the outer layers, or pour it inside (a plane)"
                    ));
                }
                let per_via = via_amps(limits.via_mm.1, *temperature_rise_c);
                let vias = (amps / per_via).ceil().max(1.0) as u32;
                d.vias_per_change = Some(vias);
                d.notes.push(format!(
                    "a {:.2} mm via carries about {:.2} A at {temperature_rise_c} °C (IPC-2221 on a {:.0} µm barrel): {vias} via(s) at each layer change",
                    limits.via_mm.1,
                    per_via,
                    VIA_PLATING_MM * 1000.0
                ));
                if widest > 3.0 {
                    warn(
                        "INTENT_WIDE",
                        format!("{class}: {amps} A needs {widest:.2} mm on some layer; consider a pour (pcb_zone_plan) instead of tracks"),
                    );
                }
                for v in &d.layers {
                    let name = format!("{prefix}width:{}", v.layer);
                    d.rules.push(name);
                }
            }
            IntentKind::Impedance { z0_ohm, tolerance_pct } => {
                let tol = tolerance_pct / 100.0;
                for l in &copper {
                    let Some(g) = stackup.geometry(l) else { continue };
                    let (Some(w), lo, hi) = (
                        g.width_for(*z0_ohm, None),
                        g.width_for(z0_ohm * (1.0 + tol), None),
                        g.width_for(z0_ohm * (1.0 - tol), None),
                    ) else {
                        warn(
                            "INTENT_NO_WIDTH",
                            format!("{class}: no width gives {z0_ohm} Ω on {l}; route the class on other layers"),
                        );
                        continue;
                    };
                    if w < limits.min_track_mm {
                        warn(
                            "INTENT_BELOW_MINIMUM",
                            format!("{class}: {z0_ohm} Ω on {l} needs {w:.3} mm, below the board's minimum track of {:.3} mm", limits.min_track_mm),
                        );
                    }
                    d.layers.push(LayerValue {
                        layer: l.clone(),
                        width_mm: r3(w),
                        min_width_mm: r3(lo.unwrap_or(w * 0.9)),
                        max_width_mm: Some(r3(hi.unwrap_or(w * 1.1))),
                        gap_mm: None,
                        min_gap_mm: None,
                        max_gap_mm: None,
                        z_ohm: Some(r3(g.line(w, None).z0)),
                        formula: format!(
                            "{} for Z0 {z0_ohm} Ω ±{tolerance_pct} % (pcb_impedance's formulas)",
                            match g {
                                crate::impedance::LineGeometry::Microstrip { h, er, .. } =>
                                    format!("microstrip, h {h:.3} mm, εr {er:.2}"),
                                crate::impedance::LineGeometry::Stripline { h1, h2, er, .. } =>
                                    format!("stripline, h {h1:.3}/{h2:.3} mm, εr {er:.2}"),
                            }
                        ),
                    });
                    d.rules.push(format!("{prefix}width:{l}"));
                }
                if let Some(top) = d.layers.first() {
                    d.class_values_mm.insert("track_width".into(), top.width_mm);
                }
            }
            IntentKind::DiffPair {
                zdiff_ohm,
                tolerance_pct,
                gap_mm,
                max_skew_mm,
                max_uncoupled_mm,
            } => {
                let tol = tolerance_pct / 100.0;
                let gap = gap_mm.unwrap_or(limits.min_clearance_mm.max(0.15));
                for l in &copper {
                    let Some(g) = stackup.geometry(l) else { continue };
                    let Some(w) = g.width_for(*zdiff_ohm, Some(gap)) else {
                        warn(
                            "INTENT_NO_WIDTH",
                            format!("{class}: no width gives {zdiff_ohm} Ω at a {gap} mm gap on {l}; route the pair on other layers, or give gap_mm"),
                        );
                        continue;
                    };
                    let lo = g.width_for(zdiff_ohm * (1.0 + tol), Some(gap)).unwrap_or(w * 0.9);
                    let hi = g.width_for(zdiff_ohm * (1.0 - tol), Some(gap)).unwrap_or(w * 1.1);
                    let glo = g.gap_for(zdiff_ohm * (1.0 - tol), w).unwrap_or(gap * 0.8);
                    let ghi = g.gap_for(zdiff_ohm * (1.0 + tol), w).unwrap_or(gap * 1.2);
                    if w < limits.min_track_mm {
                        warn(
                            "INTENT_BELOW_MINIMUM",
                            format!("{class}: {zdiff_ohm} Ω on {l} needs {w:.3} mm, below the board's minimum track of {:.3} mm", limits.min_track_mm),
                        );
                    }
                    d.layers.push(LayerValue {
                        layer: l.clone(),
                        width_mm: r3(w),
                        min_width_mm: r3(lo.min(w)),
                        max_width_mm: Some(r3(hi.max(w))),
                        gap_mm: Some(r3(gap)),
                        min_gap_mm: Some(r3(glo.min(gap).max(limits.min_clearance_mm))),
                        max_gap_mm: Some(r3(ghi.max(gap))),
                        z_ohm: g.line(w, Some(gap)).zdiff.map(r3),
                        formula: format!(
                            "edge-coupled {} for Zdiff {zdiff_ohm} Ω ±{tolerance_pct} % at a {gap} mm gap (pcb_impedance's formulas)",
                            match g {
                                crate::impedance::LineGeometry::Microstrip { .. } => "microstrip",
                                crate::impedance::LineGeometry::Stripline { .. } => "stripline",
                            }
                        ),
                    });
                    d.rules.push(format!("{prefix}pair:{l}"));
                }
                if let Some(top) = d.layers.first() {
                    d.class_values_mm.insert("track_width".into(), top.width_mm);
                    d.class_values_mm.insert("diff_pair_width".into(), top.width_mm);
                    d.class_values_mm
                        .insert("diff_pair_gap".into(), top.gap_mm.unwrap_or(gap));
                }
                if max_skew_mm.is_some() {
                    d.rules.push(format!("{prefix}skew"));
                }
                if max_uncoupled_mm.is_some() {
                    d.rules.push(format!("{prefix}uncoupled"));
                }
                d.notes.push(
                    "route each pair with pcb_diff_pair_plan (from waypoints) and lock it; pcb_autoroute_plan by_intent then routes the rest around it".into(),
                );
            }
            IntentKind::Length { .. } => {
                d.rules.push(format!("{prefix}length"));
                d.notes
                    .push("lengths are matched with pcb_length_match_plan after routing".into());
            }
            IntentKind::Plane { layers } => {
                d.notes.push(format!(
                    "pour the class's net on {} (pcb_zone_plan) and stitch the pours (pcb_stitch_plan); pcb_review checks return paths over it",
                    layers.join(", ")
                ));
            }
            IntentKind::HighVoltage { volts, ac, placement } => {
                let peak = if *ac { volts * std::f64::consts::SQRT_2 } else { *volts };
                let (mm, row) = ipc2221_spacing(peak, *placement);
                let mm = r3(mm.max(limits.min_clearance_mm));
                d.class_values_mm.insert("clearance".into(), mm);
                d.layers.push(LayerValue {
                    layer: "all".into(),
                    width_mm: 0.0,
                    min_width_mm: 0.0,
                    max_width_mm: None,
                    gap_mm: Some(mm),
                    min_gap_mm: Some(mm),
                    max_gap_mm: None,
                    z_ohm: None,
                    formula: format!(
                        "{row}; for {} {volts} V{}",
                        if *ac { "AC" } else { "DC" },
                        if *ac {
                            format!(", peak {peak:.0} V (x 1.414)")
                        } else {
                            String::new()
                        }
                    ),
                });
                d.rules.push(format!("{prefix}clearance"));
                d.rules.push(format!("{prefix}creepage"));
                d.notes.push(format!(
                    "every other net keeps {mm} mm from the class, through the air (clearance) and along the board's surface (creepage); KiCad's DRC checks both. IPC-2221's spacing is a minimum for bare boards: a product that must meet a safety standard (IEC 62368-1, IEC 60664-1) may need more, and slots in the board"
                ));
                if peak > 500.0 {
                    warn(
                        "INTENT_HV_ABOVE_TABLE",
                        format!("{class}: {peak:.0} V is above the table's 500 V rows; its per-volt figure is used ({mm} mm); check the spacing against the standard your product must meet"),
                    );
                }
                if *placement == HvPlacement::Internal {
                    d.notes.push(
                        "internal spacing assumes the class is routed only on inner layers; on an outer layer it needs external spacing (set where: external_uncoated)".into(),
                    );
                }
            }
            IntentKind::Default => {}
        }
        out.push(d);
    }
    (
        Derivation {
            stackup: stackup_key(stackup),
            classes: out,
        },
        findings,
    )
}

/// The custom rules a derivation writes, by name.
pub fn custom_rules(classes: &[ClassIntent], derivation: &Derivation) -> Vec<CustomRule> {
    let mut out = Vec::new();
    for (c, d) in classes.iter().zip(&derivation.classes) {
        let class = d.class.as_str();
        let prefix = rule_prefix(class);
        match &c.intent {
            IntentKind::Power { .. } => {
                for v in &d.layers {
                    out.push(rule(
                        format!("{prefix}width:{}", v.layer),
                        class,
                        Some(&v.layer),
                        vec![constraint(ConstraintKind::TrackWidth, Some(v.min_width_mm), None, None)],
                    ));
                }
            }
            IntentKind::Impedance { .. } => {
                for v in &d.layers {
                    out.push(rule(
                        format!("{prefix}width:{}", v.layer),
                        class,
                        Some(&v.layer),
                        vec![constraint(
                            ConstraintKind::TrackWidth,
                            Some(v.min_width_mm),
                            Some(v.width_mm),
                            v.max_width_mm,
                        )],
                    ));
                }
            }
            IntentKind::DiffPair {
                max_skew_mm,
                max_uncoupled_mm,
                ..
            } => {
                for v in &d.layers {
                    out.push(rule(
                        format!("{prefix}pair:{}", v.layer),
                        class,
                        Some(&v.layer),
                        vec![
                            constraint(
                                ConstraintKind::TrackWidth,
                                Some(v.min_width_mm),
                                Some(v.width_mm),
                                v.max_width_mm,
                            ),
                            constraint(ConstraintKind::DiffPairGap, v.min_gap_mm, v.gap_mm, v.max_gap_mm),
                        ],
                    ));
                }
                if let Some(s) = max_skew_mm {
                    out.push(rule(
                        format!("{prefix}skew"),
                        class,
                        None,
                        vec![constraint(ConstraintKind::Skew, None, None, Some(*s))],
                    ));
                }
                if let Some(u) = max_uncoupled_mm {
                    out.push(rule(
                        format!("{prefix}uncoupled"),
                        class,
                        None,
                        vec![constraint(ConstraintKind::DiffPairUncoupled, None, None, Some(*u))],
                    ));
                }
            }
            IntentKind::Length {
                max_mm,
                min_mm,
                match_tolerance_mm,
            } => {
                let mut cs = Vec::new();
                if max_mm.is_some() || min_mm.is_some() {
                    cs.push(constraint(ConstraintKind::Length, *min_mm, None, *max_mm));
                }
                if let Some(t) = match_tolerance_mm {
                    cs.push(constraint(ConstraintKind::Skew, None, None, Some(*t)));
                }
                out.push(rule(format!("{prefix}length"), class, None, cs));
            }
            IntentKind::HighVoltage { .. } => {
                if let Some(mm) = d.class_values_mm.get("clearance") {
                    out.push(rule(
                        format!("{prefix}clearance"),
                        class,
                        None,
                        vec![constraint(ConstraintKind::Clearance, Some(*mm), None, None)],
                    ));
                    out.push(rule(
                        format!("{prefix}creepage"),
                        class,
                        None,
                        vec![constraint(ConstraintKind::Creepage, Some(*mm), None, None)],
                    ));
                }
            }
            IntentKind::Plane { .. } | IntentKind::Default => {}
        }
    }
    out
}

/// The class values a derivation sets, as the rules plan takes them.
pub fn class_fields(d: &ClassDerived) -> BTreeMap<ClassField, Nm> {
    let mut out = BTreeMap::new();
    for (k, v) in &d.class_values_mm {
        let f = match k.as_str() {
            "track_width" => ClassField::TrackWidth,
            "diff_pair_width" => ClassField::DiffPairWidth,
            "diff_pair_gap" => ClassField::DiffPairGap,
            "clearance" => ClassField::Clearance,
            _ => continue,
        };
        out.insert(f, Nm(nm(*v)));
    }
    out
}

/// Which classes' derived values no longer match what was applied (the stackup changed, or the
/// class was changed by hand).
pub fn stale(stored: Option<&Derivation>, now: &Derivation, state: &RulesState) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for d in &now.classes {
        let before = stored.and_then(|s| s.classes.iter().find(|c| c.class == d.class));
        match before {
            None => out.push((d.class.clone(), "the intent has not been applied yet".into())),
            Some(b) => {
                if stored.is_some_and(|s| s.stackup != now.stackup) && b.layers != d.layers {
                    out.push((
                        d.class.clone(),
                        "the stackup changed since the rules were derived; the widths now differ".into(),
                    ));
                    continue;
                }
                if let Some(cs) = state.classes.iter().find(|c| c.name == d.class) {
                    for (f, v) in class_fields(d) {
                        let have = cs.values.get(&f);
                        if have.is_none_or(|h| (h.0 - v.0).abs() > 1_000) {
                            out.push((
                                d.class.clone(),
                                format!(
                                    "the class's {} is {} mm, not the derived {:.3} mm (changed by hand?)",
                                    crate::rules::field_name(f),
                                    have.map(|h| format!("{:.3}", h.to_mm()))
                                        .unwrap_or_else(|| "unset".into()),
                                    v.to_mm()
                                ),
                            ));
                        }
                    }
                } else if !d.class_values_mm.is_empty() {
                    out.push((d.class.clone(), "the net class is not on the board".into()));
                }
                for r in &d.rules {
                    if !state.custom_rules.iter().any(|c| &c.name == r) {
                        out.push((d.class.clone(), format!("the rule {r} is not on the board")));
                    }
                }
            }
        }
    }
    out
}

fn len(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64) / 1e6
}

/// A net's routed length, mm (tracks only; each via adds `via_mm`).
pub fn net_length(board: &Board, net: &str, via_mm: f64) -> f64 {
    board
        .tracks
        .iter()
        .filter(|t| t.net == net)
        .map(|t| len(t.start, t.end))
        .sum::<f64>()
        + board.vias.iter().filter(|v| v.net == net).count() as f64 * via_mm
}

fn finding(code: &'static str, message: String, objects: Vec<String>) -> BoardIssue {
    BoardIssue {
        code,
        severity: Severity::Warning,
        message,
        references: objects,
    }
}

/// The board's routing checked against its intent (Phase 20.5). `pairs` are the measured pairs of
/// diff-pair classes; `via_mm` is the length a via adds.
pub fn check(
    board: &Board,
    classes: &[ClassIntent],
    derivation: &Derivation,
    state: &RulesState,
    stackup: &Stackup,
    pairs: &[PairReport],
    via_mm: f64,
) -> Vec<BoardIssue> {
    let mut out = Vec::new();
    let members = |class: &str| -> Vec<String> {
        board
            .nets
            .iter()
            .filter(|n| class_of(state, n) == class)
            .cloned()
            .collect()
    };
    for (c, d) in classes.iter().zip(&derivation.classes) {
        let nets = members(&d.class);
        let layer_value = |l: &str| d.layers.iter().find(|v| v.layer == l);
        // Widths, and the impedance of what was routed.
        if matches!(
            c.intent,
            IntentKind::Power { .. } | IntentKind::Impedance { .. } | IntentKind::DiffPair { .. }
        ) {
            let mut narrow: BTreeMap<(String, String), (usize, f64, f64)> = BTreeMap::new();
            let mut off_z: BTreeMap<(String, String), (f64, f64)> = BTreeMap::new();
            for t in board.tracks.iter().filter(|t| nets.contains(&t.net)) {
                let Some(v) = layer_value(&t.layer) else { continue };
                let w = t.width.to_mm();
                if w + 1e-4 < v.min_width_mm {
                    let e = narrow
                        .entry((t.net.clone(), t.layer.clone()))
                        .or_insert((0, w, v.min_width_mm));
                    e.0 += 1;
                    e.1 = e.1.min(w);
                }
                let target = match &c.intent {
                    IntentKind::Impedance { z0_ohm, tolerance_pct } => Some((*z0_ohm, *tolerance_pct, None)),
                    IntentKind::DiffPair {
                        zdiff_ohm,
                        tolerance_pct,
                        ..
                    } => {
                        let gap = pairs
                            .iter()
                            .find(|p| p.pair.p == t.net || p.pair.n == t.net)
                            .and_then(|p| p.gap_mean_mm)
                            .or(v.gap_mm);
                        Some((*zdiff_ohm, *tolerance_pct, gap))
                    }
                    _ => None,
                };
                if let (Some((z, tol, gap)), Some(g)) = (target, stackup.geometry(&t.layer)) {
                    let r = g.line(w, gap);
                    let got = if gap.is_some() { r.zdiff.unwrap_or(r.z0) } else { r.z0 };
                    if (got - z).abs() > z * tol / 100.0 {
                        off_z.insert((t.net.clone(), t.layer.clone()), (got, z));
                    }
                }
            }
            for ((net, layer), (count, narrowest, need)) in narrow {
                out.push(finding(
                    "INTENT_WIDTH",
                    format!(
                        "{net} ({}): {count} track(s) on {layer} are narrower than the {need:.3} mm its intent needs there; the narrowest is {narrowest:.3} mm",
                        d.class
                    ),
                    vec![net],
                ));
            }
            for ((net, layer), (got, want)) in off_z {
                out.push(finding(
                    "INTENT_IMPEDANCE",
                    format!(
                        "{net} ({}): routed on {layer} at about {got:.1} Ω, not {want} Ω",
                        d.class
                    ),
                    vec![net],
                ));
            }
        }
        match &c.intent {
            IntentKind::DiffPair {
                max_skew_mm,
                max_uncoupled_mm,
                ..
            } => {
                for p in pairs.iter().filter(|p| nets.contains(&p.pair.p)) {
                    if !p.routed {
                        continue;
                    }
                    if let Some(s) = max_skew_mm {
                        if p.mismatch_mm.abs() > *s + 1e-6 {
                            out.push(finding(
                                "INTENT_SKEW",
                                format!(
                                    "{}: the sides differ by {:.3} mm, more than the {s} mm allowed (pcb_length_match_plan)",
                                    p.pair.name,
                                    p.mismatch_mm.abs()
                                ),
                                vec![p.pair.p.clone(), p.pair.n.clone()],
                            ));
                        }
                    }
                    if let Some(u) = max_uncoupled_mm {
                        if p.uncoupled_mm > *u + 1e-6 {
                            out.push(finding(
                                "INTENT_UNCOUPLED",
                                format!(
                                    "{}: {:.2} mm runs apart from its partner, more than the {u} mm allowed",
                                    p.pair.name, p.uncoupled_mm
                                ),
                                vec![p.pair.p.clone(), p.pair.n.clone()],
                            ));
                        }
                    }
                }
            }
            IntentKind::Length {
                max_mm,
                min_mm,
                match_tolerance_mm,
            } => {
                let lengths: Vec<(String, f64)> = nets
                    .iter()
                    .filter(|n| board.tracks.iter().any(|t| &t.net == *n))
                    .map(|n| (n.clone(), net_length(board, n, via_mm)))
                    .collect();
                for (n, l) in &lengths {
                    if max_mm.is_some_and(|m| *l > m + 1e-6) || min_mm.is_some_and(|m| *l + 1e-6 < m) {
                        out.push(finding(
                            "INTENT_LENGTH",
                            format!(
                                "{n} ({}): {l:.2} mm routed, outside {}",
                                d.class,
                                match (min_mm, max_mm) {
                                    (Some(a), Some(b)) => format!("{a} to {b} mm"),
                                    (Some(a), None) => format!("at least {a} mm"),
                                    (None, Some(b)) => format!("at most {b} mm"),
                                    _ => String::new(),
                                }
                            ),
                            vec![n.clone()],
                        ));
                    }
                }
                if let Some(t) = match_tolerance_mm {
                    let lo = lengths.iter().map(|(_, l)| *l).fold(f64::INFINITY, f64::min);
                    let hi = lengths.iter().map(|(_, l)| *l).fold(0.0, f64::max);
                    if lengths.len() > 1 && hi - lo > *t + 1e-6 {
                        out.push(finding(
                            "INTENT_SKEW",
                            format!(
                                "{}: its nets' lengths differ by {:.2} mm, more than the {t} mm allowed (pcb_length_match_plan)",
                                d.class,
                                hi - lo
                            ),
                            lengths.iter().map(|(n, _)| n.clone()).collect(),
                        ));
                    }
                }
            }
            IntentKind::Power { .. } => {
                let need = d.vias_per_change.unwrap_or(1) as usize;
                if need > 1 {
                    for n in &nets {
                        // Vias of the net within 2 mm of each other carry the current together.
                        let vias: Vec<Point> = board.vias.iter().filter(|v| &v.net == n).map(|v| v.at).collect();
                        let mut seen = vec![false; vias.len()];
                        let mut short = 0usize;
                        for i in 0..vias.len() {
                            if seen[i] {
                                continue;
                            }
                            let mut group = vec![i];
                            seen[i] = true;
                            let mut k = 0;
                            while k < group.len() {
                                for j in 0..vias.len() {
                                    if !seen[j] && len(vias[group[k]], vias[j]) <= 2.0 {
                                        seen[j] = true;
                                        group.push(j);
                                    }
                                }
                                k += 1;
                            }
                            if group.len() < need {
                                short += 1;
                            }
                        }
                        if short > 0 {
                            out.push(finding(
                                "INTENT_VIAS",
                                format!(
                                    "{n} ({}): {short} layer change(s) have fewer than the {need} vias its current needs",
                                    d.class
                                ),
                                vec![n.clone()],
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The diff pairs among the nets of the board's diff-pair classes.
pub fn intent_pairs(board: &Board, classes: &[ClassIntent], state: &RulesState) -> Vec<(String, Pair)> {
    let mut out = Vec::new();
    for c in classes
        .iter()
        .filter(|c| matches!(c.intent, IntentKind::DiffPair { .. }))
    {
        let nets: Vec<String> = board
            .nets
            .iter()
            .filter(|n| class_of(state, n) == c.class)
            .cloned()
            .collect();
        for p in find_pairs(&nets) {
            out.push((c.class.clone(), p));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn four_layer() -> Stackup {
        let d = |t: f64| StackLayer::Dielectric {
            name: String::new(),
            thickness_mm: t,
            epsilon_r: 4.3,
            loss_tangent: 0.02,
            material: "FR4".into(),
        };
        let cu = |n: &str, t: f64| StackLayer::Copper {
            name: n.into(),
            thickness_mm: t,
        };
        Stackup {
            layers: vec![
                cu("F.Cu", 0.035),
                d(0.2104),
                cu("In1.Cu", 0.0152),
                d(1.065),
                cu("In2.Cu", 0.0152),
                d(0.2104),
                cu("B.Cu", 0.035),
            ],
            source: "board",
        }
    }

    fn limits() -> Limits {
        Limits {
            min_track_mm: 0.1,
            min_clearance_mm: 0.15,
            via_mm: (0.6, 0.3),
        }
    }

    fn sample() -> Vec<ClassIntent> {
        serde_json::from_value(serde_json::json!([
            { "class": "Power", "nets": ["+5V"], "kind": "power", "amps": 2 },
            { "class": "RF", "nets": ["/ANT"], "kind": "impedance", "z0_ohm": 50 },
            { "class": "USB", "patterns": ["/USB_D*"], "kind": "diff_pair", "zdiff_ohm": 90, "max_skew_mm": 0.15, "max_uncoupled_mm": 5 }
        ]))
        .unwrap()
    }

    #[test]
    fn derives_widths_per_layer_and_rules() {
        let nets: Vec<String> = ["+5V", "/ANT", "/USB_D+", "/USB_D-", "GND"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let classes = sample();
        assert!(validate(&classes, &nets, &four_layer()).unwrap().is_empty());
        let (d, findings) = derive(&classes, &four_layer(), &limits());
        assert!(findings.is_empty(), "{findings:?}");
        let power = &d.classes[0];
        // 2 A, 10 °C, 35 µm outer: about 0.78 mm; 15 µm inner much wider.
        assert!((0.6..1.0).contains(&power.layers[0].width_mm), "{:?}", power.layers);
        assert!(power.layers[1].width_mm > power.layers[0].width_mm * 2.0);
        assert_eq!(power.class_values_mm["track_width"], power.layers[0].width_mm);
        assert!(power.vias_per_change.unwrap() >= 2, "{power:?}");
        let rf = &d.classes[1];
        assert!((45.0..55.0).contains(&rf.layers[0].z_ohm.unwrap()));
        assert!(
            rf.layers[0].min_width_mm < rf.layers[0].width_mm
                && rf.layers[0].max_width_mm.unwrap() > rf.layers[0].width_mm
        );
        let usb = &d.classes[2];
        assert!((81.0..99.0).contains(&usb.layers[0].z_ohm.unwrap()), "{usb:?}");
        let rules = custom_rules(&classes, &d);
        let names: Vec<&str> = rules.iter().map(|r| r.name.as_str()).collect();
        assert!(
            names.contains(&"thingsvu:Power:width:In1.Cu") && names.contains(&"thingsvu:USB:skew"),
            "{names:?}"
        );
        assert_eq!(
            rules
                .iter()
                .find(|r| r.name == "thingsvu:USB:pair:F.Cu")
                .unwrap()
                .condition,
            "A.NetClass == 'USB'"
        );
        // The same intent derived again matches; a stackup change makes it stale.
        let state = RulesState::default();
        assert!(stale(Some(&d), &d, &state)
            .iter()
            .all(|(_, why)| !why.contains("stackup")));
        let mut thinner = four_layer();
        if let StackLayer::Dielectric { thickness_mm, .. } = &mut thinner.layers[1] {
            *thickness_mm = 0.1;
        }
        let (d2, _) = derive(&classes, &thinner, &limits());
        assert!(stale(Some(&d), &d2, &state)
            .iter()
            .any(|(c, why)| c == "RF" && why.contains("stackup")));
    }

    #[test]
    fn refuses_what_cannot_be_right() {
        let nets: Vec<String> = ["+5V", "/USB_D+", "/X"].iter().map(|s| s.to_string()).collect();
        let lonely: Vec<ClassIntent> = serde_json::from_value(serde_json::json!([
            { "class": "USB", "nets": ["/USB_D+"], "kind": "diff_pair", "zdiff_ohm": 90 }
        ]))
        .unwrap();
        assert!(validate(&lonely, &nets, &four_layer()).is_err());
        let twice: Vec<ClassIntent> = serde_json::from_value(serde_json::json!([
            { "class": "A", "nets": ["+5V"], "kind": "power", "amps": 1 },
            { "class": "B", "patterns": ["+5*"], "kind": "power", "amps": 1 }
        ]))
        .unwrap();
        assert!(validate(&twice, &nets, &four_layer()).is_err());
        let unknown: Result<Vec<ClassIntent>, _> =
            serde_json::from_value(serde_json::json!([{ "class": "A", "kind": "power" }]));
        assert!(unknown.is_err(), "amps is required");
    }

    #[test]
    fn a_via_carries_about_an_amp() {
        let a = via_amps(0.3, 10.0);
        assert!((0.5..2.0).contains(&a), "{a}");
    }

    #[test]
    fn high_voltage_gives_ipc2221_clearance_and_creepage() {
        // IPC-2221 Table 6-1 rows, B1 / B2 / A5.
        assert_eq!(ipc2221_spacing(12.0, HvPlacement::ExternalUncoated).0, 0.1);
        assert_eq!(ipc2221_spacing(48.0, HvPlacement::ExternalUncoated).0, 0.6);
        assert_eq!(ipc2221_spacing(325.0, HvPlacement::ExternalUncoated).0, 2.5);
        assert_eq!(ipc2221_spacing(325.0, HvPlacement::Internal).0, 0.25);
        assert_eq!(ipc2221_spacing(325.0, HvPlacement::ExternalCoated).0, 0.8);
        // Above 500 V: the 500 V figure and the per-volt figure over it.
        let (mm, row) = ipc2221_spacing(1000.0, HvPlacement::ExternalUncoated);
        assert!((mm - 5.0).abs() < 1e-9, "{mm}");
        assert!(row.contains("above 500 V"), "{row}");
        // 230 V AC is 325 V peak: 2.5 mm on bare outer layers, as clearance and creepage rules.
        let nets: Vec<String> = ["AC_L", "AC_N", "+5V", "VBAT", "GND"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let classes: Vec<ClassIntent> = serde_json::from_value(serde_json::json!([
            { "class": "MAINS", "nets": ["AC_L", "AC_N"], "kind": "high_voltage", "volts": 230, "ac": true }
        ]))
        .unwrap();
        assert!(validate(&classes, &nets, &four_layer()).is_ok());
        let (d, findings) = derive(&classes, &four_layer(), &limits());
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(d.classes[0].class_values_mm["clearance"], 2.5);
        assert!(
            d.classes[0].layers[0].formula.contains("301-500 V"),
            "{}",
            d.classes[0].layers[0].formula
        );
        let rules = custom_rules(&classes, &d);
        let kinds: Vec<(&str, ConstraintKind)> =
            rules.iter().map(|r| (r.name.as_str(), r.constraints[0].kind)).collect();
        assert_eq!(
            kinds,
            vec![
                ("thingsvu:MAINS:clearance", ConstraintKind::Clearance),
                ("thingsvu:MAINS:creepage", ConstraintKind::Creepage)
            ]
        );
        assert_eq!(rules[1].constraints[0].min, Some(2_500_000));
        // Declarations: a battery and a low-voltage net; the hazard view sees all three.
        let mut file = IntentFile {
            classes,
            ..Default::default()
        };
        file.declarations = serde_json::from_value(serde_json::json!([
            { "kind": "battery", "nets": ["VBAT"], "protected": true, "protection": "DW01 and FS8205", "volts": 4.2 },
            { "kind": "low_voltage", "nets": ["+5V"], "reason": "a USB rail" }
        ]))
        .unwrap();
        assert!(validate_declarations(&file.declarations, &file.classes, &nets).is_ok());
        let d = declared(&file, &nets);
        assert_eq!(d.high_voltage.len(), 2);
        assert_eq!(d.battery.get("VBAT"), Some(&true));
        assert!(d.low_voltage.contains_key("+5V"));
        let (volts, _) = rail_values(&file, &nets);
        assert_eq!(volts["VBAT"].0, 4.2);
        assert!((volts["AC_L"].0 - 325.27).abs() < 0.01);
        // A low-voltage declaration on a high-voltage net, or without a reason, is refused.
        let both: Vec<Declaration> =
            serde_json::from_value(serde_json::json!([{ "kind": "low_voltage", "nets": ["AC_L"], "reason": "x" }]))
                .unwrap();
        assert!(validate_declarations(&both, &file.classes, &nets).is_err());
        let no_reason: Vec<Declaration> =
            serde_json::from_value(serde_json::json!([{ "kind": "low_voltage", "nets": ["+5V"] }])).unwrap();
        assert!(validate_declarations(&no_reason, &file.classes, &nets).is_err());
    }
}
