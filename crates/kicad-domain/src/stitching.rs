// SPDX-License-Identifier: GPL-3.0-or-later
//! Stitching vias (Phase 15.5): a grid, or a row along the board edge, of vias on one net (usually
//! ground) that tie its pours on the two outer layers together. Each place is checked as a routed
//! via is (other nets' copper and holes at the clearance, the board edge), kept off the net's own
//! pads and vias, out of courtyards unless asked, and only where the net's pour is filled on two
//! layers, so no via is left dangling. Planning is pure; the vias are `AddVia` operations and the
//! zones are refilled after applying.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::board::Board;
use crate::board_edit::{measure, BoardEditPlan, BoardOp};
use crate::geometry::{Nm, Point, Rect};
use crate::result::{ErrorCode, ToolError};
use crate::routing::{BoardRules, ViaChecker};
use crate::zones::ZoneFill;

/// The most vias one plan places.
pub const MAX_VIAS: usize = 2000;

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, message)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pattern {
    /// Rows and columns `pitch` apart over the area.
    Grid { pitch: Nm },
    /// One row along each edge of the board, `inset` in from it, `pitch` apart.
    Edge { pitch: Nm, inset: Nm },
}

#[derive(Debug, Clone, PartialEq)]
pub struct StitchRequest {
    pub net: String,
    pub pattern: Pattern,
    /// Only inside this rectangle (default: the whole board).
    pub area: Option<Rect>,
    /// Via diameter and drill (default: the net class's).
    pub via: Option<(Nm, Nm)>,
    /// Vias may go under parts (inside courtyards).
    pub under_parts: bool,
    pub locked: bool,
}

/// What the stitching found, for the plan.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StitchSummary {
    pub net: String,
    pub candidates: usize,
    pub placed: usize,
    /// Places left out, by reason.
    pub skipped: BTreeMap<String, usize>,
    pub via_diameter_mm: f64,
    pub via_drill_mm: f64,
    pub pitch_mm: f64,
}

fn grid(area: Rect, pitch: Nm) -> Vec<Point> {
    // Centred in the area, so the margins on both sides are equal.
    let fit = |lo: Nm, hi: Nm| -> Vec<Nm> {
        let span = hi.0 - lo.0;
        if span < 0 {
            return vec![];
        }
        let n = span / pitch.0;
        let start = lo.0 + (span - n * pitch.0) / 2;
        (0..=n).map(|i| Nm(start + i * pitch.0)).collect()
    };
    let xs = fit(area.min.x, area.max.x);
    let ys = fit(area.min.y, area.max.y);
    ys.iter()
        .flat_map(|y| xs.iter().map(move |x| Point::new(*x, *y)))
        .collect()
}

fn edge_rows(outline: Rect, inset: Nm, pitch: Nm) -> Vec<Point> {
    let inner = outline.inflate(Nm(-inset.0));
    if inner.width().0 <= 0 || inner.height().0 <= 0 {
        return vec![];
    }
    let along = |a: Nm, b: Nm| -> Vec<Nm> {
        let span = b.0 - a.0;
        let n = (span / pitch.0).max(1);
        let step = span as f64 / n as f64;
        (0..=n).map(|i| Nm(a.0 + (i as f64 * step).round() as i64)).collect()
    };
    let mut out = Vec::new();
    for x in along(inner.min.x, inner.max.x) {
        out.push(Point::new(x, inner.min.y));
        out.push(Point::new(x, inner.max.y));
    }
    let ys = along(inner.min.y, inner.max.y);
    // The corners are already in the top and bottom rows.
    for y in ys.iter().skip(1).take(ys.len().saturating_sub(2)) {
        out.push(Point::new(inner.min.x, *y));
        out.push(Point::new(inner.max.x, *y));
    }
    out
}

