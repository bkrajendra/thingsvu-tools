// SPDX-License-Identifier: GPL-3.0-or-later
//! Part ratings against their rails (Phase 22.5, G5; derating Y5).
//!
//! A part's rating is read from its fields first (`Voltage`, `Current`, `Power`), then from its
//! value (`10u 16V`, `0603 1/10W`, `500mA`). A rail's voltage comes from the intent when it gives
//! one, else from the net's name (`+3V3`, `+5V`, `12V`); its current from the intent. Every
//! finding says what was read and from where; a part whose stress is known but whose rating is
//! not found only informs (`RATING_UNKNOWN`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::hazards::{is_ground, volts_in_name};
use crate::validation::{Finding, Severity};

/// How far under its rating a part must work (Y5). Server settings can change it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Derating {
    /// Ceramic and aluminium capacitors: rated voltage at least this times the rail's.
    pub capacitor: f64,
    /// Tantalum and polymer capacitors.
    pub capacitor_tantalum: f64,
    /// Fuses: rated current at least this times the rail's.
    pub fuse: f64,
    /// Ferrite beads.
    pub ferrite: f64,
    /// Resistors: rated power at least this times what they dissipate.
    pub resistor_power: f64,
}

impl Default for Derating {
    fn default() -> Self {
        Derating {
            capacitor: 1.5,
            capacitor_tantalum: 2.0,
            fuse: 1.25,
            ferrite: 1.25,
            resistor_power: 2.0,
        }
    }
}

impl Derating {
    /// Each factor is at least 1 and at most 10.
    pub fn validate(&self) -> Result<(), String> {
        for (n, v) in [
            ("capacitor", self.capacitor),
            ("capacitor_tantalum", self.capacitor_tantalum),
            ("fuse", self.fuse),
            ("ferrite", self.ferrite),
            ("resistor_power", self.resistor_power),
        ] {
            if !(1.0..=10.0).contains(&v) {
                return Err(format!("derating {n} is 1 to 10, not {v}"));
            }
        }
        Ok(())
    }
}

/// What is known about a net as a rail.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Rail {
    /// Volts, and where they came from.
    pub volts: Option<(f64, String)>,
    /// Amps (from the intent).
    pub amps: Option<f64>,
}

/// A part as the ratings check sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RatedPart {
    pub reference: String,
    pub lib_id: String,
    pub value: String,
    pub description: String,
    pub fields: BTreeMap<String, String>,
    /// The nets on its pins (each once).
    pub nets: Vec<String>,
}

/// The rails of `nets`: voltage from the name, overridden by `intent_volts`; current from
/// `intent_amps`.
pub fn rails(
    nets: &[String],
    intent_volts: &BTreeMap<String, (f64, String)>,
    intent_amps: &BTreeMap<String, f64>,
) -> BTreeMap<String, Rail> {
    let mut out = BTreeMap::new();
    for n in nets {
        let volts = intent_volts
            .get(n)
            .cloned()
            .or_else(|| volts_in_name(n).map(|v| (v, "its name".to_owned())));
        let amps = intent_amps.get(n).copied();
        if volts.is_some() || amps.is_some() {
            out.insert(n.clone(), Rail { volts, amps });
        }
    }
    out
}

fn num(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '/' | '_' | ',' | ';' | '(' | ')' | '@'))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A voltage: `16V`, `6.3 V`, `6V3`, `50VDC`, `16`. A bare number is read only from a field.
pub fn parse_volts(text: &str, bare: bool) -> Option<f64> {
    let t = text.trim();
    if bare {
        if let Some(v) = num(t) {
            return Some(v);
        }
    }
    let joined = t.replace(" V", "V").replace(" v", "v");
    for w in words(&joined) {
        let u = w.to_ascii_uppercase();
        let u = u.trim_end_matches("DC").trim_end_matches("AC");
        if let Some(i) = u.find('V') {
            let (a, b) = (&u[..i], &u[i + 1..]);
            if a.is_empty() || !a.chars().all(|c| c.is_ascii_digit() || c == '.') {
                continue;
            }
            if b.is_empty() {
                return num(a);
            }
            if b.chars().all(|c| c.is_ascii_digit()) && !a.contains('.') {
                return num(&format!("{a}.{b}"));
            }
        }
    }
    None
}

