// SPDX-License-Identifier: GPL-3.0-or-later
//! JLCPCB's placement file (Phase 24): the rotation and centre JLCPCB expects, from KiCad's position
//! file and the board.
//!
//! JLCPCB turns some packages differently from KiCad and measures a part from the middle of its
//! soldered pads. The turn comes from the part's own `JLC Rotation` field when it has one, else from
//! a table by package name. The table is a starting point, not proof: the same package can be drawn
//! turned differently for different LCSC parts, so every part that could be wrong is listed for the
//! user to look at in JLCPCB's placement preview.
//!
//! The table is that of JLCKicadTools (`cpl_rotations_db.csv`, Copyright (C) 2019 Matthew Lai,
//! GPL-3.0-or-later, <https://github.com/matthewlai/JLCKicadTools>), as prefixes: the last one that
//! matches counts, as there.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::board::{Board, BoardFootprint};
use crate::geometry::{Point, Rect};

/// The field with a part's own correction: degrees added to KiCad's rotation (0 for none).
pub const ROTATION_FIELD: &str = "JLC Rotation";
const ROTATION_ALIASES: &[&str] = &[ROTATION_FIELD, "JLCPCB Rotation", "JLC_Rotation"];

/// Package name prefix, degrees added.
const TABLE: &[(&str, i32)] = &[
    ("R_Array_Convex_", 90),
    ("R_Array_Concave_", 90),
    ("SOT-223", 180),
    ("SOT-23", 270),
    ("SOT-89", 180),
    ("TSOT-23", 180),
    ("SOT-353", 180),
    ("SOT-363", 180),
    ("LQFP-", 270),
    ("TQFP-", 270),
    ("SOP-", 270),
    ("TSSOP-", 270),
    ("SSOP-", 270),
    ("DFN-", 270),
    ("SOIC-", 270),
    ("SOP-18_", 0),
    ("VSSOP-8_", 180),
    ("VSSOP-10_", 270),
    ("VSON-8_", 270),
    ("TSOP-6", 270),
    ("UDFN-10", 270),
    ("USON-10", 270),
    ("TDSON-8-1", 270),
    ("CP_EIA-", 180),
    ("CP_Elec_8x5.4", 180),
    ("CP_Elec_8x10.5", 180),
    ("CP_Elec_6.3x7.7", 180),
    ("CP_Elec_8x6.7", 180),
    ("CP_Elec_8x10", 180),
    ("CP_Elec_10x10", 180),
    ("Bosch_LGA-8_2x2.5mm_P0.65mm_ClockwisePinNumbering", 90),
    ("PowerPAK_SO-8_Single", 270),
    ("HTSSOP-28-1EP_4.4x9.7m", 270),
    ("PUIAudio_SMT_0825_S_4_", 270),
    ("USB_C_Receptacle_HRO_TYPE-C-31-M-1", 180),
    ("ESP32-W", 270),
    ("SOIC127P798X216-8N", 270),
    ("SW_DIP_SPSTx01_Slide_Copal_CHS-01B_W7.62mm_P1.27mm", 180),
    ("BatteryHolder_Keystone_1060_1x2032", 180),
    ("SO-14", 270),
    ("HTSSOP-", 270),
    ("Relay_DPDT_Omron_G6K-2F-Y", 270),
    ("RP2040-QFN-56", 270),
    ("TO-277", 90),
    ("SW_SPST_B3", 90),
    ("Transformer_Ethernet_Pulse_HX0068ANL", 270),
    ("JST_GH_SM", 180),
    ("JST_PH_S", 180),
    ("Diodes_PowerDI3333-8", 270),
    ("Quectel_L80-R", 270),
    ("SC-74-6", 180),
    ("SOT-143", 180),
    ("PinHeader_2x05_P1.27mm_Vertical", 90),
    ("LED_WS2812B-2020_PLCC4_2.0x2.0mm", 90),
    ("WSON-8-1EP_6x5mm_P1.27mm", 270),
];

/// The table's rule for QFN packages of these pin counts, whoever makes them
/// (`^(.*?_|V)?QFN-(16|20|24|28|40)(-|_|$)`).
fn is_table_qfn(package: &str) -> bool {
    package.match_indices("QFN-").any(|(i, _)| {
        let before = &package[..i];
        let after = &package[i + 4..];
        (before.is_empty() || before == "V" || before.ends_with('_'))
            && ["16", "20", "24", "28", "40"].iter().any(|n| {
                after
                    .strip_prefix(n)
                    .is_some_and(|r| r.is_empty() || r.starts_with(['-', '_']))
            })
    })
}

