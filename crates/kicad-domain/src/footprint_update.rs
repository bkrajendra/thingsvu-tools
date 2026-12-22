// SPDX-License-Identifier: GPL-3.0-or-later
//! Footprints replaced from the library (Phase 15.3): a placed footprint takes its library copy
//! again (after the library changed, or after a hand edit), or another library footprint, keeping
//! its place, turn, side, lock, reference, value, fields, attributes, and the net of every pad
//! whose number the new footprint still has. Planning is pure: it compares the board's pads with
//! the library's and says what changes; the backend sends the footprint with the library's
//! definition, and [`verify`] compares the board read afterwards with the plan.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::board::{place_point, place_rect, Board, BoardFootprint, BoardPad};
use crate::board_edit::{measure, BoardEditPlan, BoardOp};
use crate::footprint::{FootprintInfo, FootprintPad};
use crate::geometry::{Nm, Point, Rect};
use crate::result::{ErrorCode, ToolError};

/// How far a pad may sit from its library place and still count as the same (KiCad rounds to its
/// internal grid; files keep 6 decimals).
const TOLERANCE_NM: i64 = 2_000;
const ANGLE_TOLERANCE_DEG: f64 = 0.01;

/// One footprint to update: `footprint` names another library footprint, else its own library
/// copy is taken again.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateRequest {
    pub reference: String,
    pub footprint: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateOptions {
    /// Update locked footprints too.
    pub allow_locked: bool,
    /// Go ahead when a pad on a net has no pad of the same number in the new footprint (its
    /// connection is lost).
    pub allow_removed_pads: bool,
}

/// What DRC said about the footprints and their library copies.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum LibraryCheck {
    /// DRC ran; these footprints (by reference) differ from their library copy.
    Ran(BTreeSet<String>),
    /// DRC could not run, so whether a footprint differs beyond its pads is unknown.
    #[default]
    NotRun,
}

/// A pad of the new footprint, in the footprint's own coordinates (unturned, front side).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LibraryPad {
    pub number: String,
    pub kind: String,
    pub at: Point,
    pub size: (Nm, Nm),
    /// The net it takes (the old pad's of the same number), empty for none.
    pub net: String,
}

/// How the pads change, by number.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PadChanges {
    /// Pads that stay as they are (same number, kind, place, size).
    pub unchanged: Vec<String>,
    /// Same number, but another size, kind, place, or count.
    pub changed: Vec<PadChange>,
    /// Numbers only the new footprint has; they get no net.
    pub added: Vec<String>,
    /// Numbers the new footprint does not have, with the net each was on.
    pub removed: Vec<RemovedPad>,
}

