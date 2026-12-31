// SPDX-License-Identifier: GPL-3.0-or-later
//! Which findings of an ERC or DRC are new since an earlier run.
//!
//! A finding has no id of its own, so it is the same one when its type, severity, and sheet are the
//! same and its items are: at the same places, or, for what has moved since, by the items' ids, or,
//! for what was drawn again under a new id, by names that say which item is meant.

use std::collections::BTreeMap;

use crate::erc::ErcReport;
use crate::pcb::DrcReport;

/// Something a finding points at.
#[derive(Debug, Clone, PartialEq)]
pub struct Item<'a> {
    pub description: &'a str,
    pub at: Option<(f64, f64)>,
    pub id: &'a str,
}

/// A finding of either report.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding<'a> {
    pub kind: &'a str,
    pub severity: &'a str,
    pub description: &'a str,
    /// The sheet of an ERC finding.
    pub sheet: &'a str,
    pub items: Vec<Item<'a>>,
}

/// The findings of an ERC, without those the project excludes.
pub fn erc_findings(report: &ErcReport) -> Vec<Finding<'_>> {
    report
        .violations()
        .filter(|(_, v)| v.severity != "exclusion")
        .map(|(sheet, v)| Finding {
            kind: &v.kind,
            severity: &v.severity,
            description: &v.description,
            sheet: &sheet.path,
            items: v
                .items
                .iter()
                .map(|i| Item {
                    description: &i.description,
                    at: i.pos.map(|p| (p.x, p.y)),
                    id: i.uuid.as_deref().unwrap_or_default(),
                })
                .collect(),
        })
        .collect()
}

/// The violations of a DRC, without those the project excludes. Missing connections are not among
/// them: KiCad names other ends for the same open net after each change, so only their number says
/// something.
pub fn drc_findings(report: &DrcReport) -> Vec<Finding<'_>> {
    report
        .violations
        .iter()
        .filter(|v| v.severity != "exclusion")
        .map(|v| Finding {
            kind: &v.kind,
            severity: &v.severity,
            description: &v.description,
            sheet: "",
            items: v
                .items
                .iter()
                .map(|i| Item {
                    description: &i.description,
                    at: i.pos.as_ref().map(|p| (p.x, p.y)),
                    id: &i.uuid,
                })
                .collect(),
        })
        .collect()
}

fn key(f: &Finding, items: Option<Vec<String>>) -> Option<String> {
    let mut items = items?;
    items.sort();
    Some(format!("{}|{}|{}|{}", f.kind, f.severity, f.sheet, items.join(";")))
}

fn by_place(f: &Finding) -> Option<String> {
    let items = f.items.iter().map(|i| match i.at {
        Some((x, y)) => format!("{}@{x:.2},{y:.2}", i.description),
        None => i.description.to_owned(),
    });
    key(f, Some(items.collect()))
}

fn by_id(f: &Finding) -> Option<String> {
    let ids = f.items.iter().map(|i| (!i.id.is_empty()).then(|| i.id.to_owned()));
    key(f, ids.collect::<Option<Vec<_>>>().filter(|i| !i.is_empty()))
}

/// A label is known by its text, a pin by its part; a wire of some length could be any.
fn by_name(f: &Finding) -> Option<String> {
    let named = |i: &Item| i.description.contains('\'') || i.description.starts_with("Symbol ");
    let names = f.items.iter().map(|i| named(i).then(|| i.description.to_owned()));
    key(f, names.collect::<Option<Vec<_>>>().filter(|i| !i.is_empty()))
}

/// The findings of `after` that `before` did not have.
pub fn new_findings<'a>(before: &[Finding], after: &[Finding<'a>]) -> Vec<Finding<'a>> {
    let mut old: Vec<&Finding> = before.iter().collect();
    let mut left: Vec<&Finding<'a>> = after.iter().collect();
    // Each finding is matched once, the surest way first.
    for same in [by_place, by_id, by_name] {
        let mut known: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, f) in old.iter().enumerate() {
            if let Some(k) = same(f) {
                known.entry(k).or_default().push(i);
            }
        }
        let mut matched = std::collections::BTreeSet::new();
        left.retain(|f| match same(f).and_then(|k| known.get_mut(&k)?.pop()) {
            Some(i) => {
                matched.insert(i);
                false
            }
            None => true,
        });
        let mut i = 0;
        old.retain(|_| {
            i += 1;
            !matched.contains(&(i - 1))
        });
    }
    left.into_iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding<'a>(kind: &'a str, items: &[(&'a str, f64, &'a str)]) -> Finding<'a> {
        Finding {
            kind,
            severity: "error",
            description: "",
            sheet: "/",
            items: items
                .iter()
                .map(|(description, x, id)| Item {
                    description,
                    at: Some((*x, 0.0)),
                    id,
                })
                .collect(),
        }
    }

    #[test]
    fn what_moved_or_was_drawn_again_is_not_new() {
        let before = [
            finding("pin_not_connected", &[("Symbol R1 Pin 1", 10.0, "p1")]),
            finding("label_dangling", &[("Label 'VIN'", 20.0, "l1")]),
            finding("wire_dangling", &[("Horizontal Wire, length 2.54 mm", 30.0, "w1")]),
        ];
        let moved = [
            finding("pin_not_connected", &[("Symbol R1 Pin 1", 15.0, "p1")]),
            finding("label_dangling", &[("Label 'VIN'", 25.0, "l9")]),
            // Another wire of the same length elsewhere is not known to be the old one.
            finding("wire_dangling", &[("Horizontal Wire, length 2.54 mm", 35.0, "w9")]),
        ];
        let new = new_findings(&before, &moved);
        assert_eq!(new.iter().map(|f| f.kind).collect::<Vec<_>>(), ["wire_dangling"]);
        assert!(new_findings(&before, &before).is_empty());
    }

    #[test]
    fn each_old_finding_explains_one() {
        let one = finding("label_dangling", &[("Label 'A'", 1.0, "a")]);
        let other = finding("label_dangling", &[("Label 'A'", 9.0, "b")]);
        assert_eq!(
            new_findings(std::slice::from_ref(&one), &[other.clone(), one.clone()]),
            [other]
        );
        // The same items with another severity are news.
        let worse = Finding {
            severity: "warning",
            ..one.clone()
        };
        assert_eq!(new_findings(&[worse], std::slice::from_ref(&one)), [one]);
    }

    #[test]
    fn reports_become_findings_without_exclusions() {
        let mut report = ErcReport::parse(include_str!("../tests/data/erc-two-resistor.json")).unwrap();
        assert_eq!(erc_findings(&report).len(), 2);
        report.sheets[0].violations[0].severity = "exclusion".into();
        assert_eq!(erc_findings(&report)[0].items[0].description, "Label 'OUTPUT'");
    }
}