/// The table's correction for a package (a footprint's name without its library), in degrees, with
/// the rule that gave it.
pub fn table_rotation(package: &str) -> Option<(i32, &'static str)> {
    TABLE
        .iter()
        .rev()
        .find(|(prefix, _)| package.starts_with(prefix))
        .map(|(prefix, deg)| (*deg, *prefix))
        .or_else(|| is_table_qfn(package).then_some((270, "QFN-16/20/24/28/40")))
        .or_else(|| is_ipc_name(package).then_some((270, "IPC-7351 name, pin 1 top left as in KiCad's SOIC")))
}

/// Not in the table: an IPC-7351 name with its pitch (`SOIC127P600X175-8N`, `SON40P...`), as part
/// libraries give. Pin 1 is at the top left, as in KiCad's own SOIC, SOP, QFP, and DFN.
fn is_ipc_name(package: &str) -> bool {
    ["SOIC", "SOP", "QFP", "QFN", "SON"].iter().any(|family| {
        package.strip_prefix(family).is_some_and(|r| {
            let digits = r.chars().take_while(char::is_ascii_digit).count();
            digits > 0 && r[digits..].starts_with('P')
        })
    })
}

/// Where a part's turn comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationSource {
    /// The part's `JLC Rotation` field.
    Field,
    /// The table by package name.
    Table,
    /// Neither: KiCad's rotation is kept.
    None,
}

/// What the placement file says differently from KiCad for one part.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Correction {
    pub reference: String,
    pub package: String,
    pub rotation_from: f64,
    pub rotation_to: f64,
    pub source: RotationSource,
    /// How far the centre moves, mm, in the position file's axes (y up).
    pub moved_mm: (f64, f64),
    pub why: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Placement {
    /// The file in JLCPCB's columns, corrected.
    #[serde(skip)]
    pub csv: String,
    /// The same without any correction, as KiCad has it.
    #[serde(skip)]
    pub kicad_csv: String,
    pub corrections: Vec<Correction>,
    /// Parts whose turn is not confirmed by a field and could be wrong: all but two-pad passives.
    pub check_in_preview: Vec<String>,
    pub warnings: Vec<String>,
}

/// The columns of one CSV line; a quoted value may hold commas and doubled quotes.
pub fn csv_columns(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                out.last_mut().expect("one column").push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(String::new()),
            c => out.last_mut().expect("one column").push(c),
        }
    }
    out
}