/// A current: `500mA`, `2A`, `1.5 A`, `0.5`. A bare number is read only from a field.
pub fn parse_amps(text: &str, bare: bool) -> Option<f64> {
    let t = text.trim();
    if bare {
        if let Some(v) = num(t) {
            return Some(v);
        }
    }
    let joined = t.replace(" mA", "mA").replace(" A", "A");
    for w in words(&joined) {
        let u = w.to_ascii_uppercase();
        if let Some(a) = u.strip_suffix("MA") {
            if let Some(v) = num(a) {
                return Some(v / 1000.0);
            }
        } else if let Some(a) = u.strip_suffix('A') {
            if let Some(v) = num(a) {
                return Some(v);
            }
        }
    }
    None
}

/// A power: `1/10W`, `0.1W`, `100mW`, `1/4 W`, `0.25`. A bare number is read only from a field.
pub fn parse_watts(text: &str, bare: bool) -> Option<f64> {
    let t = text.trim();
    let frac = |s: &str| -> Option<f64> {
        match s.split_once('/') {
            Some((a, b)) => Some(num(a)? / num(b)?).filter(|v| v.is_finite() && *v > 0.0),
            None => num(s),
        }
    };
    if bare {
        if let Some(v) = frac(t) {
            return Some(v);
        }
    }
    let joined = t.replace(" W", "W").replace(" mW", "mW");
    for w in joined.split(|c: char| c.is_whitespace() || matches!(c, '_' | ',' | ';' | '(' | ')')) {
        let u = w.to_ascii_uppercase();
        if let Some(a) = u.strip_suffix("MW") {
            if let Some(v) = frac(a) {
                return Some(v / 1000.0);
            }
        } else if let Some(a) = u.strip_suffix('W') {
            if let Some(v) = frac(a) {
                return Some(v);
            }
        }
    }
    None
}

/// A resistance: `10k`, `4k7`, `1M`, `100R`, `0R1`, `100`, `1.5k`, `10 kΩ`.
pub fn parse_ohms(text: &str) -> Option<f64> {
    let mut it = text.split_whitespace();
    let mut first = it.next()?.to_owned();
    if let Some(next) = it.next() {
        if first.chars().all(|c| c.is_ascii_digit() || c == '.') && next.starts_with(['k', 'K', 'M', 'R', 'Ω', 'Ω']) {
            first.push_str(next);
        }
    }
    let t = first.trim_end_matches(['Ω', 'Ω']);
    let t = t.trim_end_matches("Ohm").trim_end_matches("ohm");
    for (c, m) in [('R', 1.0), ('r', 1.0), ('k', 1e3), ('K', 1e3), ('M', 1e6), ('m', 1e-3)] {
        if let Some(i) = t.find(c) {
            let (a, b) = (&t[..i], &t[i + c.len_utf8()..]);
            let a = if a.is_empty() { "0" } else { a };
            let v = if b.is_empty() {
                num(a)?
            } else if b.chars().all(|ch| ch.is_ascii_digit()) && !a.contains('.') {
                num(&format!("{a}.{b}"))?
            } else {
                return None;
            };
            return Some(v * m);
        }
    }
    num(t)
}

fn field<'a>(p: &'a RatedPart, names: &[&str]) -> Option<(&'a str, &'a str)> {
    for n in names {
        if let Some((k, v)) = p
            .fields
            .iter()
            .find(|(k, v)| k.eq_ignore_ascii_case(n) && !v.trim().is_empty())
        {
            return Some((k.as_str(), v.as_str()));
        }
    }
    None
}

fn prefix(reference: &str) -> String {
    reference
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Capacitor { tantalum: bool },
    Fuse,
    Ferrite,
    Resistor,
}

