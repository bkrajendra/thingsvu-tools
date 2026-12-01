// SPDX-License-Identifier: GPL-3.0-or-later
//! Repair plans (Phase 22.4, G4; Y4): which findings have a determined fix, and which existing
//! plan makes it. Only those fixes are made; everything else is listed with the tool to use. A
//! repair never touches locked items, and what it fixed is decided by a review afterwards, never
//! by the plan.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::findings::Item;

/// A repair the server can make with an existing plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Repair {
    /// `sch_footprint_plan`: the footprint the library symbol names, where it names exactly one.
    SchFootprint,
    /// `sch_declutter_plan`.
    SchDeclutter,
    /// `sch_annotate_plan`.
    SchAnnotate,
    /// `pcb_silk_tidy_plan`.
    PcbSilkTidy,
    /// `pcb_footprint_update_plan` with `mismatched: true`.
    PcbFootprintUpdate,
    /// `pcb_intent_plan` with no arguments (derive the kept intent again).
    PcbIntent,
    /// `pcb_track_edit_plan` `set_width` to the intent's width, per net and layer.
    PcbTrackWidth,
    /// `pcb_track_edit_plan` clean-ups (dangling vias, zero-length tracks, duplicates).
    PcbTrackCleanup,
}

impl Repair {
    pub fn tool(self) -> &'static str {
        match self {
            Repair::SchFootprint => "sch_footprint_plan",
            Repair::SchDeclutter => "sch_declutter_plan",
            Repair::SchAnnotate => "sch_annotate_plan",
            Repair::PcbSilkTidy => "pcb_silk_tidy_plan",
            Repair::PcbFootprintUpdate => "pcb_footprint_update_plan",
            Repair::PcbIntent => "pcb_intent_plan",
            Repair::PcbTrackWidth => "pcb_track_edit_plan",
            Repair::PcbTrackCleanup => "pcb_track_edit_plan",
        }
    }

    /// Whether it changes the board (else the schematic).
    pub fn on_board(self) -> bool {
        !matches!(self, Repair::SchFootprint | Repair::SchDeclutter | Repair::SchAnnotate)
    }
}

/// The repair a finding's code has, if its fix is determined.
pub fn repair_for(code: &str) -> Option<Repair> {
    Some(match code {
        "MISSING_FOOTPRINT" => Repair::SchFootprint,
        "TEXT_OVERLAP" => Repair::SchDeclutter,
        "DUPLICATE_REFERENCE" | "erc:duplicate_reference" | "erc:unannotated" => Repair::SchAnnotate,
        "INTENT_STALE" => Repair::PcbIntent,
        "INTENT_WIDTH" => Repair::PcbTrackWidth,
        "drc:lib_footprint_mismatch" => Repair::PcbFootprintUpdate,
        "drc:via_dangling" | "drc:track_dangling" | "drc:zero_length_track" => Repair::PcbTrackCleanup,
        c if c.starts_with("drc:silk_") || c.starts_with("drc:text_") => Repair::PcbSilkTidy,
        _ => return None,
    })
}

/// The repairs `items` call for, each with the findings it is for, and the findings left to the
/// user (blocking and warning ones only).
pub fn plan(items: &[Item], board: bool) -> (BTreeMap<Repair, Vec<Item>>, Vec<Item>) {
    let mut repairs: BTreeMap<Repair, Vec<Item>> = BTreeMap::new();
    let mut manual = Vec::new();
    for i in items {
        match repair_for(&i.code) {
            Some(r) if r.on_board() == board => repairs.entry(r).or_default().push(i.clone()),
            _ if matches!(
                i.weight,
                crate::findings::Weight::Blocks | crate::findings::Weight::Warns
            ) =>
            {
                manual.push(i.clone())
            }
            _ => {}
        }
    }
    (repairs, manual)
}

/// A finding's key for comparing reviews: its code and objects (DRC messages carry positions,
/// so they are compared by code and objects only).
fn key(i: &Item) -> (String, Vec<String>) {
    let mut o = i.objects.clone();
    o.sort();
    (i.code.clone(), o)
}

