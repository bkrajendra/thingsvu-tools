// SPDX-License-Identifier: GPL-3.0-or-later
//! Hazard detection (Phase 22.3, G3): nets and parts that look like mains, high voltage, or a
//! battery. A heuristic (Y3): it can raise false alarms and can miss a hazard, so it never
//! refuses an edit. A suspected hazard with no declaration gives `HAZARD_UNDECLARED`, which stops
//! the verdict at `needs_input`; one declaration per net (a `high_voltage` intent, a `battery`
//! declaration, or `low_voltage` with a reason) clears it for good. Nothing here says a design is
//! safe.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::validation::{Finding, Severity};

/// What a hazard looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HazardKind {
    Mains,
    HighVoltage,
    Battery,
}

impl HazardKind {
    fn words(self) -> &'static str {
        match self {
            HazardKind::Mains => "mains",
            HazardKind::HighVoltage => "high voltage",
            HazardKind::Battery => "a battery",
        }
    }
}

/// A part as detection sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PartView {
    pub reference: String,
    pub lib_id: String,
    pub value: String,
    pub description: String,
    /// The nets on its pins.
    pub nets: Vec<String>,
}

/// One suspected hazard.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hazard {
    pub kind: HazardKind,
    /// A net name, or a part's reference.
    pub object: String,
    pub is_part: bool,
    /// What made it look like one.
    pub why: String,
    /// The nets that a declaration on would clear it (a part's own nets).
    #[serde(skip)]
    pub nets: Vec<String>,
}

/// What the intent declares (see `intent::declared`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Declared {
    /// Nets in a `high_voltage` class, with the class.
    pub high_voltage: BTreeMap<String, String>,
    /// Nets declared a battery, and whether it is protected.
    pub battery: BTreeMap<String, bool>,
    /// Nets declared low voltage, with the reason.
    pub low_voltage: BTreeMap<String, String>,
    /// Parts declared low voltage, with the reason.
    pub low_voltage_parts: BTreeMap<String, String>,
}

/// The last part of a hierarchical net name (`/CH1/AC_L` is `AC_L`).
fn leaf(net: &str) -> &str {
    net.rsplit('/').next().unwrap_or(net)
}

/// A name KiCad made up (`Net-(R1-Pad1)`, `unconnected-(U1-Pad3)`), which says nothing.
fn auto_named(net: &str) -> bool {
    let l = leaf(net);
    l.starts_with("Net-(") || l.starts_with("unconnected-(") || l.is_empty()
}

fn tokens(name: &str) -> Vec<String> {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_uppercase())
        .collect()
}