impl PadChanges {
    pub fn none(&self) -> bool {
        self.changed.is_empty() && self.added.is_empty() && self.removed.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PadChange {
    pub number: String,
    /// What differs, in words (`size 0.80 x 0.95 to 1.03 x 1.40 mm`, `moved 0.09 mm`).
    pub what: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RemovedPad {
    pub number: String,
    pub net: String,
}

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, message)
}

fn mm(n: Nm) -> String {
    format!("{:.2}", n.to_mm())
}

fn size_text(s: (Nm, Nm)) -> String {
    format!("{} x {}", mm(s.0), mm(s.1))
}

fn near(a: Point, b: Point) -> bool {
    (a.x.0 - b.x.0).abs() <= TOLERANCE_NM && (a.y.0 - b.y.0).abs() <= TOLERANCE_NM
}

fn pair_eq(a: (Nm, Nm), b: (Nm, Nm)) -> bool {
    (a.0 .0 - b.0 .0).abs() <= TOLERANCE_NM && (a.1 .0 - b.1 .0).abs() <= TOLERANCE_NM
}

fn distance(a: Point, b: Point) -> Nm {
    let (dx, dy) = ((a.x.0 - b.x.0) as f64, (a.y.0 - b.y.0) as f64);
    Nm(dx.hypot(dy).round() as i64)
}

fn mirror_x(p: Point) -> Point {
    Point::new(Nm(-p.x.0), p.y)
}

fn mirror_y(p: Point) -> Point {
    Point::new(p.x, Nm(-p.y.0))
}

/// A board pad's place in the footprint's own coordinates, the ways a back-side footprint may be
/// mirrored (left to right, as KiCad's file stores it, or top to bottom): one candidate for the
/// front side, two for the back.
fn local_candidates(f: &BoardFootprint, at: Point) -> Vec<Point> {
    let offset = at - f.position;
    let unturned = place_point(Point::default(), -f.rotation_deg, offset);
    if f.is_back() {
        vec![mirror_x(unturned), mirror_y(unturned)]
    } else {
        vec![unturned]
    }
}

/// A library pad placed on the board where `f` is (its back-side places mirrored left to right).
fn on_board(f: &BoardFootprint, local: Point) -> Point {
    let local = if f.is_back() { mirror_x(local) } else { local };
    place_point(f.position, f.rotation_deg, local)
}

fn courtyard_on_board(f: &BoardFootprint, local: Rect) -> Rect {
    let local = if f.is_back() {
        Rect {
            min: Point::new(Nm(-local.max.x.0), local.min.y),
            max: Point::new(Nm(-local.min.x.0), local.max.y),
        }
    } else {
        local
    };
    place_rect(f.position, f.rotation_deg, local)
}

/// Pairs each board pad of a number with a library pad of that number, nearest place first.
fn compare_pads(f: &BoardFootprint, library: &FootprintInfo) -> PadChanges {
    let mut by_number: BTreeMap<&str, (Vec<&BoardPad>, Vec<&FootprintPad>)> = BTreeMap::new();
    for p in &f.pads {
        by_number.entry(p.number.as_str()).or_default().0.push(p);
    }
    for p in &library.pads {
        by_number.entry(p.number.as_str()).or_default().1.push(p);
    }
    let mut changes = PadChanges::default();
    for (number, (old, new)) in by_number {
        // Unnumbered pads (plain mounting holes, thermal pads without a number) are not connections.
        let label = if number.is_empty() { "(unnumbered)" } else { number };
        match (old.is_empty(), new.is_empty()) {
            (true, false) => changes.added.push(label.to_owned()),
            (false, true) => {
                let net = old.iter().map(|p| p.net.as_str()).find(|n| !n.is_empty()).unwrap_or("");
                changes.removed.push(RemovedPad {
                    number: label.to_owned(),
                    net: net.to_owned(),
                });
            }
            (false, false) => {
                let mut what = Vec::new();
                if old.len() != new.len() {
                    what.push(format!("{} pads to {}", old.len(), new.len()));
                }
                for (o, n) in old.iter().zip(new.iter()) {
                    if o.kind != n.kind {
                        what.push(format!("{} to {}", o.kind, n.kind));
                    }
                    if let Some(s) = o.size {
                        if !pair_eq(s, n.size) && !pair_eq((s.1, s.0), n.size) {
                            what.push(format!("size {} to {} mm", size_text(s), size_text(n.size)));
                        }
                    }
                    let moved = local_candidates(f, o.at)
                        .into_iter()
                        .map(|l| distance(l, n.at))
                        .min()
                        .unwrap_or(Nm(0));
                    if moved.0 > TOLERANCE_NM {
                        what.push(format!("moved {:.3} mm", moved.to_mm()));
                    }
                }
                if what.is_empty() {
                    changes.unchanged.push(label.to_owned());
                } else {
                    what.dedup();
                    changes.changed.push(PadChange {
                        number: label.to_owned(),
                        what,
                    });
                }
            }
            (true, true) => {}
        }
    }
    changes
}

/// Plans replacing footprints from the library. `library` finds a footprint by `Library:Name`;
/// `check` is what DRC said about library copies (it names the footprints that `mismatched` takes,
/// and tells a footprint that already matches from one whose drawings differ).
pub fn plan_footprint_updates(
    board: &Board,
    requests: &[UpdateRequest],
    mismatched: bool,
    check: &LibraryCheck,
    library: &dyn Fn(&str) -> Option<FootprintInfo>,
    options: &UpdateOptions,
) -> Result<BoardEditPlan, ToolError> {
    let mut wanted: Vec<UpdateRequest> = Vec::new();
    let mut seen = BTreeSet::new();
    for r in requests {
        if !seen.insert(r.reference.clone()) {
            return Err(bad(format!(
                "{} is named twice; give one entry per footprint",
                r.reference
            )));
        }
        wanted.push(r.clone());
    }
    if mismatched {
        match check {
            LibraryCheck::Ran(differ) => {
                for reference in differ {
                    if seen.insert(reference.clone()) {
                        wanted.push(UpdateRequest {
                            reference: reference.clone(),
                            footprint: None,
                        });
                    }
                }
                if wanted.is_empty() {
                    return Err(bad(
                        "DRC finds no footprint that differs from its library copy (no lib_footprint_mismatch); nothing to update",
                    ));
                }
            }
            LibraryCheck::NotRun if wanted.is_empty() => {
                return Err(ToolError::new(
                    ErrorCode::FeatureUnavailable,
                    "mismatched: true needs DRC to find the footprints that differ from the library, and DRC could not run; name the footprints instead",
                ))
            }
            LibraryCheck::NotRun => {}
        }
    }
    if wanted.is_empty() {
        return Err(bad("nothing to update; name footprints, or pass mismatched: true"));
    }

    let mut expected = board.clone();
    let mut ops = Vec::new();
    let mut warnings = Vec::new();
    let mut changed_libs: Vec<String> = Vec::new();
    for req in &wanted {
        let Some(index) = board.footprints.iter().position(|f| f.reference == req.reference) else {
            return Err(ToolError::new(
                ErrorCode::SymbolNotFound,
                format!("no footprint {} on the board (use pcb_list_footprints)", req.reference),
            ));
        };
        let f = &board.footprints[index];
        if f.locked && !options.allow_locked {
            return Err(bad(format!(
                "{} is locked; pass allow_locked: true to update it",
                f.reference
            )));
        }
        let to_lib = match &req.footprint {
            Some(id) => id.trim().to_owned(),
            None if f.lib_id.is_empty() => {
                return Err(bad(format!(
                    "{} names no library footprint; give footprint: \"Library:Name\"",
                    f.reference
                )))
            }
            None => f.lib_id.clone(),
        };
        let valid = to_lib
            .split_once(':')
            .is_some_and(|(l, n)| !l.is_empty() && !n.is_empty() && !n.contains(['/', '\\']));
        if !valid {
            return Err(bad(format!(
                "{}: footprint is Library:Name (like Resistor_SMD:R_0603_1608Metric), not '{to_lib}'",
                f.reference
            )));
        }
        let Some(lib) = library(&to_lib) else {
            return Err(ToolError::new(
                ErrorCode::SymbolNotFound,
                format!(
                    "no footprint {to_lib} in the libraries for {} (use fp_search)",
                    f.reference
                ),
            ));
        };
        let pads = compare_pads(f, &lib);
        let same_lib = to_lib == f.lib_id;
        let differs = match check {
            LibraryCheck::Ran(d) => Some(d.contains(&f.reference)),
            LibraryCheck::NotRun => None,
        };
        if same_lib && pads.none() && differs == Some(false) {
            warnings.push(format!(
                "{} already matches its library copy {to_lib}; nothing to update",
                f.reference
            ));
            continue;
        }
        let lost: Vec<&RemovedPad> = pads.removed.iter().filter(|p| !p.net.is_empty()).collect();
        if !lost.is_empty() && !options.allow_removed_pads {
            return Err(ToolError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "{}: {to_lib} has no pad {}; the connection{} to {} would be lost. Choose a footprint with those pads, or pass allow_removed_pads: true",
                    f.reference,
                    lost.iter().map(|p| p.number.as_str()).collect::<Vec<_>>().join(", "),
                    if lost.len() == 1 { "" } else { "s" },
                    lost.iter().map(|p| p.net.as_str()).collect::<Vec<_>>().join(", ")
                ),
            ));
        }
        for p in &lost {
            warnings.push(format!(
                "{}: pad {} ({}) is not in {to_lib}; that connection will be unrouted",
                f.reference, p.number, p.net
            ));
        }
        if !pads.added.is_empty() {
            warnings.push(format!(
                "{}: {to_lib} adds pad{} {} with no net; pcb_update_from_schematic_plan assigns nets from the schematic",
                f.reference,
                if pads.added.len() == 1 { "" } else { "s" },
                pads.added.join(", ")
            ));
        }
        if !same_lib {
            changed_libs.push(format!("{} ({} to {to_lib})", f.reference, f.lib_id));
        }
        if same_lib && pads.none() && differs.is_none() {
            warnings.push(format!(
                "{}: its pads already match {to_lib}; the update replaces its drawings, courtyard, and 3D model (DRC did not run, so whether they differ is unknown)",
                f.reference
            ));
        }
        // The new footprint's pads, with the net of the old pad of the same number.
        let net_of: BTreeMap<&str, &str> = f
            .pads
            .iter()
            .filter(|p| !p.net.is_empty())
            .map(|p| (p.number.as_str(), p.net.as_str()))
            .collect();
        let new_pads: Vec<LibraryPad> = lib
            .pads
            .iter()
            .map(|p| LibraryPad {
                number: p.number.clone(),
                kind: p.kind.clone(),
                at: p.at,
                size: p.size,
                net: net_of
                    .get(p.number.as_str())
                    .map(|n| (*n).to_owned())
                    .unwrap_or_default(),
            })
            .collect();

