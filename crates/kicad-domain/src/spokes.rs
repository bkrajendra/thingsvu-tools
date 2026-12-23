// SPDX-License-Identifier: GPL-3.0-or-later
//! The thermal spokes each pad of a pour got (Phase 26, P3), counted the way KiCad's DRC counts
//! them for `starved_thermal`: the pad's outline is grown to the middle of the thermal gap, and
//! every two places where the filled copper crosses that ring are one spoke. A track of the net
//! that leaves the pad into the pour counts as one when there are too few.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::board::{Board, BoardPad};
use crate::board_detail::BoardDetail;
use crate::geometry::{Nm, Point, Rect};
use crate::zone_edit::Pour;
use crate::zones::{contains, net_copper, PadConnection, ZoneFill};

const ARC_STEP_RAD: f64 = std::f64::consts::PI / 18.0;

/// The spokes one pad has to one pour on one layer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PadSpokes {
    /// `REF.number`.
    pub pad: String,
    pub zone: String,
    pub layer: String,
    pub spokes: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SpokeReport {
    /// The board's fewest spokes per pad (`pcb_rules_plan`, minimums.thermal_spokes).
    pub fewest_allowed: usize,
    /// Pads with thermal spokes, counted once per pour and layer.
    pub counted: usize,
    /// Spokes → how many pads have that many.
    pub by_count: BTreeMap<usize, usize>,
    /// The pads with fewer than the board allows (DRC: `starved_thermal`).
    pub too_few: Vec<PadSpokes>,
}

/// `poly` with every side moved out by `d`, round at the corners.
fn grown(poly: &[Point], d: f64) -> Vec<Point> {
    let mut pts: Vec<(f64, f64)> = poly.iter().map(|p| (p.x.0 as f64, p.y.0 as f64)).collect();
    pts.dedup();
    if pts.len() > 1 && pts.first() == pts.last() {
        pts.pop();
    }
    let n = pts.len();
    let twice: f64 = (0..n)
        .map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum();
    if twice < 0.0 {
        pts.reverse();
    }
    let normal = |a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = dx.hypot(dy).max(1.0);
        (dy / l, -dx / l)
    };
    let mut out = Vec::new();
    let mut put = |x: f64, y: f64| out.push(Point::new(Nm(x.round() as i64), Nm(y.round() as i64)));
    for i in 0..n {
        let (a, b, c) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
        let (m, k) = (normal(a, b), normal(b, c));
        let cross = m.0 * k.1 - m.1 * k.0;
        let dot = m.0 * k.0 + m.1 * k.1;
        if cross >= 0.0 {
            let turn = cross.atan2(dot);
            let steps = (turn / ARC_STEP_RAD).ceil().max(1.0) as usize;
            let from = m.1.atan2(m.0);
            for s in 0..=steps {
                let t = from + turn * s as f64 / steps as f64;
                put(b.0 + d * t.cos(), b.1 + d * t.sin());
            }
        } else {
            // A corner that points inwards: the two moved sides meet.
            let f = d / (1.0 + dot).max(0.1);
            put(b.0 + (m.0 + k.0) * f, b.1 + (m.1 + k.1) * f);
        }
    }
    out.dedup();
    out
}

