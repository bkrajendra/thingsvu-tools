// SPDX-License-Identifier: GPL-3.0-or-later
//! Parts brought into a project library (Phase 18): the names they get, the fields they carry,
//! where their 3D model comes from, and the checks between a symbol and its footprint before
//! anything is written.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::geometry::Rect;
use crate::validation::{Finding, Severity};

/// The project library's name: `thingsvu.kicad_sym`, `thingsvu.pretty`, `thingsvu.3dshapes`
/// under `<project>/libraries/` (decided as X3).
pub const LIBRARY: &str = "thingsvu";

/// A symbol as the checks see it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SymbolFacts {
    pub name: String,
    /// (number, name, electrical type) of every pin of every unit.
    pub pins: Vec<(String, String, String)>,
    pub properties: BTreeMap<String, String>,
    pub units: u32,
}

/// A footprint as the checks see it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FootprintFacts {
    pub name: String,
    /// (number, kind, width, height) in nm, and whether a through hole has a drill.
    pub pads: Vec<PadFacts>,
    pub courtyard: Option<Rect>,
    /// Layers the footprint draws on (`F.Fab`, `F.SilkS`, …).
    pub layers: BTreeSet<String>,
    /// The 3D model paths it names.
    pub models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PadFacts {
    pub number: String,
    pub kind: String,
    pub size_nm: (i64, i64),
    pub drill_nm: Option<i64>,
}

/// Where a part's 3D model comes from (X2: nothing is downloaded by the server).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSource {
    /// A STEP or WRL file the user or assistant saved, copied into the project library.
    File { path: String },
    /// The model of a footprint in KiCad's own libraries, by that footprint's model path.
    KicadLibrary { footprint: String, path: String },
    /// A box generated from the courtyard and a height, marked as a placeholder.
    Placeholder { height_mm: f64 },
    /// No model.
    None,
}

/// A symbol name or footprint name made from a part number: letters, digits, and `-_.+`, the
/// rest replaced by `_`.
pub fn library_name(text: &str) -> String {
    let s: String = text
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.+".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    s.trim_matches('_').to_owned()
}

fn finding(severity: Severity, code: &'static str, message: String) -> Finding {
    Finding {
        severity,
        code,
        message,
        objects: vec![],
    }
}