/// A voltage written in a net name: `+3V3` 3.3, `+5V` 5, `1V8` 1.8, `VIN_24V` 24, `+1.8V` 1.8,
/// `-12V` 12 (the size). `None` when the name gives none.
pub fn volts_in_name(net: &str) -> Option<f64> {
    if auto_named(net) {
        return None;
    }
    let s: Vec<char> = leaf(net).chars().collect();
    let mut best: Option<f64> = None;
    let mut i = 0;
    while i < s.len() {
        let starts = s[i].is_ascii_digit() && (i == 0 || !s[i - 1].is_ascii_alphanumeric() && s[i - 1] != '.');
        if !starts {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < s.len() && (s[j].is_ascii_digit() || s[j] == '.') {
            j += 1;
        }
        if j < s.len() && (s[j] == 'V' || s[j] == 'v') {
            let whole: String = s[i..j].iter().collect();
            let mut k = j + 1;
            let mut frac = String::new();
            while k < s.len() && s[k].is_ascii_digit() {
                frac.push(s[k]);
                k += 1;
            }
            let ends = k >= s.len() || !s[k].is_ascii_alphanumeric();
            if ends {
                let text = if frac.is_empty() || whole.contains('.') {
                    whole.clone()
                } else {
                    format!("{whole}.{frac}")
                };
                if let Ok(v) = text.parse::<f64>() {
                    best = Some(best.map_or(v, |b: f64| b.max(v)));
                }
            }
            i = k;
        } else {
            i = j;
        }
    }
    best
}

/// Whether a net's name says it is a ground.
pub fn is_ground(net: &str) -> bool {
    let t = tokens(leaf(net));
    t.iter().any(|t| {
        matches!(
            t.as_str(),
            "GND" | "AGND" | "DGND" | "PGND" | "GNDA" | "GNDD" | "GNDPWR" | "VSS" | "EARTH" | "PE" | "0V"
        )
    })
}

const MAINS_WORDS: &[&str] = &["AC", "MAINS", "VAC", "LINE", "LIVE", "NEUTRAL"];
const BATTERY_WORDS: &[&str] = &["VBAT", "BAT", "BATT", "VBATT", "CELL", "VCELL", "VBATTERY", "BATTERY"];
const CHARGERS: &[&str] = &[
    "TP4056", "MCP7383", "BQ2405", "BQ2407", "BQ2429", "LTC4054", "MAX1555", "CN3065",
];

/// The hazard a net's name suggests.
fn net_hazard(net: &str) -> Option<(HazardKind, String)> {
    if auto_named(net) {
        return None;
    }
    let l = leaf(net);
    let t = tokens(l);
    let volts = volts_in_name(net);
    let mains_word = t.iter().find(|w| MAINS_WORDS.contains(&w.as_str()));
    if let Some(w) = mains_word {
        return Some((HazardKind::Mains, format!("its name has {w}")));
    }
    if matches!(l.to_ascii_uppercase().as_str(), "L" | "N" | "L1" | "N1" | "LN") {
        return Some((HazardKind::Mains, "its name is a mains line or neutral".into()));
    }
    if t.iter().any(|w| w == "HV" || w == "HVDC") {
        return Some((HazardKind::HighVoltage, "its name has HV".into()));
    }
    if let Some(v) = volts.filter(|v| *v >= 50.0) {
        return Some((HazardKind::HighVoltage, format!("its name gives {v} V (50 V or more)")));
    }
    if let Some(w) = t.iter().find(|w| BATTERY_WORDS.contains(&w.as_str())) {
        return Some((HazardKind::Battery, format!("its name has {w}")));
    }
    None
}

/// The hazard a part suggests.
fn part_hazard(p: &PartView) -> Option<(HazardKind, String)> {
    let lib = p.lib_id.to_ascii_lowercase();
    let reference = p.reference.to_ascii_uppercase();
    let text = format!("{} {}", p.value, p.description);
    let words = tokens(&text);
    let prefix: String = reference.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    if lib.contains("varistor") || prefix == "RV" {
        return Some((HazardKind::Mains, "a varistor (used across mains)".into()));
    }
    if prefix == "C" && words.iter().any(|w| matches!(w.as_str(), "X1" | "X2" | "Y1" | "Y2")) {
        return Some((HazardKind::Mains, "an X or Y safety capacitor".into()));
    }
    if ["wallplug", "iec", "mains", "ac_inlet", "converter_acdc", "acdc"]
        .iter()
        .any(|k| lib.contains(k))
    {
        return Some((
            HazardKind::Mains,
            format!("its library part {} is a mains part", p.lib_id),
        ));
    }
    if lib.contains("transformer") {
        return Some((
            HazardKind::HighVoltage,
            "a transformer (one side may be at mains)".into(),
        ));
    }
    let grounds: BTreeSet<&str> = p.nets.iter().filter(|n| is_ground(n)).map(String::as_str).collect();
    if (lib.contains("opto") || lib.contains("isolator")) && grounds.len() >= 2 {
        return Some((
            HazardKind::HighVoltage,
            format!(
                "an isolator between two grounds ({}): an isolation barrier",
                grounds.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    if prefix == "BT" || lib.contains("battery") {
        return Some((HazardKind::Battery, "a battery or cell holder".into()));
    }
    let upper = format!("{} {}", p.lib_id, p.value).to_ascii_uppercase();
    if let Some(c) = CHARGERS.iter().find(|c| upper.contains(*c)) {
        return Some((HazardKind::Battery, format!("a battery charger ({c})")));
    }
    None
}

/// Every suspected hazard among `nets` and `parts`.
pub fn detect(nets: &[String], parts: &[PartView]) -> Vec<Hazard> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for n in nets {
        if let Some((kind, why)) = net_hazard(n) {
            if seen.insert(n.clone()) {
                out.push(Hazard {
                    kind,
                    object: n.clone(),
                    is_part: false,
                    why,
                    nets: vec![n.clone()],
                });
            }
        }
    }
    for p in parts {
        if let Some((kind, why)) = part_hazard(p) {
            if seen.insert(p.reference.clone()) {
                out.push(Hazard {
                    kind,
                    object: p.reference.clone(),
                    is_part: true,
                    why,
                    nets: p.nets.iter().filter(|n| !auto_named(n)).cloned().collect(),
                });
            }
        }
    }
    out
}

/// Whether `h` is declared: a mains or high-voltage hazard by a `high_voltage` class on one of
/// its nets, a battery by a `battery` declaration or a `high_voltage` class; any of them by a
/// `low_voltage` declaration of the net or part.
fn declared_by(h: &Hazard, d: &Declared) -> Option<String> {
    if h.is_part {
        if let Some(r) = d.low_voltage_parts.get(&h.object) {
            return Some(format!("declared low voltage: {r}"));
        }
    }
    for n in &h.nets {
        if let Some(c) = d.high_voltage.get(n) {
            return Some(format!("{n} is in the high_voltage class {c}"));
        }
        if h.kind == HazardKind::Battery && d.battery.contains_key(n) {
            return Some(format!("{n} is declared a battery"));
        }
        if !h.is_part {
            if let Some(r) = d.low_voltage.get(n) {
                return Some(format!("declared low voltage: {r}"));
            }
        }
    }
    // A part whose every named net is declared low voltage is low voltage too.
    if h.is_part && !h.nets.is_empty() && h.nets.iter().all(|n| d.low_voltage.contains_key(n)) {
        return Some("all its nets are declared low voltage".into());
    }
    None
}

/// The findings: one `HAZARD_UNDECLARED` per undeclared hazard, `BATTERY_UNPROTECTED` per
/// battery declared without protection. Also returns each hazard and what declared it.
pub fn findings(hazards: &[Hazard], d: &Declared) -> (Vec<Finding>, Vec<(Hazard, Option<String>)>) {
    let mut out = Vec::new();
    let mut list = Vec::new();
    for h in hazards {
        let by = declared_by(h, d);
        if by.is_none() {
            let what = if h.is_part { "part" } else { "net" };
            let how = match h.kind {
                HazardKind::Battery => "a battery declaration (protected or not), a high_voltage class, or low_voltage with a reason",
                _ => "a high_voltage class (volts, ac or dc, where) that sets its clearances, or low_voltage with a reason",
            };
            out.push(Finding {
                severity: Severity::Warning,
                code: "HAZARD_UNDECLARED",
                message: format!(
                    "the {what} {} looks like {} ({}); declare it with pcb_intent_plan: {how}. This is a guess from names and parts, not a safety check",
                    h.object,
                    h.kind.words(),
                    h.why
                ),
                objects: vec![h.object.clone()],
            });
        }
        list.push((h.clone(), by));
    }
    for (net, protected) in &d.battery {
        if !protected {
            out.push(Finding {
                severity: Severity::Warning,
                code: "BATTERY_UNPROTECTED",
                message: format!(
                    "{net} is declared a battery with no protection (over-current, reverse polarity, and for lithium cells over-charge and over-discharge); say how it is protected, or accept the warning with a reason"
                ),
                objects: vec![net.clone()],
            });
        }
    }
    (out, list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nets(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn voltages_in_names() {
        assert_eq!(volts_in_name("+3V3"), Some(3.3));
        assert_eq!(volts_in_name("+5V"), Some(5.0));
        assert_eq!(volts_in_name("/power/1V8"), Some(1.8));
        assert_eq!(volts_in_name("VIN_24V"), Some(24.0));
        assert_eq!(volts_in_name("+1.8V"), Some(1.8));
        assert_eq!(volts_in_name("-12V"), Some(12.0));
        assert_eq!(volts_in_name("HV_400V"), Some(400.0));
        assert_eq!(volts_in_name("GND"), None);
        assert_eq!(volts_in_name("Net-(D1-K)"), None);
        assert_eq!(volts_in_name("LED1V"), None);
        assert!(is_ground("/sub/AGND") && !is_ground("+5V"));
    }

    #[test]
    fn detects_mains_high_voltage_and_batteries() {
        let n = nets(&[
            "AC_L",
            "AC_N",
            "+5V",
            "GND",
            "HV_BUS",
            "VIN_60V",
            "VBAT",
            "Net-(L1-Pad1)",
            "LINE_SENSE",
            "+48V",
        ]);
        let parts = vec![
            PartView {
                reference: "RV1".into(),
                lib_id: "Device:Varistor".into(),
                ..Default::default()
            },
            PartView {
                reference: "U3".into(),
                lib_id: "Isolator:PC817".into(),
                nets: nets(&["GND", "GND_ISO", "SIG"]),
                ..Default::default()
            },
            PartView {
                reference: "U4".into(),
                lib_id: "Isolator:PC817".into(),
                nets: nets(&["GND", "SIG"]),
                ..Default::default()
            },
            PartView {
                reference: "C9".into(),
                lib_id: "Device:C".into(),
                value: "100n X2".into(),
                ..Default::default()
            },
            PartView {
                reference: "U5".into(),
                lib_id: "Battery_Management:TP4056".into(),
                ..Default::default()
            },
        ];
        let h = detect(&n, &parts);
        let got: Vec<(&str, HazardKind)> = h.iter().map(|h| (h.object.as_str(), h.kind)).collect();
        assert!(got.contains(&("AC_L", HazardKind::Mains)));
        assert!(got.contains(&("AC_N", HazardKind::Mains)));
        assert!(got.contains(&("LINE_SENSE", HazardKind::Mains)));
        assert!(got.contains(&("HV_BUS", HazardKind::HighVoltage)));
        assert!(got.contains(&("VIN_60V", HazardKind::HighVoltage)));
        assert!(got.contains(&("VBAT", HazardKind::Battery)));
        assert!(got.contains(&("RV1", HazardKind::Mains)));
        assert!(got.contains(&("U3", HazardKind::HighVoltage)));
        assert!(got.contains(&("C9", HazardKind::Mains)));
        assert!(got.contains(&("U5", HazardKind::Battery)));
        // 48 V is below 50 V; one ground is no barrier; made-up names say nothing.
        for quiet in ["+48V", "+5V", "GND", "U4", "Net-(L1-Pad1)"] {
            assert!(!got.iter().any(|g| g.0 == quiet), "{quiet} in {got:?}");
        }
    }

    #[test]
    fn declarations_clear_hazards() {
        let h = detect(&nets(&["AC_L", "VBAT", "HV_BUS"]), &[]);
        let (f, _) = findings(&h, &Declared::default());
        assert_eq!(f.iter().filter(|f| f.code == "HAZARD_UNDECLARED").count(), 3);
        let mut d = Declared::default();
        d.high_voltage.insert("AC_L".into(), "MAINS".into());
        d.battery.insert("VBAT".into(), false);
        d.low_voltage
            .insert("HV_BUS".into(), "a 12 V bus named by the customer".into());
        let (f, list) = findings(&h, &d);
        let codes: Vec<&str> = f.iter().map(|f| f.code).collect();
        assert_eq!(codes, vec!["BATTERY_UNPROTECTED"]);
        assert!(list.iter().all(|(_, by)| by.is_some()));
    }
}