fn kind(p: &RatedPart) -> Option<Kind> {
    let lib = p.lib_id.to_ascii_lowercase();
    let text = format!("{} {} {}", p.lib_id, p.value, p.description).to_ascii_lowercase();
    match prefix(&p.reference).as_str() {
        "C" => Some(Kind::Capacitor {
            tantalum: ["tant", "polymer", "poscap", "os-con", "oscon"]
                .iter()
                .any(|k| text.contains(k)),
        }),
        "FB" => Some(Kind::Ferrite),
        "F" if lib.contains("fuse") || lib.contains("polyfuse") || text.contains("fuse") || text.contains("ptc") => {
            Some(Kind::Fuse)
        }
        "R" if lib.starts_with("device:r") => Some(Kind::Resistor),
        "L" if lib.contains("ferrite") => Some(Kind::Ferrite),
        _ => None,
    }
}

fn read(p: &RatedPart, names: &[&str], parse: fn(&str, bool) -> Option<f64>) -> Option<(f64, String)> {
    if let Some((k, v)) = field(p, names) {
        if let Some(x) = parse(v, true) {
            return Some((x, format!("its {k} field '{v}'")));
        }
    }
    for t in [&p.value, &p.description] {
        if let Some(x) = parse(t, false) {
            return Some((x, format!("'{t}'")));
        }
    }
    None
}

