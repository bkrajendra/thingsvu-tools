// SPDX-License-Identifier: GPL-3.0-or-later
//! References across a hierarchy (Phase 17.6). A sheet file used by several instances gives each
//! instance its own references, but KiCad leaves a new instance, and a part placed in a shared
//! file, with the references of the instance it came from (17.0). This finds every reference that
//! is repeated across instances or not annotated (`R?`) and gives it a new one: by default the
//! sheet number times 100 (`R201` on page 2, decided as X4), or the first free number.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::hierarchy::{SheetInstance, SheetTree};
use crate::schematic::SchematicDesign;
use crate::validation::{Finding, Severity};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    /// The sheet's page number times 100, then the part's own number where it is free (`R14` on
    /// page 3 becomes `R314`), else the first free number after it.
    #[default]
    SheetTimes100,
    /// The first number not in use.
    FirstFree,
}

/// One instance's reference for one symbol, changed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReferenceChange {
    /// The instance (path by names) and its uuid path.
    pub sheet: String,
    pub ids: Vec<String>,
    pub symbol_id: String,
    pub from: String,
    pub to: String,
}

/// `R14` → (`R`, Some(14)); `R?` → (`R`, None); `#PWR03` → (`#PWR`, Some(3)).
pub fn split_reference(reference: &str) -> (String, Option<u64>) {
    let prefix: String = reference
        .chars()
        .take_while(|c| !c.is_ascii_digit() && *c != '?')
        .collect();
    let rest = &reference[prefix.len()..];
    (prefix, rest.parse().ok())
}

/// The references to change so that every part in the project has its own, by `scheme`. The
/// first instance (in page order) that uses a reference keeps it; the units of one part share
/// theirs and are renamed together.
pub fn plan_annotation(
    tree: &SheetTree,
    designs: &BTreeMap<String, SchematicDesign>,
    scheme: Scheme,
) -> (Vec<ReferenceChange>, Vec<Finding>) {
    plan_annotation_with(tree, designs, scheme, false)
}