/// The checks before an import (18.3): the symbol's pins against the footprint's pads, the
/// footprint's courtyard, fab, and silkscreen, pad sizes and drills, and pin 1. Errors stop an
/// import unless the caller accepts them.
pub fn check_part(symbol: Option<&SymbolFacts>, footprint: Option<&FootprintFacts>) -> Vec<Finding> {
    use Severity::{Error, Warning};
    let mut out = Vec::new();
    if let Some(s) = symbol {
        if s.pins.is_empty() {
            out.push(finding(
                Error,
                "SYMBOL_NO_PINS",
                format!("symbol {} has no pins", s.name),
            ));
        }
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        for (n, _, _) in &s.pins {
            *seen.entry(n.as_str()).or_default() += 1;
        }
        let stacked: Vec<&str> = seen.iter().filter(|(_, c)| **c > 1).map(|(n, _)| *n).collect();
        if !stacked.is_empty() && s.units <= 1 {
            out.push(finding(
                Warning,
                "SYMBOL_PIN_REPEATED",
                format!(
                    "symbol {} has more than one pin numbered {}",
                    s.name,
                    stacked.join(", ")
                ),
            ));
        }
        let untyped: Vec<&str> = s
            .pins
            .iter()
            .filter(|(_, _, t)| t.is_empty() || t == "unspecified")
            .map(|(n, _, _)| n.as_str())
            .collect();
        if !untyped.is_empty() {
            out.push(finding(
                Warning,
                "SYMBOL_PIN_UNTYPED",
                format!(
                    "pins {} of {} have no electrical type; ERC cannot check them",
                    untyped.join(", "),
                    s.name
                ),
            ));
        }
        let passive = s.pins.iter().filter(|(_, _, t)| t == "passive").count();
        if s.pins.len() > 3 && passive == s.pins.len() {
            out.push(finding(
                Warning,
                "SYMBOL_ALL_PASSIVE",
                format!(
                    "every pin of {} is passive, as generated libraries often make them; ERC will not catch an undriven supply; set the real types with pin_types",
                    s.name
                ),
            ));
        }
    }
    if let Some(f) = footprint {
        if f.pads.is_empty() {
            out.push(finding(
                Error,
                "FOOTPRINT_NO_PADS",
                format!("footprint {} has no pads", f.name),
            ));
        }
        if f.courtyard.is_none() {
            out.push(finding(
                Warning,
                "FOOTPRINT_NO_COURTYARD",
                format!("footprint {} has no courtyard; DRC cannot keep parts apart", f.name),
            ));
        }
        if !f.layers.iter().any(|l| l.ends_with(".Fab")) {
            out.push(finding(
                Warning,
                "FOOTPRINT_NO_FAB",
                format!("footprint {} draws nothing on the fab layer", f.name),
            ));
        }
        if !f.layers.iter().any(|l| l.ends_with(".SilkS")) {
            out.push(finding(
                Warning,
                "FOOTPRINT_NO_SILK",
                format!("footprint {} draws nothing on the silkscreen", f.name),
            ));
        }
        for p in &f.pads {
            let (w, h) = p.size_nm;
            if p.kind != "np_thru_hole" && (w < 100_000 || h < 100_000 || w > 30_000_000 || h > 30_000_000) {
                out.push(finding(
                    Error,
                    "PAD_SIZE_IMPLAUSIBLE",
                    format!(
                        "pad {} of {} is {:.3} x {:.3} mm",
                        p.number,
                        f.name,
                        w as f64 / 1e6,
                        h as f64 / 1e6
                    ),
                ));
            }
            if p.kind.contains("thru_hole") && p.drill_nm.is_none_or(|d| d <= 0) {
                out.push(finding(
                    Error,
                    "PAD_NO_DRILL",
                    format!("through-hole pad {} of {} has no drill", p.number, f.name),
                ));
            }
        }
        let numbers: BTreeSet<&str> = f.pads.iter().map(|p| p.number.as_str()).collect();
        if !numbers.is_empty() && !numbers.contains("1") && !numbers.contains("A1") {
            out.push(finding(
                Warning,
                "FOOTPRINT_NO_PIN_1",
                format!(
                    "footprint {} has no pad 1 (or A1); check its orientation by hand",
                    f.name
                ),
            ));
        }
    }
    if let (Some(s), Some(f)) = (symbol, footprint) {
        let pins: BTreeSet<&str> = s.pins.iter().map(|(n, _, _)| n.as_str()).collect();
        let pads: BTreeSet<&str> = f
            .pads
            .iter()
            .filter(|p| p.kind != "np_thru_hole" && !p.number.is_empty())
            .map(|p| p.number.as_str())
            .collect();
        let missing: Vec<&str> = pins.difference(&pads).copied().collect();
        let extra: Vec<&str> = pads.difference(&pins).copied().collect();
        if !missing.is_empty() {
            out.push(finding(
                Error,
                "PIN_WITHOUT_PAD",
                format!("pins {} of {} have no pad in {}", missing.join(", "), s.name, f.name),
            ));
        }
        if !extra.is_empty() {
            out.push(finding(
                Warning,
                "PAD_WITHOUT_PIN",
                format!(
                    "pads {} of {} have no pin in {}: an exposed pad or a mounting pad, or a wrong footprint",
                    extra.join(", "),
                    f.name,
                    s.name
                ),
            ));
        }
    }
    out
}