/// How often the closed line `contour` crosses the closed line `ring`, whose box is `near`. Two
/// crossings at one point count once: a fill with holes is one line that runs to each hole and back.
fn crossings(contour: &[Point], ring: &[Point], near: Rect) -> usize {
    let side = |a: Point, b: Point, p: Point| {
        let v = |q: Point| ((q.x.0 - a.x.0) as i128, (q.y.0 - a.y.0) as i128);
        let ((bx, by), (px, py)) = (v(b), v(p));
        bx * py - by * px > 0
    };
    let n = contour.len();
    let mut found = BTreeSet::new();
    for i in 0..n {
        let (a, b) = (contour[i], contour[(i + 1) % n]);
        // The same way round for the way to a hole and back, so both give the same point.
        let (a, b) = if (a.x, a.y) <= (b.x, b.y) { (a, b) } else { (b, a) };
        if a.x.0.max(b.x.0) < near.min.x.0
            || a.x.0.min(b.x.0) > near.max.x.0
            || a.y.0.max(b.y.0) < near.min.y.0
            || a.y.0.min(b.y.0) > near.max.y.0
        {
            continue;
        }
        for j in 0..ring.len() {
            let (c, d) = (ring[j], ring[(j + 1) % ring.len()]);
            if side(a, b, c) != side(a, b, d) && side(c, d, a) != side(c, d, b) {
                let f = |p: Point| (p.x.0 as f64, p.y.0 as f64);
                let ((ax, ay), (bx, by), (cx, cy), (dx, dy)) = (f(a), f(b), f(c), f(d));
                let (ux, uy, vx, vy) = (bx - ax, by - ay, dx - cx, dy - cy);
                let t = ((cx - ax) * vy - (cy - ay) * vx) / (ux * vy - uy * vx);
                found.insert(((ax + t * ux).round() as i64, (ay + t * uy).round() as i64));
            }
        }
    }
    found.len()
}

/// Do two outlines share copper?
fn touches(a: &[Point], b: &[Point]) -> bool {
    a.iter().any(|p| contains(b, *p))
        || b.iter().any(|p| contains(a, *p))
        || Rect::from_points(b.iter().copied()).is_some_and(|near| crossings(a, b, near) > 0)
}