fn g(x: f64) -> String {
    let s = format!("{x:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The ratings check for every part with a known stress.
pub fn check(parts: &[RatedPart], rails: &BTreeMap<String, Rail>, derating: &Derating) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut push = |code: &'static str, message: String, reference: &str| {
        out.push(Finding {
            severity: if code == "RATING_EXCEEDED" {
                Severity::Error
            } else {
                Severity::Warning
            },
            code,
            message,
            objects: vec![reference.to_owned()],
        })
    };
    for p in parts {
        let Some(k) = kind(p) else { continue };
        let rail_of = |n: &String| rails.get(n);
        let supplies: Vec<&String> = p.nets.iter().filter(|n| !is_ground(n)).collect();
        let grounded = p.nets.iter().any(|n| is_ground(n));
        match k {
            Kind::Capacitor { tantalum } => {
                // Across a rail and ground: the rail's voltage; between two known rails: the difference.
                let stress = if grounded && supplies.len() == 1 {
                    rail_of(supplies[0])
                        .and_then(|r| r.volts.clone())
                        .map(|(v, from)| (v, supplies[0].clone(), from))
                } else if supplies.len() == 2 {
                    match (
                        rail_of(supplies[0]).and_then(|r| r.volts.clone()),
                        rail_of(supplies[1]).and_then(|r| r.volts.clone()),
                    ) {
                        (Some((a, _)), Some((b, _))) => Some((
                            (a - b).abs(),
                            format!("{} and {}", supplies[0], supplies[1]),
                            "their names or intent".to_owned(),
                        )),
                        _ => None,
                    }
                } else {
                    None
                };
                let Some((v, on, from)) = stress else { continue };
                if v <= 0.0 {
                    continue;
                }
                let factor = if tantalum {
                    derating.capacitor_tantalum
                } else {
                    derating.capacitor
                };
                let what = if tantalum {
                    "a tantalum or polymer capacitor"
                } else {
                    "a capacitor"
                };
                match read(p, &["Voltage", "Voltage Rating", "Rated Voltage", "V"], parse_volts) {
                    Some((rated, src)) => {
                        if rated < v {
                            push(
                                "RATING_EXCEEDED",
                                format!(
                                    "{} is rated {} V (from {src}), below the {} V of {on} (from {from})",
                                    p.reference,
                                    g(rated),
                                    g(v)
                                ),
                                &p.reference,
                            );
                        } else if rated < v * factor - 1e-9 {
                            push(
                                "RATING_LOW",
                                format!(
                                    "{} is rated {} V (from {src}); on {on} at {} V (from {from}), {what} should be rated at least {} V ({factor} × {} V)",
                                    p.reference,
                                    g(rated),
                                    g(v),
                                    g(v * factor),
                                    g(v)
                                ),
                                &p.reference,
                            );
                        }
                    }
                    None => push(
                        "RATING_UNKNOWN",
                        format!(
                            "{} is on {on} at {} V, but no voltage rating was found in its fields (Voltage) or value; add one to have it checked",
                            p.reference,
                            g(v)
                        ),
                        &p.reference,
                    ),
                }
            }
            Kind::Fuse | Kind::Ferrite => {
                let stress = supplies
                    .iter()
                    .filter_map(|n| rail_of(n).and_then(|r| r.amps).map(|a| (a, (*n).clone())))
                    .fold(None::<(f64, String)>, |m, x| match m {
                        Some(m) if m.0 >= x.0 => Some(m),
                        _ => Some(x),
                    });
                let Some((amps, on)) = stress else { continue };
                let (factor, what) = if k == Kind::Fuse {
                    (derating.fuse, "a fuse")
                } else {
                    (derating.ferrite, "a ferrite bead")
                };
                match read(p, &["Current", "Current Rating", "Rated Current", "I"], parse_amps) {
                    Some((rated, src)) => {
                        if rated < amps * factor - 1e-9 {
                            push(
                                "RATING_LOW",
                                format!(
                                    "{} is rated {} A (from {src}); {on} carries {} A (its intent), so {what} should be rated at least {} A ({factor} × {} A)",
                                    p.reference,
                                    g(rated),
                                    g(amps),
                                    g(amps * factor),
                                    g(amps)
                                ),
                                &p.reference,
                            );
                        }
                    }
                    None => push(
                        "RATING_UNKNOWN",
                        format!(
                            "{} is on {on} ({} A by its intent), but no current rating was found in its fields (Current) or value",
                            p.reference,
                            g(amps)
                        ),
                        &p.reference,
                    ),
                }
            }
            Kind::Resistor => {
                let Some(ohms) = parse_ohms(&p.value).filter(|o| *o > 0.0) else {
                    continue;
                };
                // Across a rail and ground it dissipates V²/R; between two rails with a known
                // current (a shunt) I²R with the smaller current.
                let stress = if grounded && supplies.len() == 1 {
                    rail_of(supplies[0]).and_then(|r| r.volts.clone()).map(|(v, from)| {
                        (
                            v * v / ohms,
                            format!("{} V across it ({} from {from}, to ground): V²/R", g(v), supplies[0]),
                        )
                    })
                } else if supplies.len() == 2 {
                    let a = rail_of(supplies[0]).and_then(|r| r.amps);
                    let b = rail_of(supplies[1]).and_then(|r| r.amps);
                    match (a, b) {
                        (Some(a), Some(b)) => {
                            let i = a.min(b);
                            Some((
                                i * i * ohms,
                                format!(
                                    "{} A through it ({} to {}, by their intent): I²R",
                                    g(i),
                                    supplies[0],
                                    supplies[1]
                                ),
                            ))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                let Some((watts, how)) = stress else { continue };
                if watts < 1e-6 {
                    continue;
                }
                let need = watts * derating.resistor_power;
                match read(p, &["Power", "Power Rating", "Wattage", "P"], parse_watts) {
                    Some((rated, src)) => {
                        if rated < watts {
                            push(
                                "RATING_EXCEEDED",
                                format!(
                                    "{} ({}) dissipates {} W with {how}, more than its {} W rating (from {src})",
                                    p.reference,
                                    p.value,
                                    g(watts),
                                    g(rated)
                                ),
                                &p.reference,
                            );
                        } else if rated < need - 1e-12 {
                            push(
                                "RATING_LOW",
                                format!(
                                    "{} ({}) dissipates {} W with {how}; rated {} W (from {src}), it should be rated at least {} W ({} × {} W)",
                                    p.reference,
                                    p.value,
                                    g(watts),
                                    g(rated),
                                    g(need),
                                    derating.resistor_power,
                                    g(watts)
                                ),
                                &p.reference,
                            );
                        }
                    }
                    None if need > 0.05 => push(
                        "RATING_UNKNOWN",
                        format!(
                            "{} ({}) dissipates {} W with {how}, but no power rating was found in its fields (Power) or value",
                            p.reference,
                            p.value,
                            g(watts)
                        ),
                        &p.reference,
                    ),
                    None => {}
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(reference: &str, lib: &str, value: &str, nets: &[&str]) -> RatedPart {
        RatedPart {
            reference: reference.into(),
            lib_id: lib.into(),
            value: value.into(),
            nets: nets.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn parses_ratings() {
        assert_eq!(parse_volts("10u 16V", false), Some(16.0));
        assert_eq!(parse_volts("100nF/50V", false), Some(50.0));
        assert_eq!(parse_volts("10uF_6V3", false), Some(6.3));
        assert_eq!(parse_volts("6.3 V", false), Some(6.3));
        assert_eq!(parse_volts("25VDC", false), Some(25.0));
        assert_eq!(parse_volts("16", true), Some(16.0));
        assert_eq!(parse_volts("10u", false), None);
        assert_eq!(parse_amps("500mA", false), Some(0.5));
        assert_eq!(parse_amps("PTC 1.5 A", false), Some(1.5));
        assert_eq!(parse_watts("0603 1/10W", false), Some(0.1));
        assert_eq!(parse_watts("100mW", false), Some(0.1));
        assert_eq!(parse_watts("1/4", true), Some(0.25));
        assert_eq!(parse_ohms("10k"), Some(10_000.0));
        assert_eq!(parse_ohms("4k7"), Some(4_700.0));
        assert_eq!(parse_ohms("0R1"), Some(0.1));
        assert_eq!(parse_ohms("100"), Some(100.0));
        assert_eq!(parse_ohms("1.5k 1%"), Some(1_500.0));
        assert_eq!(parse_ohms("10 kΩ"), Some(10_000.0));
    }

    #[test]
    fn capacitors_fuses_and_resistors_against_their_rails() {
        let nets: Vec<String> = ["+5V", "+3V3", "GND", "+12V", "VIN"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut amps = BTreeMap::new();
        amps.insert("+5V".to_owned(), 1.0);
        amps.insert("VIN".to_owned(), 1.2);
        let rails = rails(&nets, &BTreeMap::new(), &amps);
        let mut tant = part("C4", "Device:C_Polarized", "22u 10V", &["+5V", "GND"]);
        tant.description = "Tantalum capacitor".into();
        let mut fused = part("F1", "Device:Fuse", "Fuse", &["VIN", "+5V"]);
        fused.fields.insert("Current".into(), "1A".into());
        let parts = vec![
            part("C1", "Device:C", "10u 6.3V", &["+5V", "GND"]),
            part("C2", "Device:C", "10u 16V", &["+5V", "GND"]),
            part("C3", "Device:C", "10u 4V", &["+5V", "GND"]),
            tant,
            part("C5", "Device:C", "100n", &["+12V", "GND"]),
            fused,
            part("R1", "Device:R", "100 0603 1/10W", &["+12V", "GND"]),
            part("R2", "Device:R", "10k", &["+3V3", "GND"]),
        ];
        let f = check(&parts, &rails, &Derating::default());
        let got: Vec<(&str, &str)> = f.iter().map(|f| (f.code, f.objects[0].as_str())).collect();
        // 6.3 V on 5 V: under 1.5 × 5 = 7.5 V.
        assert!(got.contains(&("RATING_LOW", "C1")), "{got:?}");
        assert!(!got.iter().any(|g| g.1 == "C2"), "{got:?}");
        assert!(got.contains(&("RATING_EXCEEDED", "C3")), "{got:?}");
        // A 10 V tantalum on 5 V needs 2 × 5 = 10 V: just enough.
        assert!(!got.iter().any(|g| g.1 == "C4"), "{got:?}");
        assert!(got.contains(&("RATING_UNKNOWN", "C5")), "{got:?}");
        // 1 A fuse on a 1.2 A rail: under 1.25 × 1.2 = 1.5 A.
        assert!(got.contains(&("RATING_LOW", "F1")), "{got:?}");
        // 144/100 = 1.44 W on a 0.1 W resistor.
        assert!(got.contains(&("RATING_EXCEEDED", "R1")), "{got:?}");
        // 10.89/10000 W needs no rating.
        assert!(!got.iter().any(|g| g.1 == "R2"), "{got:?}");
        let c1 = f.iter().find(|f| f.objects[0] == "C1").unwrap();
        assert!(
            c1.message.contains("7.5 V") && c1.message.contains("'10u 6.3V'"),
            "{}",
            c1.message
        );
    }
}