/// `text` as one CSV value, quoted.
pub fn csv_value(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// The middle of a footprint's soldered pads; none when it has none. Holes without copper and pads
/// that are only paste are left out.
pub fn solder_centre(f: &BoardFootprint) -> Option<Point> {
    let soldered = f
        .pads
        .iter()
        .filter(|p| p.kind != "np_thru_hole" && (p.layers.is_empty() || p.layers.iter().any(|l| l.ends_with(".Cu"))));
    let corners = soldered.flat_map(|p| match p.copper() {
        Some(r) => vec![r.min, r.max],
        None => vec![p.at],
    });
    let r: Rect = Rect::from_points(corners)?;
    Some(Point::new(
        crate::geometry::Nm((r.min.x.0 + r.max.x.0) / 2),
        crate::geometry::Nm((r.min.y.0 + r.max.y.0) / 2),
    ))
}

fn turn(deg: f64) -> f64 {
    let d = deg.rem_euclid(360.0);
    // 359.9999999 is a rounding of 0.
    if 360.0 - d < 1e-6 {
        0.0
    } else {
        d
    }
}

/// Parts that look the same turned by 180 degrees and are drawn the same way everywhere: two-pad
/// resistors, capacitors, inductors, ferrites, fuses, jumpers, and test points.
fn turn_cannot_be_wrong(reference: &str, package: &str, pads: usize) -> bool {
    let letters: String = reference.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    pads <= 2 && !package.starts_with("CP_") && matches!(letters.as_str(), "R" | "C" | "L" | "FB" | "F" | "JP" | "TP")
}

/// JLCPCB's placement file from KiCad's position file (`Ref,Val,Package,PosX,PosY,Rot,Side`).
/// `fields` gives a part's fields by reference.
pub fn placement(kicad_csv: &str, board: &Board, fields: &BTreeMap<String, BTreeMap<String, String>>) -> Placement {
    const HEADER: &str = "Designator,Val,Package,Mid X,Mid Y,Rotation,Layer\n";
    let mut out = Placement {
        csv: HEADER.to_owned(),
        kicad_csv: HEADER.to_owned(),
        ..Default::default()
    };
    let by_ref: BTreeMap<&str, &BoardFootprint> = board.footprints.iter().map(|f| (f.reference.as_str(), f)).collect();
    for line in kicad_csv.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        let cols = csv_columns(line);
        let numbers = |i: usize| cols.get(i).and_then(|c| c.trim().parse::<f64>().ok());
        let (Some(x), Some(y), Some(rot)) = (numbers(3), numbers(4), numbers(5)) else {
            out.warnings.push(format!(
                "a line of KiCad's position file was not understood and is left out: {line}"
            ));
            continue;
        };
        let (reference, package) = (cols[0].as_str(), cols[2].as_str());
        let bottom = cols.get(6).is_some_and(|s| s.trim() == "bottom");
        let layer = if bottom { "Bottom" } else { "Top" };
        let head = format!(
            "{},{},{}",
            csv_value(reference),
            csv_value(&cols[1]),
            csv_value(package)
        );
        out.kicad_csv
            .push_str(&format!("{head},{x:.6},{y:.6},{rot:.6},{layer}\n"));

        let mut why = Vec::new();
        let given = fields.get(reference).and_then(|f| {
            ROTATION_ALIASES
                .iter()
                .find_map(|n| f.get(*n))
                .map(|v| v.trim())
                .filter(|v| !v.is_empty())
        });
        let own = given.and_then(|v| {
            let number = v
                .trim_end_matches('°')
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|d| d.is_finite());
            if number.is_none() {
                out.warnings.push(format!(
                    "{reference}: its {ROTATION_FIELD} field is '{v}', not a number of degrees; it is not used"
                ));
            }
            number
        });
        let (deg, source) = match (own, table_rotation(package)) {
            (Some(d), _) => {
                why.push(format!("{ROTATION_FIELD} field: {d} degrees added"));
                (d, RotationSource::Field)
            }
            (None, Some((d, rule))) => {
                why.push(format!("table rule {rule}: {d} degrees added"));
                (f64::from(d), RotationSource::Table)
            }
            (None, None) => (0.0, RotationSource::None),
        };
        // On the bottom JLCPCB looks from below: its turn runs the other way, from the other side.
        let rotation = if bottom {
            why.push("bottom side: JLCPCB counts 180 degrees minus KiCad's".to_owned());
            turn(180.0 - rot + deg)
        } else {
            turn(rot + deg)
        };
        let mut moved = (0.0, 0.0);
        let mut pads = 0;
        if let Some(f) = by_ref.get(reference) {
            pads = f.pads.len();
            if let Some(c) = solder_centre(f) {
                let d = (
                    (c.x.0 - f.position.x.0) as f64 / 1e6,
                    (f.position.y.0 - c.y.0) as f64 / 1e6,
                );
                if d.0.hypot(d.1) >= 0.01 {
                    moved = d;
                    why.push("measured from the middle of the soldered pads".to_owned());
                }
            }
        }
        out.csv.push_str(&format!(
            "{head},{:.6},{:.6},{rotation:.6},{layer}\n",
            x + moved.0,
            y + moved.1
        ));
        if (turn(rot) - rotation).abs() > 1e-6 || moved != (0.0, 0.0) {
            out.corrections.push(Correction {
                reference: reference.to_owned(),
                package: package.to_owned(),
                rotation_from: rot,
                rotation_to: rotation,
                source,
                moved_mm: moved,
                why,
            });
        }
        if source != RotationSource::Field && !turn_cannot_be_wrong(reference, package, pads) {
            out.check_in_preview.push(reference.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::BoardPad;
    use crate::geometry::Nm;

    fn pad(number: &str, x: f64, y: f64, kind: &str) -> BoardPad {
        BoardPad {
            number: number.into(),
            kind: kind.into(),
            at: Point::from_mm(x, y).unwrap(),
            net: "N".into(),
            size: Some((Nm(1_000_000), Nm(1_000_000))),
            angle_deg: 0.0,
            layers: vec!["F.Cu".into()],
            ..Default::default()
        }
    }

    fn part(reference: &str, x: f64, y: f64, pads: Vec<BoardPad>) -> BoardFootprint {
        BoardFootprint {
            id: reference.into(),
            reference: reference.into(),
            value: String::new(),
            lib_id: String::new(),
            layer: "F.Cu".into(),
            position: Point::from_mm(x, y).unwrap(),
            rotation_deg: 0.0,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads,
            courtyard: None,
            courtyard_local: None,
        }
    }

    #[test]
    fn the_last_rule_that_matches_counts() {
        let deg = |p: &str| table_rotation(p).map(|r| r.0);
        assert_eq!(deg("SOT-23-6"), Some(270));
        assert_eq!(deg("SOT-223-3_TabPin2"), Some(180));
        assert_eq!(deg("SOP-8_3.9x4.9mm_P1.27mm"), Some(270));
        assert_eq!(deg("SOP-18_7.0x12.5mm_P1.27mm"), Some(0));
        assert_eq!(deg("QFN-24-1EP_4x4mm"), Some(270));
        assert_eq!(deg("Texas_RGE_QFN-24_4x4mm"), Some(270));
        assert_eq!(deg("VQFN-16"), Some(270));
        assert_eq!(deg("QFN-32-1EP_5x5mm"), None);
        assert_eq!(deg("WQFN-16"), None);
        assert_eq!(deg("R_0805_2012Metric"), None);
        assert_eq!(deg("SOIC127P600X175-8N"), Some(270));
        assert_eq!(deg("SON40P200X200X80-11N"), Some(270));
        assert_eq!(deg("SOT95P280X145-6N"), None);
        assert_eq!(deg("SONIC"), None);
    }

    #[test]
    fn a_line_with_commas_in_a_quoted_value_is_read() {
        assert_eq!(
            csv_columns(r#""J1","5 ""V""","MKDS-1,5-2",1.0,-2.0,90.0,top"#),
            ["J1", "5 \"V\"", "MKDS-1,5-2", "1.0", "-2.0", "90.0", "top"]
        );
    }

    #[test]
    fn turns_and_centres_are_corrected_and_said() {
        let board = Board {
            footprints: vec![
                part(
                    "U1",
                    10.0,
                    10.0,
                    (0..8)
                        .map(|i| pad(&i.to_string(), if i < 4 { 8.0 } else { 12.0 }, 10.0, "smd"))
                        .collect(),
                ),
                // Pin 1 is the origin; the hole without copper does not count.
                part(
                    "J1",
                    20.0,
                    10.0,
                    vec![
                        pad("1", 20.0, 10.0, "thru_hole"),
                        pad("2", 20.0, 15.0, "thru_hole"),
                        pad("", 40.0, 10.0, "np_thru_hole"),
                    ],
                ),
                part(
                    "R1",
                    5.0,
                    5.0,
                    vec![pad("1", 4.0, 5.0, "smd"), pad("2", 6.0, 5.0, "smd")],
                ),
                part(
                    "Q1",
                    5.0,
                    9.0,
                    vec![
                        pad("1", 4.0, 9.0, "smd"),
                        pad("2", 5.0, 9.0, "smd"),
                        pad("3", 6.0, 9.0, "smd"),
                    ],
                ),
                part("Q2", 5.0, 9.0, vec![]),
            ],
            ..Default::default()
        };
        let csv = "Ref,Val,Package,PosX,PosY,Rot,Side\n\
                   \"U1\",\"X\",\"SOIC-8_3.9x4.9mm_P1.27mm\",10.0,-10.0,180.0,top\n\
                   \"J1\",\"IN\",\"MKDS-1,5-2-5.08\",20.0,-10.0,0.0,top\n\
                   \"R1\",\"10k\",\"R_0805_2012Metric\",5.0,-5.0,90.0,top\n\
                   \"Q1\",\"NMOS\",\"SOT-23\",5.0,-9.0,0.0,top\n\
                   \"Q2\",\"NMOS\",\"SOT-23\",5.0,-9.0,90.0,bottom\n";
        let field = |v: &str| BTreeMap::from([(ROTATION_FIELD.to_owned(), v.to_owned())]);
        let fields = BTreeMap::from([("Q1".to_owned(), field("180")), ("R1".to_owned(), field("abc"))]);
        let p = placement(csv, &board, &fields);
        let lines: Vec<&str> = p.csv.lines().collect();
        assert_eq!(lines[0], "Designator,Val,Package,Mid X,Mid Y,Rotation,Layer");
        assert_eq!(
            lines[1],
            "\"U1\",\"X\",\"SOIC-8_3.9x4.9mm_P1.27mm\",10.000000,-10.000000,90.000000,Top"
        );
        assert_eq!(
            lines[2],
            "\"J1\",\"IN\",\"MKDS-1,5-2-5.08\",20.000000,-12.500000,0.000000,Top"
        );
        assert_eq!(
            lines[3],
            "\"R1\",\"10k\",\"R_0805_2012Metric\",5.000000,-5.000000,90.000000,Top"
        );
        assert!(
            lines[4].ends_with(",180.000000,Top"),
            "the field wins over the table: {}",
            lines[4]
        );
        // 180 - 90 + 270 = 360.
        assert!(lines[5].ends_with(",0.000000,Bottom"), "{}", lines[5]);
        assert!(p
            .kicad_csv
            .contains("\"MKDS-1,5-2-5.08\",20.000000,-10.000000,0.000000,Top"));
        let changed: Vec<&str> = p.corrections.iter().map(|c| c.reference.as_str()).collect();
        assert_eq!(changed, ["U1", "J1", "Q1", "Q2"]);
        assert_eq!(p.corrections[1].moved_mm, (0.0, -2.5));
        assert_eq!(p.check_in_preview, ["U1", "J1", "Q2"], "Q1 is confirmed by its field");
        assert!(
            p.warnings.len() == 1 && p.warnings[0].contains("R1"),
            "{:?}",
            p.warnings
        );
    }
}