/// Plans stitching vias. `fills` is the copper each pour has now (`BoardSession::zone_fills`);
/// the footprints' courtyards must be filled in `board`.
pub fn plan_stitching(
    board: &Board,
    rules: &BoardRules,
    fills: &[ZoneFill],
    req: &StitchRequest,
) -> Result<(BoardEditPlan, StitchSummary), ToolError> {
    if req.net.is_empty() || !board.nets.iter().any(|n| n == &req.net) {
        return Err(bad(format!("the board has no net '{}' (use pcb_list_nets)", req.net)));
    }
    let outline = board
        .outline
        .ok_or_else(|| bad("the board has no outline; give it one first (pcb_outline_plan)"))?;
    let class = rules.of(&req.net);
    let (diameter, drill) = req.via.unwrap_or((class.via_diameter, class.via_drill));
    if drill.0 <= 0 || drill >= diameter {
        return Err(bad("the via drill must be above zero and smaller than its diameter"));
    }
    let pitch = match req.pattern {
        Pattern::Grid { pitch } | Pattern::Edge { pitch, .. } => pitch,
    };
    let min_pitch = diameter.0 + class.clearance.0;
    if pitch.0 < min_pitch {
        return Err(bad(format!(
            "a pitch of {:.2} mm puts vias closer than their size and clearance; use {:.2} mm or more",
            pitch.to_mm(),
            min_pitch as f64 / 1e6
        )));
    }
    // KiCad lists copper layers by id (F.Cu, B.Cu, In1.Cu, ...), not in stack order, so the
    // outer layers are named rather than taken from the ends of the list.
    let has = |name: &str| board.copper_layers.iter().any(|l| l == name);
    let (top, bottom) = if has("F.Cu") && has("B.Cu") {
        ("F.Cu".to_owned(), "B.Cu".to_owned())
    } else {
        return Err(bad("stitching needs a board with F.Cu and B.Cu"));
    };
    let pours: Vec<&ZoneFill> = fills.iter().filter(|z| z.net == req.net).collect();
    let filled_on = |layer: &str, p: Point| pours.iter().filter(|z| z.layer == layer).any(|z| z.covers(p));
    if !pours.iter().any(|z| z.layer == top) || !pours.iter().any(|z| z.layer == bottom) {
        return Err(bad(format!(
            "'{}' has no filled pour on both {top} and {bottom}; pour it there first (pcb_zone_plan; with islands: keep when nothing of the net reaches a layer yet), then stitch",
            req.net
        )));
    }
    // Where vias may go: the board (or the area), the via and the edge clearance in from the edge.
    let keep = Nm(rules.copper_edge_clearance.0.max(class.clearance.0) + diameter.0 / 2);
    let inside = outline.inflate(Nm(-keep.0));
    let area = match req.area {
        Some(a) => {
            if !a.overlaps(outline) {
                return Err(bad("the area is outside the board"));
            }
            Rect {
                min: Point::new(a.min.x.max(inside.min.x), a.min.y.max(inside.min.y)),
                max: Point::new(a.max.x.min(inside.max.x), a.max.y.min(inside.max.y)),
            }
        }
        None => inside,
    };
    let candidates = match req.pattern {
        Pattern::Grid { pitch } => grid(area, pitch),
        Pattern::Edge { pitch, inset } => {
            if inset < keep {
                return Err(bad(format!(
                    "an inset of {:.2} mm puts the vias closer to the edge than its clearance allows; use {:.2} mm or more",
                    inset.to_mm(),
                    keep.to_mm()
                )));
            }
            edge_rows(outline, inset, pitch)
                .into_iter()
                .filter(|p| req.area.is_none_or(|a| a.contains(*p)))
                .collect()
        }
    };
    if candidates.is_empty() {
        return Err(bad("no place for a via in the area at that pitch"));
    }
    if candidates.len() > MAX_VIAS * 4 {
        return Err(bad(format!(
            "{} places at that pitch; use a larger pitch (at most {MAX_VIAS} vias are placed)",
            candidates.len()
        )));
    }
    let mut checker = ViaChecker::new(board, rules);
    let own_gap = class.clearance.0 as f64 + diameter.0 as f64 / 2.0;
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    let mut ops = Vec::new();
    let mut expected = board.clone();
    for p in &candidates {
        let reason = if !filled_on(&top, *p) || !filled_on(&bottom, *p) {
            Some("not in the pour on both outer layers")
        } else if !req.under_parts
            && board
                .footprints
                .iter()
                .any(|f| f.courtyard.is_some_and(|c| c.contains(*p)))
        {
            Some("under a part (courtyard)")
        } else if board.footprints.iter().flat_map(|f| f.pads.iter()).any(|pad| {
            pad.net == req.net
                && pad
                    .copper()
                    .is_some_and(|c| c.inflate(Nm(own_gap.round() as i64)).contains(*p))
        }) || board.vias.iter().any(|v| {
            v.net == req.net && {
                let (dx, dy) = ((v.at.x.0 - p.x.0) as f64, (v.at.y.0 - p.y.0) as f64);
                dx.hypot(dy) < own_gap + v.diameter.0 as f64 / 2.0
            }
        }) {
            Some("too close to the net's own pads or vias")
        } else if checker.conflict(&req.net, *p, (diameter, drill)).is_some() {
            Some("too close to other copper, a hole, or the edge")
        } else {
            None
        };
        if let Some(r) = reason {
            *skipped.entry(r.to_owned()).or_default() += 1;
            continue;
        }
        if ops.len() >= MAX_VIAS {
            *skipped.entry(format!("over the limit of {MAX_VIAS} vias")).or_default() += 1;
            continue;
        }
        checker.add(&req.net, *p, diameter);
        ops.push(BoardOp::AddVia {
            net: req.net.clone(),
            at: *p,
            diameter,
            drill,
            locked: req.locked,
        });
        expected.vias.push(crate::board::BoardVia {
            id: String::new(),
            at: *p,
            diameter,
            drill,
            net: req.net.clone(),
            locked: req.locked,
        });
    }
    let summary = StitchSummary {
        net: req.net.clone(),
        candidates: candidates.len(),
        placed: ops.len(),
        skipped,
        via_diameter_mm: diameter.to_mm(),
        via_drill_mm: drill.to_mm(),
        pitch_mm: pitch.to_mm(),
    };
    if ops.is_empty() {
        return Err(bad(format!(
            "none of the {} places is free ({}); try another pitch, an area, or under_parts: true",
            candidates.len(),
            summary
                .skipped
                .iter()
                .map(|(k, v)| format!("{v} {k}"))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let mut warnings = Vec::new();
    if ops.len() < 4 {
        warnings.push(format!(
            "only {} stitching via(s) fit; check the pour covers the board on both layers",
            ops.len()
        ));
    }
    Ok((
        BoardEditPlan {
            kind: "stitch",
            operations: ops,
            before: measure(board),
            after: measure(&expected),
            warnings,
            expected,
        },
        summary,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardFootprint, BoardPad, BoardTrack};

    fn n(mm: f64) -> Nm {
        Nm((mm * 1e6).round() as i64)
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(n(x), n(y))
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Rect {
        Rect::from_points([p(x0, y0), p(x1, y1)]).unwrap()
    }

    fn square(r: Rect) -> Vec<Point> {
        vec![r.min, Point::new(r.max.x, r.min.y), r.max, Point::new(r.min.x, r.max.y)]
    }

    /// A 30 x 20 mm board with GND poured over all of it on both layers, one part in the middle
    /// with a GND pad and a signal pad, and a signal track across the bottom.
    fn board() -> (Board, Vec<ZoneFill>) {
        let pad = |number: &str, x: f64, net: &str| BoardPad {
            number: number.into(),
            kind: "smd".into(),
            at: p(x, 10.0),
            net: net.into(),
            size: Some((n(1.0), n(1.0))),
            angle_deg: 0.0,
            layers: vec!["F.Cu".into()],
            ..Default::default()
        };
        let part = BoardFootprint {
            id: "u1".into(),
            reference: "U1".into(),
            value: "X".into(),
            lib_id: "L:U".into(),
            layer: "F.Cu".into(),
            position: p(15.0, 10.0),
            rotation_deg: 0.0,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads: vec![pad("1", 14.0, "GND"), pad("2", 16.0, "SIG")],
            courtyard: Some(rect(13.0, 9.0, 17.0, 11.0)),
            courtyard_local: None,
        };
        let b = Board {
            footprints: vec![part],
            tracks: vec![BoardTrack {
                id: "t".into(),
                start: p(2.0, 17.0),
                end: p(28.0, 17.0),
                width: n(0.25),
                layer: "F.Cu".into(),
                net: "SIG".into(),
                locked: false,
            }],
            outline: Some(rect(0.0, 0.0, 30.0, 20.0)),
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            nets: vec!["GND".into(), "SIG".into()],
            ..Board::default()
        };
        let fill = |layer: &str| ZoneFill {
            id: format!("z-{layer}"),
            name: format!("GND {layer}"),
            net: "GND".into(),
            layer: layer.into(),
            pieces: vec![square(rect(0.3, 0.3, 29.7, 19.7))],
            holes: vec![vec![]],
        };
        (b, vec![fill("F.Cu"), fill("B.Cu")])
    }

    fn rules() -> BoardRules {
        BoardRules {
            copper_edge_clearance: n(0.5),
            ..BoardRules::default()
        }
    }

    fn grid_req(pitch: f64) -> StitchRequest {
        StitchRequest {
            net: "GND".into(),
            pattern: Pattern::Grid { pitch: n(pitch) },
            area: None,
            via: None,
            under_parts: false,
            locked: false,
        }
    }

    #[test]
    fn a_grid_keeps_off_parts_signals_and_the_edge() {
        let (b, fills) = board();
        let (plan, s) = plan_stitching(&b, &rules(), &fills, &grid_req(5.0)).unwrap();
        assert_eq!(plan.kind, "stitch");
        assert!(s.placed > 10, "{s:?}");
        assert!(s.skipped.values().sum::<usize>() > 0, "{s:?}");
        let sig = rules().of("SIG").clearance.0 as f64 + 0.3e6 + 0.125e6;
        for op in &plan.operations {
            let BoardOp::AddVia { at, net, diameter, .. } = op else {
                panic!()
            };
            assert_eq!(net, "GND");
            assert_eq!(*diameter, n(0.6));
            assert!(!rect(13.0, 9.0, 17.0, 11.0).contains(*at), "not under U1: {at:?}");
            assert!(
                (at.y.0 as f64 - 17e6).abs() >= sig - 1.0,
                "clear of the signal track: {at:?}"
            );
            assert!(
                at.x >= n(0.8) && at.x <= n(29.2) && at.y >= n(0.8) && at.y <= n(19.2),
                "{at:?}"
            );
        }
    }

    #[test]
    fn an_edge_row_follows_the_outline() {
        let (b, fills) = board();
        let req = StitchRequest {
            pattern: Pattern::Edge {
                pitch: n(3.0),
                inset: n(1.0),
            },
            ..grid_req(3.0)
        };
        let (plan, _) = plan_stitching(&b, &rules(), &fills, &req).unwrap();
        for op in &plan.operations {
            let BoardOp::AddVia { at, .. } = op else { panic!() };
            let on_edge = at.x == n(1.0) || at.x == n(29.0) || at.y == n(1.0) || at.y == n(19.0);
            assert!(on_edge, "{at:?}");
        }
        assert!(plan.operations.len() >= 20, "{}", plan.operations.len());
    }

    #[test]
    fn under_parts_and_an_area() {
        let (b, fills) = board();
        let req = StitchRequest {
            area: Some(rect(12.0, 8.0, 18.0, 12.0)),
            under_parts: true,
            ..grid_req(1.5)
        };
        let (plan, s) = plan_stitching(&b, &rules(), &fills, &req).unwrap();
        assert!(!plan.operations.is_empty(), "{s:?}");
        for op in &plan.operations {
            let BoardOp::AddVia { at, .. } = op else { panic!() };
            assert!(rect(12.0, 8.0, 18.0, 12.0).contains(*at));
        }
    }

    #[test]
    fn refusals() {
        let (b, fills) = board();
        let r = rules();
        let mut req = grid_req(5.0);
        req.net = "NOPE".into();
        assert!(plan_stitching(&b, &r, &fills, &req).is_err());
        assert!(plan_stitching(&b, &r, &fills, &grid_req(0.5))
            .unwrap_err()
            .message
            .contains("pitch"));
        let only_top: Vec<ZoneFill> = fills.iter().filter(|z| z.layer == "F.Cu").cloned().collect();
        assert!(plan_stitching(&b, &r, &only_top, &grid_req(5.0))
            .unwrap_err()
            .message
            .contains("pour it there first"));
        let mut no_outline = b.clone();
        no_outline.outline = None;
        assert!(plan_stitching(&no_outline, &r, &fills, &grid_req(5.0)).is_err());
        let mut bad_via = grid_req(5.0);
        bad_via.via = Some((n(0.4), n(0.5)));
        assert!(plan_stitching(&b, &r, &fills, &bad_via).is_err());
        let edge = StitchRequest {
            pattern: Pattern::Edge {
                pitch: n(3.0),
                inset: n(0.2),
            },
            ..grid_req(3.0)
        };
        assert!(plan_stitching(&b, &r, &fills, &edge)
            .unwrap_err()
            .message
            .contains("inset"));
    }

    #[test]
    fn islands_are_pieces_with_nothing_of_the_net() {
        let (b, mut fills) = board();
        // A second piece on F.Cu, far from any GND pad: an island.
        fills[0].pieces.push(square(rect(40.0, 0.0, 45.0, 5.0)));
        let report = crate::zones::fill_report(&b, &fills);
        let top = report.iter().find(|r| r.layer == "F.Cu").unwrap();
        assert_eq!(top.pieces, 2);
        assert_eq!(top.islands.len(), 1);
        assert_eq!(top.islands[0].area_mm2, 25.0);
        // On B.Cu the GND pad (surface mount, on F.Cu) does not count, so its one piece is an island.
        let bottom = report.iter().find(|r| r.layer == "B.Cu").unwrap();
        assert_eq!(bottom.islands.len(), 1);
    }
}