/// Is `p` on the copper of `fill` or on its edge? A spoke's fill often ends exactly at a pad's
/// centre, where a track starts too.
fn meets(fill: &ZoneFill, p: Point) -> bool {
    let on_edge = |line: &Vec<Point>| {
        (0..line.len()).any(|i| {
            let (a, b) = (line[i], line[(i + 1) % line.len()]);
            let v = |q: Point| ((q.x.0 - a.x.0) as f64, (q.y.0 - a.y.0) as f64);
            let ((bx, by), (px, py)) = (v(b), v(p));
            let l = bx * bx + by * by;
            let t = if l > 0.0 {
                ((px * bx + py * by) / l).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (px - t * bx).hypot(py - t * by) <= 1.0
        })
    };
    fill.covers(p) || fill.pieces.iter().chain(fill.holes.iter().flatten()).any(on_edge)
}

/// How a pour meets a pad: the pad's own setting, else its footprint's, else the pour's. Returns the
/// thermal gap when it is by spokes.
fn thermal_gap(pour: &Pour, pad: &BoardPad, own: &crate::board_detail::PadDetail, footprint: &str) -> Option<Nm> {
    let pour_way = pour.spec.connection.name();
    let way = [own.zone_connection.as_str(), footprint, pour_way]
        .into_iter()
        .find(|w| !w.is_empty() && *w != "inherited")?;
    let thermal =
        way == PadConnection::Thermal.name() || (way == PadConnection::PthThermal.name() && pad.kind == "thru_hole");
    thermal.then(|| own.thermal_gap.unwrap_or(pour.spec.thermal_gap))
}

/// Counts the spokes of every pad that a pour meets with thermal spokes. The pads' exact outlines
/// must be on `board` (`BoardSession::read_pad_outlines`). A pad the fill does not reach has none
/// and is left out, as in DRC (it shows as unconnected).
pub fn count_spokes(
    board: &Board,
    detail: &BoardDetail,
    pours: &[Pour],
    fills: &[ZoneFill],
    fewest_allowed: usize,
) -> (Vec<PadSpokes>, SpokeReport) {
    let mut all = Vec::new();
    let mut report = SpokeReport {
        fewest_allowed,
        ..Default::default()
    };
    for fill in fills {
        let Some(pour) = pours.iter().find(|p| p.id == fill.id) else {
            continue;
        };
        let (_, points) = net_copper(board, &fill.net, &fill.layer);
        // By their outlines: the corner of a round pad's box can lie in copper that misses the pad.
        let net_pads: Vec<(&BoardPad, &[Point])> = board
            .footprints
            .iter()
            .flat_map(|f| &f.pads)
            .filter(|p| p.net == fill.net)
            .filter_map(|p| Some((p, p.outlines.get(&fill.layer)?.as_slice())))
            .collect();
        for f in &board.footprints {
            let Some(d) = detail.footprint(&f.reference) else {
                continue;
            };
            for pad in f.pads.iter().filter(|p| p.net == fill.net) {
                let Some(outline) = pad.outlines.get(&fill.layer) else {
                    continue;
                };
                let Some(own) = d.pads.iter().find(|q| q.number == pad.number && q.at == pad.at) else {
                    continue;
                };
                let Some(gap) = thermal_gap(pour, pad, own, &d.zone_connection) else {
                    continue;
                };
                let ring = grown(outline, gap.0 as f64 / 2.0);
                let Some(near) = Rect::from_points(ring.iter().copied()) else {
                    continue;
                };
                let (mut spokes, mut to_islands) = (0, 0);
                for (i, piece) in fill.pieces.iter().enumerate() {
                    let holes = fill.holes.get(i).into_iter().flatten();
                    let crossed =
                        crossings(piece, &ring, near) + holes.map(|h| crossings(h, &ring, near)).sum::<usize>();
                    if crossed < 2 {
                        continue;
                    }
                    // Copper that reaches only this pad connects it to nothing.
                    let alone = !points.iter().any(|p| contains(piece, *p) && !contains(&ring, *p))
                        && !net_pads
                            .iter()
                            .any(|(other, shape)| !std::ptr::eq(*other, pad) && touches(piece, shape));
                    if alone {
                        to_islands += crossed / 2;
                    } else {
                        spokes += crossed / 2;
                    }
                }
                if spokes + to_islands == 0 {
                    continue;
                }
                // As KiCad counts them: a through-hole pad's tracks on its other layers too.
                if spokes < fewest_allowed {
                    spokes += board
                        .tracks
                        .iter()
                        .filter(|t| t.net == fill.net && pad.outlines.contains_key(&t.layer))
                        .filter(|t| match (contains(&ring, t.start), contains(&ring, t.end)) {
                            (true, _) => meets(fill, t.end),
                            (_, true) => meets(fill, t.start),
                            _ => false,
                        })
                        .count();
                }
                if spokes == 0 {
                    spokes = to_islands;
                }
                all.push(PadSpokes {
                    pad: format!("{}.{}", f.reference, pad.number),
                    zone: pour.label().to_owned(),
                    layer: fill.layer.clone(),
                    spokes,
                });
            }
        }
    }
    report.counted = all.len();
    for s in &all {
        *report.by_count.entry(s.spokes).or_default() += 1;
        if s.spokes < fewest_allowed {
            report.too_few.push(s.clone());
        }
    }
    (all, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardFootprint, BoardTrack};
    use crate::board_detail::{FootprintDetail, PadDetail};
    use crate::zones::{Islands, ZoneSpec};

    fn p(x: f64, y: f64) -> Point {
        Point::from_mm(x, y).unwrap()
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Point> {
        vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)]
    }

    /// A pour from -10 to 10 with a 2 mm square gap around a 1 mm pad at the origin, and spokes of
    /// 0.4 mm on the sides asked for. The gap is one hole.
    fn fill(right: bool, left: bool, top: bool, bottom: bool) -> ZoneFill {
        // The gap's outer edge, walked around, with a finger of copper in to the pad for a spoke.
        let finger = |on: bool, q: [(f64, f64); 4]| -> Vec<Point> {
            if on {
                q.iter().map(|c| p(c.0, c.1)).collect()
            } else {
                Vec::new()
            }
        };
        let ring: Vec<Point> = [
            vec![p(-1.0, -1.0)],
            finger(top, [(-0.2, -1.0), (-0.2, -0.5), (0.2, -0.5), (0.2, -1.0)]),
            vec![p(1.0, -1.0)],
            finger(right, [(1.0, -0.2), (0.5, -0.2), (0.5, 0.2), (1.0, 0.2)]),
            vec![p(1.0, 1.0)],
            finger(bottom, [(0.2, 1.0), (0.2, 0.5), (-0.2, 0.5), (-0.2, 1.0)]),
            vec![p(-1.0, 1.0)],
            finger(left, [(-1.0, 0.2), (-0.5, 0.2), (-0.5, -0.2), (-1.0, -0.2)]),
        ]
        .concat();
        ZoneFill {
            id: "z".into(),
            name: "GND".into(),
            net: "GND".into(),
            layer: "F.Cu".into(),
            pieces: vec![rect(-10.0, -10.0, 10.0, 10.0)],
            holes: vec![vec![ring]],
        }
    }

    fn pour(connection: PadConnection) -> Pour {
        Pour {
            id: "z".into(),
            spec: ZoneSpec {
                name: "GND".into(),
                net: "GND".into(),
                layers: vec!["F.Cu".into()],
                outline: rect(-10.0, -10.0, 10.0, 10.0),
                clearance: Nm(200_000),
                min_width: Nm(200_000),
                connection,
                thermal_gap: Nm(500_000),
                spoke_width: Nm(400_000),
                priority: 0,
                islands: Islands::Remove,
            },
            locked: false,
            plain_outline: true,
        }
    }

    fn board(with_other: bool) -> (Board, BoardDetail) {
        let part = |r: &str, x: f64| {
            let pad = BoardPad {
                number: "1".into(),
                kind: "smd".into(),
                at: p(x, 0.0),
                net: "GND".into(),
                size: Some((Nm(1_000_000), Nm(1_000_000))),
                layers: vec!["F.Cu".into()],
                outlines: [("F.Cu".to_owned(), rect(x - 0.5, -0.5, x + 0.5, 0.5))].into(),
                ..Default::default()
            };
            let detail = FootprintDetail {
                reference: r.into(),
                pads: vec![PadDetail {
                    number: "1".into(),
                    kind: "smd".into(),
                    at: p(x, 0.0),
                    net: "GND".into(),
                    zone_connection: "inherited".into(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let f = BoardFootprint {
                id: r.into(),
                reference: r.into(),
                value: String::new(),
                lib_id: "L:F".into(),
                layer: "F.Cu".into(),
                position: p(x, 0.0),
                rotation_deg: 0.0,
                locked: false,
                dnp: false,
                exclude_from_bom: false,
                exclude_from_pos: false,
                board_only: false,
                pads: vec![pad],
                courtyard: None,
                courtyard_local: None,
            };
            (f, detail)
        };
        let mut parts = vec![part("R1", 0.0)];
        if with_other {
            parts.push(part("R2", 6.0));
        }
        let (footprints, details) = parts.into_iter().unzip();
        (
            Board {
                footprints,
                nets: vec!["GND".into()],
                copper_layers: vec!["F.Cu".into()],
                ..Default::default()
            },
            BoardDetail {
                footprints: details,
                ..Default::default()
            },
        )
    }

    fn of_r1(b: &(Board, BoardDetail), pour: Pour, fill: ZoneFill, least: usize) -> Option<usize> {
        let (all, _) = count_spokes(&b.0, &b.1, &[pour], &[fill], least);
        all.iter().find(|s| s.pad == "R1.1").map(|s| s.spokes)
    }

    #[test]
    fn spokes_are_counted_where_the_copper_crosses_the_gap() {
        let b = board(true);
        for (sides, want) in [
            ([true, true, true, true], Some(4)),
            ([true, false, true, false], Some(2)),
            ([false, true, false, false], Some(1)),
            ([false; 4], None),
        ] {
            let f = fill(sides[0], sides[1], sides[2], sides[3]);
            assert_eq!(of_r1(&b, pour(PadConnection::Thermal), f, 2), want, "{sides:?}");
        }
        let (_, report) = count_spokes(
            &b.0,
            &b.1,
            &[pour(PadConnection::Thermal)],
            &[fill(false, true, false, false)],
            2,
        );
        assert_eq!((report.counted, report.too_few.len()), (1, 1));
        assert_eq!(report.too_few[0].pad, "R1.1");
    }

    #[test]
    fn only_pads_that_are_met_by_spokes_count() {
        let mut b = board(true);
        let four = || fill(true, true, true, true);
        assert_eq!(of_r1(&b, pour(PadConnection::Solid), four(), 2), None);
        // Thermal for through-hole pads only, and the pad is on the surface.
        assert_eq!(of_r1(&b, pour(PadConnection::PthThermal), four(), 2), None);
        b.1.footprints[0].zone_connection = "thermal".into();
        assert_eq!(of_r1(&b, pour(PadConnection::Solid), four(), 2), Some(4));
        b.1.footprints[0].pads[0].zone_connection = "full".into();
        assert_eq!(of_r1(&b, pour(PadConnection::Solid), four(), 2), None);
    }

    #[test]
    fn a_track_into_the_pour_is_a_spoke_when_there_are_too_few() {
        let mut b = board(true);
        b.0.tracks.push(BoardTrack {
            id: "t".into(),
            start: p(0.0, 0.0),
            end: p(0.0, 5.0),
            width: Nm(300_000),
            layer: "F.Cu".into(),
            net: "GND".into(),
            locked: false,
        });
        let one = || fill(true, false, false, false);
        assert_eq!(of_r1(&b, pour(PadConnection::Thermal), one(), 2), Some(2));
        assert_eq!(of_r1(&b, pour(PadConnection::Thermal), one(), 1), Some(1));
        // A track on another layer counts for a pad that is there too.
        b.0.tracks[0].layer = "B.Cu".into();
        assert_eq!(of_r1(&b, pour(PadConnection::Thermal), one(), 2), Some(1));
        let outline = b.0.footprints[0].pads[0].outlines["F.Cu"].clone();
        b.0.footprints[0].pads[0].outlines.insert("B.Cu".into(), outline);
        assert_eq!(of_r1(&b, pour(PadConnection::Thermal), one(), 2), Some(2));
    }

    #[test]
    fn a_track_that_ends_on_the_edge_of_the_copper_meets_it() {
        let f = fill(true, true, true, true);
        assert!(!f.covers(p(10.0, 5.0)) || !f.covers(p(-10.0, 5.0)));
        assert!(meets(&f, p(10.0, 5.0)) && meets(&f, p(-10.0, 5.0)));
        assert!(!meets(&f, p(10.1, 5.0)));
    }

    #[test]
    fn copper_at_the_corner_of_a_round_pads_box_does_not_touch_it() {
        let round: Vec<_> = (0..36)
            .map(|i| f64::from(i) * std::f64::consts::PI / 18.0)
            .map(|t| p(t.cos(), t.sin()))
            .collect();
        assert!(!touches(&rect(0.9, 0.9, 3.0, 3.0), &round));
        assert!(touches(&rect(0.5, 0.5, 3.0, 3.0), &round));
        assert!(touches(&rect(-0.1, -3.0, 0.1, 3.0), &round));
    }

    #[test]
    fn the_way_to_a_hole_and_back_is_no_spoke() {
        let ring = rect(-1.0, -1.0, 1.0, 1.0);
        let there = [p(-3.0, 0.1), p(3.0, 0.4), p(-3.0, 0.1)];
        assert_eq!(
            crossings(&there, &ring, Rect::from_points(ring.iter().copied()).unwrap()),
            2
        );
    }

    #[test]
    fn a_grown_outline_is_the_distance_away_everywhere() {
        let ring = grown(&rect(-0.5, -0.5, 0.5, 0.5), 250_000.0);
        for q in &ring {
            let d = |v: i64| (v.abs() as f64 - 500_000.0).max(0.0);
            let away = d(q.x.0).hypot(d(q.y.0));
            assert!((away - 250_000.0).abs() < 2.0, "{q:?} {away}");
        }
        // An L: the inner corner moves in along both sides.
        let l = [
            rect(0.0, 0.0, 2.0, 1.0)[..3].to_vec(),
            vec![p(1.0, 1.0), p(1.0, 2.0), p(0.0, 2.0)],
        ]
        .concat();
        assert!(grown(&l, 100_000.0).contains(&p(1.1, 1.1)));
    }
}