        // The courtyard: a new overlap with a neighbour is worth knowing before applying.
        if let Some(local) = lib.courtyard {
            let new_court = courtyard_on_board(f, local);
            let hits: Vec<&str> = board
                .footprints
                .iter()
                .filter(|o| o.id != f.id && o.is_back() == f.is_back())
                .filter(|o| {
                    o.courtyard
                        .is_some_and(|c| c.overlaps(new_court) && !f.courtyard.is_some_and(|old| old.overlaps(c)))
                })
                .map(|o| o.reference.as_str())
                .collect();
            if !hits.is_empty() {
                warnings.push(format!(
                    "{}: the courtyard of {to_lib} overlaps {} where the old one did not; move them apart (pcb_move_plan) after the update",
                    f.reference,
                    hits.join(", ")
                ));
            }
            let e = &mut expected.footprints[index];
            e.courtyard = Some(new_court);
            e.courtyard_local = Some(local);
        }
        {
            let e = &mut expected.footprints[index];
            e.lib_id = to_lib.clone();
            e.pads = new_pads
                .iter()
                .map(|p| BoardPad {
                    number: p.number.clone(),
                    kind: p.kind.clone(),
                    at: on_board(f, p.at),
                    net: p.net.clone(),
                    size: Some(p.size),
                    angle_deg: f.rotation_deg,
                    layers: Vec::new(),
                    ..Default::default()
                })
                .collect();
        }
        ops.push(BoardOp::UpdateFootprint {
            reference: f.reference.clone(),
            id: f.id.clone(),
            from_lib: f.lib_id.clone(),
            to_lib,
            back: f.is_back(),
            library_differs: differs,
            pads: new_pads,
            changes: pads,
        });
    }
    if ops.is_empty() {
        return Err(bad(
            "every footprint named already matches its library copy; nothing to update",
        ));
    }
    if !changed_libs.is_empty() {
        warnings.push(format!(
            "the schematic still names the old footprint for {}; set it with sch_footprint_plan too, or the next pcb_update_from_schematic_plan puts the old one back",
            changed_libs.join(", ")
        ));
    }
    Ok(BoardEditPlan {
        kind: "footprint_update",
        operations: ops,
        before: measure(board),
        after: measure(&expected),
        warnings,
        expected,
    })
}

