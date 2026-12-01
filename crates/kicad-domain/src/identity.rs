// SPDX-License-Identifier: GPL-3.0-or-later
//! Part identity (Phase 22.5, G5; Y6): where a part came from and what was checked, kept on the
//! symbol in two hidden fields written only through plans:
//!
//! - `thingsvu_source`: `zip:<file name>`, `text`, `library:<lib>`, `pcbparts:<part number>`.
//! - `thingsvu_check`: `<result> <date> id=<hash> [pins=<hash>]`, where the result is `ok`,
//!   `warnings`, or `errors` (the import's checks, as `lib_check`), or `lookup` (a part number
//!   recorded from a parts lookup), `id` hashes the symbol's name and its footprint, and `pins`
//!   the symbol's pin numbers and the footprint's pad numbers.
//!
//! `bom_review` then reports `PART_UNVERIFIED` (no record; informs only, since most library parts
//! never had one) and `PART_CHANGED` (the footprint or the pins differ from what was checked).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::stamp::fnv64;
use crate::validation::{Finding, Severity};

pub const SOURCE_FIELD: &str = "thingsvu_source";
pub const CHECK_FIELD: &str = "thingsvu_check";

/// The symbol's own name, without its library (`thingsvu:TPS62` is `TPS62`).
pub fn symbol_name(library_id: &str) -> &str {
    library_id.split_once(':').map(|(_, n)| n).unwrap_or(library_id)
}

/// Hashes what the part is: its symbol's name and its footprint.
pub fn id_hash(library_id: &str, footprint: &str) -> String {
    fnv64(&format!("{}|{}", symbol_name(library_id), footprint.trim()))[..8].to_owned()
}

/// Hashes the symbol's pin numbers and the footprint's pad numbers (each set sorted).
pub fn pins_hash(pins: &[String], pads: &[String]) -> String {
    let p: BTreeSet<&str> = pins.iter().map(String::as_str).collect();
    let q: BTreeSet<&str> = pads.iter().map(String::as_str).filter(|s| !s.is_empty()).collect();
    fnv64(&format!(
        "{}|{}",
        p.into_iter().collect::<Vec<_>>().join(","),
        q.into_iter().collect::<Vec<_>>().join(",")
    ))[..8]
        .to_owned()
}

/// What `thingsvu_check` holds.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckRecord {
    pub result: String,
    pub date: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pins: Option<String>,
}

impl CheckRecord {
    pub fn text(&self) -> String {
        let mut s = format!("{} {} id={}", self.result, self.date, self.id);
        if let Some(p) = &self.pins {
            s.push_str(&format!(" pins={p}"));
        }
        s
    }

    pub fn parse(text: &str) -> Option<CheckRecord> {
        let mut w = text.split_whitespace();
        let result = w.next()?.to_owned();
        let date = w.next()?.to_owned();
        let (mut id, mut pins) = (None, None);
        for x in w {
            if let Some(v) = x.strip_prefix("id=") {
                id = Some(v.to_owned());
            } else if let Some(v) = x.strip_prefix("pins=") {
                pins = Some(v.to_owned());
            }
        }
        Some(CheckRecord {
            result,
            date,
            id: id?,
            pins,
        })
    }
}

/// The check result an import's findings give: `errors`, `warnings`, or `ok`.
pub fn result_of(findings: &[Finding]) -> &'static str {
    if findings.iter().any(|f| f.severity == Severity::Error) {
        "errors"
    } else if findings.is_empty() {
        "ok"
    } else {
        "warnings"
    }
}

/// The two fields for a part, as a plan writes them.
pub fn fields(
    source: &str,
    result: &str,
    date: &str,
    library_id: &str,
    footprint: &str,
    pins: Option<(&[String], &[String])>,
) -> BTreeMap<String, String> {
    let record = CheckRecord {
        result: result.to_owned(),
        date: date.to_owned(),
        id: id_hash(library_id, footprint),
        pins: pins.map(|(p, q)| pins_hash(p, q)),
    };
    let mut out = BTreeMap::new();
    out.insert(SOURCE_FIELD.to_owned(), source.to_owned());
    out.insert(CHECK_FIELD.to_owned(), record.text());
    out
}

/// A part as the identity review sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IdentityPart {
    pub reference: String,
    pub library_id: String,
    pub footprint: String,
    pub fields: BTreeMap<String, String>,
    /// The symbol's pin numbers and the footprint's pads, when the libraries could be read.
    pub pins: Option<Vec<String>>,
    pub pads: Option<Vec<String>>,
}