/// As [`plan_annotation`]; with `renumber_all` every reference is numbered again by `scheme`
/// (KiCad's "reset existing annotations"), not only repeated and unannotated ones.
pub fn plan_annotation_with(
    tree: &SheetTree,
    designs: &BTreeMap<String, SchematicDesign>,
    scheme: Scheme,
    renumber_all: bool,
) -> (Vec<ReferenceChange>, Vec<Finding>) {
    let instances: Vec<&SheetInstance> = tree.instances();
    // Who uses each reference: (instance path, the part's symbols).
    let mut owners: BTreeMap<String, Vec<(usize, Vec<&crate::schematic::DesignSymbol>)>> = BTreeMap::new();
    for (k, inst) in instances.iter().enumerate() {
        let Some(d) = designs.get(&inst.path) else { continue };
        let mut parts: BTreeMap<&str, Vec<&crate::schematic::DesignSymbol>> = BTreeMap::new();
        for s in &d.symbols {
            parts.entry(s.reference.as_str()).or_default().push(s);
        }
        for (r, symbols) in parts {
            owners.entry(r.to_owned()).or_default().push((k, symbols));
        }
    }
    let mut used: BTreeSet<(String, u64)> = BTreeSet::new();
    for r in owners.keys().filter(|_| !renumber_all) {
        if let (p, Some(n)) = split_reference(r) {
            used.insert((p, n));
        }
    }
    let mut changes = Vec::new();
    let mut findings = Vec::new();
    for (reference, users) in &owners {
        let (prefix, number) = split_reference(reference);
        // Units of one part in one instance share a reference; a reference in two instances, or
        // twice with the same unit in one, is repeated.
        let mut keep_first = number.is_some() && !renumber_all;
        for (k, symbols) in users {
            let units: BTreeSet<u32> = symbols.iter().map(|s| s.unit).collect();
            let same_unit_twice = units.len() < symbols.len();
            if keep_first && !same_unit_twice {
                keep_first = false;
                continue;
            }
            if same_unit_twice {
                findings.push(Finding {
                    severity: Severity::Warning,
                    code: "ANNOTATE_SAME_UNIT_TWICE",
                    message: format!(
                        "{reference} on {} is used by two symbols with the same unit; they are given one new reference together",
                        instances[*k].path
                    ),
                    objects: vec![reference.clone()],
                });
            }
            let inst = instances[*k];
            let page: u64 = inst.page.trim().parse().unwrap_or(*k as u64 + 1);
            let start = match scheme {
                Scheme::SheetTimes100 => page * 100,
                Scheme::FirstFree => 0,
            };
            let preferred = match (scheme, number) {
                (Scheme::SheetTimes100, Some(n)) => Some(start + n % 100).filter(|n| *n > start),
                _ => None,
            };
            let free = |n: &u64| !used.contains(&(prefix.clone(), *n));
            let n = preferred
                .filter(free)
                .or_else(|| (start + 1..).find(|n| free(n)))
                .expect("unbounded");
            used.insert((prefix.clone(), n));
            let to = format!("{prefix}{n:02}");
            let to = if prefix.starts_with('#') {
                to
            } else {
                format!("{prefix}{n}")
            };
            if to == *reference {
                continue;
            }
            for s in symbols {
                changes.push(ReferenceChange {
                    sheet: inst.path.clone(),
                    ids: inst.ids.clone(),
                    symbol_id: s.id.clone(),
                    from: reference.clone(),
                    to: to.clone(),
                });
            }
        }
    }
    (changes, findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Point;
    use crate::schematic::DesignSymbol;

    fn sym(id: &str, reference: &str, unit: u32) -> DesignSymbol {
        DesignSymbol {
            id: id.into(),
            reference: reference.into(),
            unit,
            position: Point::default(),
            ..Default::default()
        }
    }

    fn inst(path: &str, ids: &[&str], page: &str) -> SheetInstance {
        SheetInstance {
            path: path.into(),
            ids: ids.iter().map(|s| s.to_string()).collect(),
            name: path.trim_matches('/').into(),
            file: if ids.len() > 1 {
                "ch.kicad_sch".into()
            } else {
                "root.kicad_sch".into()
            },
            page: page.into(),
            children: vec![],
        }
    }

    fn mixer() -> (SheetTree, BTreeMap<String, SchematicDesign>) {
        let mut root = inst("/", &["r"], "1");
        root.children = vec![inst("/A/", &["r", "a"], "2"), inst("/B/", &["r", "b"], "3")];
        let channel = |r1: &str, u: &str| SchematicDesign {
            symbols: vec![sym("s1", r1, 1), sym("s2", u, 1), sym("s3", u, 2)],
            ..Default::default()
        };
        let designs = BTreeMap::from([
            (
                "/".to_owned(),
                SchematicDesign {
                    symbols: vec![sym("x", "R1", 1)],
                    ..Default::default()
                },
            ),
            ("/A/".to_owned(), channel("R14", "U2")),
            ("/B/".to_owned(), channel("R14", "U2")),
        ]);
        (SheetTree { root }, designs)
    }

    #[test]
    fn a_copied_sheet_gets_its_page_times_100() {
        let (tree, designs) = mixer();
        let (changes, findings) = plan_annotation(&tree, &designs, Scheme::SheetTimes100);
        assert!(findings.is_empty(), "{findings:?}");
        let got: Vec<(&str, &str, &str)> = changes
            .iter()
            .map(|c| (c.sheet.as_str(), c.from.as_str(), c.to.as_str()))
            .collect();
        // /A/ keeps its references; /B/ (page 3) gets 3xx, both units of U2 together.
        assert_eq!(
            got,
            [("/B/", "R14", "R314"), ("/B/", "U2", "U302"), ("/B/", "U2", "U302")]
        );
    }

    #[test]
    fn first_free_and_unannotated() {
        let (tree, mut designs) = mixer();
        designs.get_mut("/").unwrap().symbols.push(sym("y", "C?", 1));
        let (changes, _) = plan_annotation(&tree, &designs, Scheme::FirstFree);
        let got: Vec<(&str, &str)> = changes.iter().map(|c| (c.from.as_str(), c.to.as_str())).collect();
        assert!(got.contains(&("C?", "C1")), "{got:?}");
        assert!(got.contains(&("R14", "R2")), "{got:?}");
        assert!(got.contains(&("U2", "U1")), "{got:?}");
        let (none, _) = plan_annotation(
            &tree,
            &BTreeMap::from([("/".to_owned(), designs["/"].clone())]),
            Scheme::FirstFree,
        );
        assert_eq!(none.len(), 1, "only C? changes when nothing is repeated");
    }
}