/// A VRML box standing in for a part's body (18.4), `w` × `l` × `h` mm, centred on the
/// footprint's origin offset by (`cx`, `cy`) mm. KiCad reads VRML in units of 0.1 inch.
pub fn placeholder_vrml(w: f64, l: f64, h: f64, cx: f64, cy: f64) -> String {
    let u = |mm: f64| mm / 2.54;
    format!(
        "#VRML V2.0 utf8\n# thingsvu-tools placeholder: a box of the part's courtyard and height, not the real part\n\
         Transform {{\n  translation {:.4} {:.4} {:.4}\n  children [\n    Shape {{\n      appearance Appearance {{ material Material {{ diffuseColor 0.85 0.55 0.1 transparency 0.2 }} }}\n      geometry Box {{ size {:.4} {:.4} {:.4} }}\n    }}\n  ]\n}}\n",
        u(cx),
        -u(cy),
        u(h / 2.0),
        u(w),
        u(l),
        u(h)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Nm, Point};

    fn pad(n: &str) -> PadFacts {
        PadFacts {
            number: n.into(),
            kind: "smd".into(),
            size_nm: (600_000, 1_150_000),
            drill_nm: None,
        }
    }

    fn sot23_5() -> (SymbolFacts, FootprintFacts) {
        let s = SymbolFacts {
            name: "LDO1".into(),
            pins: ["1", "2", "3", "4", "5"]
                .iter()
                .map(|n| (n.to_string(), format!("P{n}"), "passive".to_string()))
                .collect(),
            units: 1,
            ..Default::default()
        };
        let f = FootprintFacts {
            name: "SOT-23-5".into(),
            pads: ["1", "2", "3", "4", "5"].iter().map(|n| pad(n)).collect(),
            courtyard: Some(Rect {
                min: Point::new(Nm(-2_000_000), Nm(-1_800_000)),
                max: Point::new(Nm(2_000_000), Nm(1_800_000)),
            }),
            layers: ["F.Cu", "F.Fab", "F.SilkS", "F.CrtYd"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            models: vec![],
        };
        (s, f)
    }

    #[test]
    fn a_matching_part_passes_with_a_note_on_passive_pins() {
        let (s, f) = sot23_5();
        let codes: Vec<&str> = check_part(Some(&s), Some(&f)).iter().map(|f| f.code).collect();
        assert_eq!(codes, ["SYMBOL_ALL_PASSIVE"]);
    }

    #[test]
    fn a_missing_pad_is_an_error_and_an_extra_one_a_warning() {
        let (s, mut f) = sot23_5();
        f.pads.remove(4);
        f.pads.push(pad("EP"));
        let findings = check_part(Some(&s), Some(&f));
        let codes: Vec<(&str, Severity)> = findings.iter().map(|f| (f.code, f.severity)).collect();
        assert!(codes.contains(&("PIN_WITHOUT_PAD", Severity::Error)), "{codes:?}");
        assert!(codes.contains(&("PAD_WITHOUT_PIN", Severity::Warning)), "{codes:?}");
    }

    #[test]
    fn bad_pads_and_missing_layers() {
        let (_, mut f) = sot23_5();
        f.pads[0].size_nm = (0, 0);
        f.pads.push(PadFacts {
            number: "6".into(),
            kind: "thru_hole".into(),
            size_nm: (1_500_000, 1_500_000),
            drill_nm: None,
        });
        f.courtyard = None;
        f.layers.retain(|l| l == "F.Cu");
        let codes: Vec<&str> = check_part(None, Some(&f)).iter().map(|f| f.code).collect();
        for c in [
            "PAD_SIZE_IMPLAUSIBLE",
            "PAD_NO_DRILL",
            "FOOTPRINT_NO_COURTYARD",
            "FOOTPRINT_NO_FAB",
            "FOOTPRINT_NO_SILK",
        ] {
            assert!(codes.contains(&c), "{c}: {codes:?}");
        }
    }

    #[test]
    fn names_and_the_placeholder_box() {
        assert_eq!(library_name("AP2112K-3.3TRG1"), "AP2112K-3.3TRG1");
        assert_eq!(library_name(" ESP32 S3/WROOM "), "ESP32_S3_WROOM");
        let v = placeholder_vrml(2.54, 5.08, 2.54, 0.0, 0.0);
        assert!(v.contains("size 1.0000 2.0000 1.0000"), "{v}");
        assert!(v.contains("placeholder"));
    }
}