// ---------------------------------------------------------------- verification

/// Compares the board read after applying with the plan: each updated footprint is the planned
/// library footprint, at the same place, turn, side, and lock, with the library's pads in their
/// places and sizes and each on its planned net. `before` is the board the plan was made from.
pub fn verify(operations: &[BoardOp], before: &Board, after: &Board) -> Vec<String> {
    let mut problems = Vec::new();
    for op in operations {
        let BoardOp::UpdateFootprint {
            reference,
            id,
            to_lib,
            pads,
            ..
        } = op
        else {
            continue;
        };
        let Some(now) = after.footprints.iter().find(|f| &f.id == id) else {
            problems.push(format!("{reference} is no longer on the board (its id changed?)"));
            continue;
        };
        if &now.lib_id != to_lib {
            problems.push(format!("{reference} is {}, the plan made it {to_lib}", now.lib_id));
        }
        if let Some(was) = before.footprints.iter().find(|f| &f.id == id) {
            if !near(now.position, was.position) {
                problems.push(format!(
                    "{reference} moved from ({:.3}, {:.3}) to ({:.3}, {:.3}) mm",
                    was.position.x.to_mm(),
                    was.position.y.to_mm(),
                    now.position.x.to_mm(),
                    now.position.y.to_mm()
                ));
            }
            let turn = crate::board_edit::normalize_deg(now.rotation_deg - was.rotation_deg);
            if turn > ANGLE_TOLERANCE_DEG && 360.0 - turn > ANGLE_TOLERANCE_DEG {
                problems.push(format!(
                    "{reference} is turned {:.1}°, it was {:.1}°",
                    now.rotation_deg, was.rotation_deg
                ));
            }
            if now.is_back() != was.is_back() {
                problems.push(format!("{reference} changed sides"));
            }
            if now.locked != was.locked {
                problems.push(format!("{reference} lock changed"));
            }
            if now.reference != was.reference || now.value != was.value {
                problems.push(format!(
                    "{reference} is now {} {}, it was {} {}",
                    now.reference, now.value, was.reference, was.value
                ));
            }
        }
        if now.pads.len() != pads.len() {
            problems.push(format!(
                "{reference} has {} pads, {to_lib} has {}",
                now.pads.len(),
                pads.len()
            ));
        }
        // Each library pad has a board pad of its number in its place, of its size, on its net.
        let mut used = vec![false; now.pads.len()];
        for want in pads {
            let found = now.pads.iter().enumerate().position(|(i, p)| {
                !used[i] && p.number == want.number && local_candidates(now, p.at).into_iter().any(|l| near(l, want.at))
            });
            match found {
                Some(i) => {
                    used[i] = true;
                    let p = &now.pads[i];
                    if let Some(s) = p.size {
                        if !pair_eq(s, want.size) && !pair_eq((s.1, s.0), want.size) {
                            problems.push(format!(
                                "{reference} pad {} is {} mm, {to_lib} has {} mm",
                                want.number,
                                size_text(s),
                                size_text(want.size)
                            ));
                        }
                    }
                    if p.net != want.net {
                        problems.push(format!(
                            "{reference} pad {} is on {}, the plan kept it on {}",
                            want.number,
                            if p.net.is_empty() { "no net" } else { &p.net },
                            if want.net.is_empty() { "no net" } else { &want.net }
                        ));
                    }
                }
                None => problems.push(format!(
                    "{reference} has no pad {} where {to_lib} puts it ({:.3}, {:.3}) mm from its anchor",
                    want.number,
                    want.at.x.to_mm(),
                    want.at.y.to_mm()
                )),
            }
        }
    }
    problems
}