/// Per finding, after a repair: `fixed` (gone), `remaining`, or `new`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Outcome {
    pub code: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
    pub result: &'static str,
    pub message: String,
}

/// Compares the review before and after (only the findings that matter: blocking, asking, and
/// warning ones; counted by code and objects).
pub fn compare(before: &[Item], after: &[Item]) -> Vec<Outcome> {
    let matters = |i: &&Item| !matches!(i.weight, crate::findings::Weight::Informs);
    let count = |list: &[Item]| {
        let mut m: BTreeMap<(String, Vec<String>), (usize, String)> = BTreeMap::new();
        for i in list.iter().filter(matters) {
            let e = m.entry(key(i)).or_insert((0, i.message.clone()));
            e.0 += 1;
        }
        m
    };
    let (b, a) = (count(before), count(after));
    let keys: BTreeSet<&(String, Vec<String>)> = b.keys().chain(a.keys()).collect();
    let mut out = Vec::new();
    for k in keys {
        let nb = b.get(k).map(|x| x.0).unwrap_or(0);
        let na = a.get(k).map(|x| x.0).unwrap_or(0);
        let message = a.get(k).or(b.get(k)).map(|x| x.1.clone()).unwrap_or_default();
        let push = |out: &mut Vec<Outcome>, result: &'static str, n: usize| {
            for _ in 0..n {
                out.push(Outcome {
                    code: k.0.clone(),
                    objects: k.1.clone(),
                    result,
                    message: message.clone(),
                });
            }
        };
        push(&mut out, "fixed", nb.saturating_sub(na));
        push(&mut out, "remaining", nb.min(na));
        push(&mut out, "new", na.saturating_sub(nb));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::Stage;
    use crate::validation::Severity;

    fn item(code: &str, objects: &[&str]) -> Item {
        if let Some(kind) = code.strip_prefix("drc:") {
            return Item::drc(
                kind,
                "warning",
                code.into(),
                objects.iter().map(|s| s.to_string()).collect(),
            );
        }
        Item::new(
            code,
            Severity::Warning,
            code.into(),
            objects.iter().map(|s| s.to_string()).collect(),
            Stage::Routing,
        )
    }

    #[test]
    fn determined_fixes_only() {
        let items = vec![
            item("drc:silk_over_copper", &[]),
            item("drc:silk_overlap", &[]),
            item("INTENT_STALE", &["PWR"]),
            item("drc:clearance", &[]),
            item("DECOUPLING_FAR", &["C3"]),
            item("MISSING_FOOTPRINT", &["R1"]),
            item("RATING_UNKNOWN", &["C1"]),
        ];
        let (repairs, manual) = plan(&items, true);
        assert_eq!(
            repairs.keys().copied().collect::<Vec<_>>(),
            vec![Repair::PcbSilkTidy, Repair::PcbIntent]
        );
        assert_eq!(repairs[&Repair::PcbSilkTidy].len(), 2);
        let manual: Vec<&str> = manual.iter().map(|i| i.code.as_str()).collect();
        // A schematic fix is not a board repair; informs are not listed.
        assert_eq!(manual, vec!["drc:clearance", "DECOUPLING_FAR", "MISSING_FOOTPRINT"]);
        let (repairs, _) = plan(&items, false);
        assert_eq!(repairs.keys().copied().collect::<Vec<_>>(), vec![Repair::SchFootprint]);
    }

    #[test]
    fn outcomes_come_from_the_review_after() {
        let before = vec![
            item("drc:silk_over_copper", &[]),
            item("drc:silk_over_copper", &[]),
            item("INTENT_STALE", &["PWR"]),
        ];
        let after = vec![item("drc:silk_over_copper", &[]), item("drc:clearance", &[])];
        let o = compare(&before, &after);
        let got: Vec<(&str, &str)> = o.iter().map(|o| (o.code.as_str(), o.result)).collect();
        assert!(got.contains(&("drc:silk_over_copper", "fixed")));
        assert!(got.contains(&("drc:silk_over_copper", "remaining")));
        assert!(got.contains(&("INTENT_STALE", "fixed")));
        assert!(got.contains(&("drc:clearance", "new")));
        assert_eq!(o.len(), 4);
    }
}