/// One part's identity, as reported.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PartIdentity {
    pub reference: String,
    pub source: Option<String>,
    pub check: Option<CheckRecord>,
    /// `verified`, `changed`, or `unverified`.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
}

/// Every part's identity, and the findings.
pub fn review(parts: &[IdentityPart]) -> (Vec<PartIdentity>, Vec<Finding>) {
    let mut out = Vec::new();
    let mut findings = Vec::new();
    let mut unverified = Vec::new();
    for p in parts {
        let source = p.fields.get(SOURCE_FIELD).filter(|s| !s.trim().is_empty()).cloned();
        let check = p.fields.get(CHECK_FIELD).and_then(|t| CheckRecord::parse(t));
        let mut changed = Vec::new();
        if let Some(c) = &check {
            if c.id != id_hash(&p.library_id, &p.footprint) {
                changed.push(format!(
                    "its symbol or footprint is not the one checked on {} (now {} with {})",
                    c.date,
                    symbol_name(&p.library_id),
                    if p.footprint.is_empty() {
                        "no footprint"
                    } else {
                        &p.footprint
                    }
                ));
            } else if let (Some(then), Some(pins), Some(pads)) = (&c.pins, &p.pins, &p.pads) {
                if *then != pins_hash(pins, pads) {
                    changed.push(format!(
                        "its pins or its footprint's pads differ from those checked on {}",
                        c.date
                    ));
                }
            }
        }
        let state = match (&source, &check) {
            (Some(_), Some(_)) if changed.is_empty() => "verified",
            (_, Some(_)) if !changed.is_empty() => "changed",
            _ => "unverified",
        };
        match state {
            "changed" => findings.push(Finding {
                severity: Severity::Warning,
                code: "PART_CHANGED",
                message: format!(
                    "{}: {}; check it again with lib_check, and import it again (lib_import_plan, replace) or undo the change",
                    p.reference,
                    changed.join("; ")
                ),
                objects: vec![p.reference.clone()],
            }),
            "unverified" => unverified.push(p.reference.clone()),
            _ => {}
        }
        out.push(PartIdentity {
            reference: p.reference.clone(),
            source,
            check,
            state,
            changed,
        });
    }
    if !unverified.is_empty() {
        findings.push(Finding {
            severity: Severity::Warning,
            code: "PART_UNVERIFIED",
            message: format!(
                "{} part(s) have no record of where they came from or what was checked ({}); parts imported with lib_import_plan or recorded from a lookup get one",
                unverified.len(),
                unverified.join(", ")
            ),
            objects: unverified,
        });
    }
    (out, findings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_round_trip_and_changes_are_found() {
        let pins: Vec<String> = ["1", "2", "3"].iter().map(|s| s.to_string()).collect();
        let f = fields(
            "zip:LM1117.zip",
            "ok",
            "2026-12-01",
            "thingsvu:LM1117",
            "thingsvu:SOT-223",
            Some((&pins, &pins)),
        );
        let text = &f[CHECK_FIELD];
        let rec = CheckRecord::parse(text).unwrap();
        assert_eq!(rec.result, "ok");
        assert_eq!(rec.text(), *text);
        let mut part = IdentityPart {
            reference: "U1".into(),
            library_id: "proj:LM1117".into(),
            footprint: "thingsvu:SOT-223".into(),
            fields: f.clone(),
            pins: Some(pins.clone()),
            pads: Some(pins.clone()),
        };
        let other = IdentityPart {
            reference: "R1".into(),
            library_id: "Device:R".into(),
            footprint: "Resistor_SMD:R_0603_1608Metric".into(),
            ..Default::default()
        };
        let (ids, findings) = review(&[part.clone(), other.clone()]);
        assert_eq!(ids[0].state, "verified");
        assert_eq!(ids[0].source.as_deref(), Some("zip:LM1117.zip"));
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].code, "PART_UNVERIFIED");
        assert_eq!(findings[0].objects, vec!["R1".to_owned()]);
        // A new footprint makes it changed.
        part.footprint = "Package_TO_SOT_SMD:SOT-223-3_TabPin2".into();
        let (ids, findings) = review(std::slice::from_ref(&part));
        assert_eq!(ids[0].state, "changed");
        assert_eq!(findings[0].code, "PART_CHANGED");
        // So do other pads under the same footprint name.
        part.footprint = "thingsvu:SOT-223".into();
        part.pads = Some(vec!["1".into(), "2".into(), "3".into(), "4".into()]);
        assert_eq!(review(std::slice::from_ref(&part)).0[0].state, "changed");
    }
}