/// The footprints (by reference) that DRC's `lib_footprint_mismatch` violations name, matched by
/// the footprint ids KiCad gives (`uuids`).
pub fn mismatched_references(board: &Board, uuids: &[String]) -> BTreeSet<String> {
    board
        .footprints
        .iter()
        .filter(|f| uuids.iter().any(|u| u == &f.id))
        .map(|f| f.reference.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::BoardFootprint;

    fn n(mm: f64) -> Nm {
        Nm((mm * 1e6).round() as i64)
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(n(x), n(y))
    }

    fn lib_pad(number: &str, x: f64, w: f64, h: f64) -> FootprintPad {
        FootprintPad {
            number: number.into(),
            kind: "smd".into(),
            at: p(x, 0.0),
            size: (n(w), n(h)),
        }
    }

    fn library(id: &str, pads: Vec<FootprintPad>, court: f64) -> FootprintInfo {
        FootprintInfo {
            id: id.into(),
            description: String::new(),
            tags: String::new(),
            pads,
            courtyard: Rect::from_points([p(-court, -0.8), p(court, 0.8)]),
        }
    }

    fn r0603() -> FootprintInfo {
        library(
            "Resistor_SMD:R_0603_1608Metric",
            vec![lib_pad("1", -0.825, 0.8, 0.95), lib_pad("2", 0.825, 0.8, 0.95)],
            1.48,
        )
    }

    fn r0805() -> FootprintInfo {
        library(
            "Resistor_SMD:R_0805_2012Metric",
            vec![lib_pad("1", -0.9125, 1.025, 1.4), lib_pad("2", 0.9125, 1.025, 1.4)],
            1.68,
        )
    }

    fn sot23() -> FootprintInfo {
        FootprintInfo {
            id: "Package_TO_SOT_SMD:SOT-23".into(),
            description: String::new(),
            tags: String::new(),
            pads: vec![
                FootprintPad {
                    number: "1".into(),
                    kind: "smd".into(),
                    at: p(-0.9375, -0.95),
                    size: (n(1.475), n(0.6)),
                },
                FootprintPad {
                    number: "2".into(),
                    kind: "smd".into(),
                    at: p(-0.9375, 0.95),
                    size: (n(1.475), n(0.6)),
                },
                FootprintPad {
                    number: "3".into(),
                    kind: "smd".into(),
                    at: p(0.9375, 0.0),
                    size: (n(1.475), n(0.6)),
                },
            ],
            courtyard: Rect::from_points([p(-1.92, -1.75), p(1.92, 1.75)]),
        }
    }

    /// A resistor placed at (x, y), turned, on a side, with its pads where `lib` puts them.
    fn placed(
        reference: &str,
        lib: &FootprintInfo,
        at: Point,
        deg: f64,
        back: bool,
        nets: [&str; 2],
    ) -> BoardFootprint {
        let mut f = BoardFootprint {
            id: format!("id-{reference}"),
            reference: reference.into(),
            value: "10k".into(),
            lib_id: lib.id.clone(),
            layer: if back { "B.Cu".into() } else { "F.Cu".into() },
            position: at,
            rotation_deg: deg,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads: Vec::new(),
            courtyard: None,
            courtyard_local: None,
        };
        f.pads = lib
            .pads
            .iter()
            .enumerate()
            .map(|(i, lp)| BoardPad {
                number: lp.number.clone(),
                kind: lp.kind.clone(),
                at: on_board(&f, lp.at),
                net: nets.get(i).map(|n| (*n).to_owned()).unwrap_or_default(),
                size: Some(lp.size),
                angle_deg: deg,
                layers: vec![],
                ..Default::default()
            })
            .collect();
        f.courtyard = lib.courtyard.map(|c| courtyard_on_board(&f, c));
        f
    }

    fn board(fs: Vec<BoardFootprint>) -> Board {
        Board {
            footprints: fs,
            ..Board::default()
        }
    }

    fn libs(id: &str) -> Option<FootprintInfo> {
        match id {
            "Resistor_SMD:R_0603_1608Metric" => Some(r0603()),
            "Resistor_SMD:R_0805_2012Metric" => Some(r0805()),
            "Package_TO_SOT_SMD:SOT-23" => Some(sot23()),
            _ => None,
        }
    }

    fn req(reference: &str, footprint: Option<&str>) -> UpdateRequest {
        UpdateRequest {
            reference: reference.into(),
            footprint: footprint.map(str::to_owned),
        }
    }

    fn ran(refs: &[&str]) -> LibraryCheck {
        LibraryCheck::Ran(refs.iter().map(|r| (*r).to_owned()).collect())
    }

    #[test]
    fn a_footprint_that_matches_is_left_alone() {
        let b = board(vec![placed("R1", &r0603(), p(10.0, 10.0), 90.0, false, ["A", "B"])]);
        let e = plan_footprint_updates(
            &b,
            &[req("R1", None)],
            false,
            &ran(&[]),
            &libs,
            &UpdateOptions::default(),
        )
        .unwrap_err();
        assert!(e.message.contains("already matches"), "{}", e.message);
    }

    #[test]
    fn a_footprint_drc_flags_is_updated_even_when_its_pads_match() {
        let b = board(vec![placed("R1", &r0603(), p(10.0, 10.0), 0.0, false, ["A", "B"])]);
        let plan = plan_footprint_updates(&b, &[], true, &ran(&["R1"]), &libs, &UpdateOptions::default()).unwrap();
        assert_eq!(plan.kind, "footprint_update");
        let BoardOp::UpdateFootprint {
            changes,
            library_differs,
            pads,
            ..
        } = &plan.operations[0]
        else {
            panic!("not an update")
        };
        assert!(changes.none());
        assert_eq!(*library_differs, Some(true));
        assert_eq!(pads[0].net, "A");
        assert_eq!(pads[1].net, "B");
    }

    #[test]
    fn a_hand_edited_pad_shows_as_changed_on_a_turned_back_side_part() {
        let mut f = placed("R1", &r0603(), p(10.0, 10.0), 90.0, true, ["A", "B"]);
        f.pads[0].size = Some((n(1.2), n(0.95)));
        let b = board(vec![f]);
        let plan = plan_footprint_updates(
            &b,
            &[req("R1", None)],
            false,
            &ran(&["R1"]),
            &libs,
            &UpdateOptions::default(),
        )
        .unwrap();
        let BoardOp::UpdateFootprint { changes, back, .. } = &plan.operations[0] else {
            panic!()
        };
        assert!(*back);
        assert_eq!(changes.unchanged, vec!["2"]);
        assert_eq!(changes.changed.len(), 1);
        assert_eq!(changes.changed[0].number, "1");
        assert!(
            changes.changed[0].what[0].starts_with("size 1.20 x 0.95"),
            "{:?}",
            changes.changed
        );
        // No move is reported for a mirrored, turned part: its places are read back correctly.
        assert!(!changes.changed[0].what.iter().any(|w| w.starts_with("moved")));
    }

    #[test]
    fn another_footprint_keeps_the_nets_and_warns_about_the_schematic() {
        let b = board(vec![placed("R1", &r0603(), p(10.0, 10.0), 0.0, false, ["A", "B"])]);
        let plan = plan_footprint_updates(
            &b,
            &[req("R1", Some("Resistor_SMD:R_0805_2012Metric"))],
            false,
            &LibraryCheck::NotRun,
            &libs,
            &UpdateOptions::default(),
        )
        .unwrap();
        let BoardOp::UpdateFootprint { changes, to_lib, .. } = &plan.operations[0] else {
            panic!()
        };
        assert_eq!(to_lib, "Resistor_SMD:R_0805_2012Metric");
        assert_eq!(changes.changed.len(), 2);
        assert!(
            plan.warnings.iter().any(|w| w.contains("sch_footprint_plan")),
            "{:?}",
            plan.warnings
        );
        let e = &plan.expected.footprints[0];
        assert_eq!(e.lib_id, "Resistor_SMD:R_0805_2012Metric");
        assert_eq!(e.pads[0].at, p(10.0 - 0.9125, 10.0));
        assert_eq!(e.pads[1].net, "B");
    }

    #[test]
    fn a_pad_that_would_lose_its_net_is_refused_unless_allowed() {
        let three = placed("Q1", &sot23(), p(5.0, 5.0), 0.0, false, ["A", "B"]);
        let mut three = three;
        three.pads[2].net = "C".into();
        let b = board(vec![three]);
        let to = Some("Resistor_SMD:R_0603_1608Metric");
        let e = plan_footprint_updates(
            &b,
            &[req("Q1", to)],
            false,
            &LibraryCheck::NotRun,
            &libs,
            &UpdateOptions::default(),
        )
        .unwrap_err();
        assert!(
            e.message.contains("no pad 3") && e.message.contains('C'),
            "{}",
            e.message
        );
        let plan = plan_footprint_updates(
            &b,
            &[req("Q1", to)],
            false,
            &LibraryCheck::NotRun,
            &libs,
            &UpdateOptions {
                allow_removed_pads: true,
                ..UpdateOptions::default()
            },
        )
        .unwrap();
        assert!(
            plan.warnings.iter().any(|w| w.contains("pad 3 (C)")),
            "{:?}",
            plan.warnings
        );
    }

    #[test]
    fn added_pads_get_no_net_and_a_warning() {
        let b = board(vec![placed("R1", &r0603(), p(10.0, 10.0), 0.0, false, ["A", "B"])]);
        let plan = plan_footprint_updates(
            &b,
            &[req("R1", Some("Package_TO_SOT_SMD:SOT-23"))],
            false,
            &LibraryCheck::NotRun,
            &libs,
            &UpdateOptions::default(),
        )
        .unwrap();
        let BoardOp::UpdateFootprint { changes, pads, .. } = &plan.operations[0] else {
            panic!()
        };
        assert_eq!(changes.added, vec!["3"]);
        assert_eq!(pads[2].net, "");
        assert!(plan.warnings.iter().any(|w| w.contains("adds pad 3")));
    }

    #[test]
    fn refusals() {
        let mut f = placed("R1", &r0603(), p(10.0, 10.0), 0.0, false, ["A", "B"]);
        f.locked = true;
        let b = board(vec![f]);
        let o = UpdateOptions::default();
        let none = LibraryCheck::NotRun;
        assert!(plan_footprint_updates(&b, &[req("R1", None)], false, &none, &libs, &o)
            .unwrap_err()
            .message
            .contains("locked"));
        assert!(plan_footprint_updates(&b, &[req("R9", None)], false, &none, &libs, &o)
            .unwrap_err()
            .message
            .contains("no footprint R9"));
        let unlocked = board(vec![placed("R1", &r0603(), p(10.0, 10.0), 0.0, false, ["A", "B"])]);
        assert!(
            plan_footprint_updates(&unlocked, &[req("R1", Some("R_0603"))], false, &none, &libs, &o)
                .unwrap_err()
                .message
                .contains("Library:Name")
        );
        assert!(
            plan_footprint_updates(&unlocked, &[req("R1", Some("Lib:Missing"))], false, &none, &libs, &o)
                .unwrap_err()
                .message
                .contains("fp_search")
        );
        assert!(
            plan_footprint_updates(&unlocked, &[req("R1", None), req("R1", None)], false, &none, &libs, &o)
                .unwrap_err()
                .message
                .contains("twice")
        );
        assert!(plan_footprint_updates(&unlocked, &[], true, &none, &libs, &o)
            .unwrap_err()
            .message
            .contains("DRC could not run"));
        assert!(plan_footprint_updates(&unlocked, &[], true, &ran(&[]), &libs, &o)
            .unwrap_err()
            .message
            .contains("no lib_footprint_mismatch"));
        assert!(plan_footprint_updates(&unlocked, &[], false, &none, &libs, &o).is_err());
    }

    #[test]
    fn a_new_courtyard_overlap_is_warned_about() {
        let r1 = placed("R1", &r0603(), p(10.0, 10.0), 0.0, false, ["A", "B"]);
        let r2 = placed("R2", &r0603(), p(13.1, 10.0), 0.0, false, ["A", "B"]);
        let b = board(vec![r1, r2]);
        let plan = plan_footprint_updates(
            &b,
            &[req("R1", Some("Resistor_SMD:R_0805_2012Metric"))],
            false,
            &LibraryCheck::NotRun,
            &libs,
            &UpdateOptions::default(),
        )
        .unwrap();
        assert!(
            plan.warnings.iter().any(|w| w.contains("overlaps R2")),
            "{:?}",
            plan.warnings
        );
    }

    #[test]
    fn verify_reads_the_board_back() {
        let before = board(vec![placed("R1", &r0603(), p(10.0, 10.0), 90.0, true, ["A", "B"])]);
        let plan = plan_footprint_updates(
            &before,
            &[req("R1", Some("Resistor_SMD:R_0805_2012Metric"))],
            false,
            &LibraryCheck::NotRun,
            &libs,
            &UpdateOptions::default(),
        )
        .unwrap();
        // As KiCad leaves it: the 0805 in the same place.
        let good = board(vec![placed("R1", &r0805(), p(10.0, 10.0), 90.0, true, ["A", "B"])]);
        assert!(
            verify(&plan.operations, &before, &good).is_empty(),
            "{:?}",
            verify(&plan.operations, &before, &good)
        );
        // The back side mirrored the other way is accepted too.
        let mut flipped = good.clone();
        for pad in &mut flipped.footprints[0].pads {
            let l = place_point(Point::default(), -90.0, pad.at - p(10.0, 10.0));
            pad.at = place_point(p(10.0, 10.0), 90.0, mirror_y(mirror_x(l)));
        }
        assert!(verify(&plan.operations, &before, &flipped).is_empty());
        // Wrong: still the 0603, a net lost, and moved.
        let mut bad_board = before.clone();
        bad_board.footprints[0].pads[1].net = String::new();
        bad_board.footprints[0].position = p(11.0, 10.0);
        let problems = verify(&plan.operations, &before, &bad_board);
        assert!(
            problems.iter().any(|p| p.contains("is Resistor_SMD:R_0603")),
            "{problems:?}"
        );
        assert!(problems.iter().any(|p| p.contains("moved")), "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("no pad 1") || p.contains("mm, Resistor_SMD:R_0805")),
            "{problems:?}"
        );
    }

    #[test]
    fn drc_ids_name_the_footprints() {
        let b = board(vec![
            placed("R1", &r0603(), p(10.0, 10.0), 0.0, false, ["A", "B"]),
            placed("R2", &r0603(), p(20.0, 10.0), 0.0, false, ["A", "B"]),
        ]);
        let refs = mismatched_references(&b, &["id-R2".to_owned(), "other".to_owned()]);
        assert_eq!(refs.into_iter().collect::<Vec<_>>(), vec!["R2"]);
    }
}
