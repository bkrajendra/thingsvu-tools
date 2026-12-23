// SPDX-License-Identifier: GPL-3.0-or-later
//! Rerouting one rectangle of a board (Phase 28): the router's result is taken as a change of the
//! tracks and vias inside it, so everything outside stays the very items it was.
//!
//! The router gets the whole board with the unlocked tracks of the rectangle taken out, and writes
//! all of it back, split and joined as it likes. Only what is new in it is used.

use crate::board::{Board, BoardTrack, BoardVia};
use crate::board_edit::{measure, BoardEditPlan, BoardOp};
use crate::geometry::{Nm, Point, Rect};
use crate::result::{ErrorCode, ToolError};
use serde::Serialize;

/// How far apart two points can be and still be one: the router writes tenths of a micrometre.
const SAME_NM: f64 = 1_000.0;

/// The unlocked tracks (both ends inside) and vias of `nets` in the rectangle.
pub fn inside<'a>(board: &'a Board, area: Rect, nets: &[String]) -> (Vec<&'a BoardTrack>, Vec<&'a BoardVia>) {
    let tracks = board
        .tracks
        .iter()
        .filter(|t| !t.locked && nets.contains(&t.net) && area.contains(t.start) && area.contains(t.end))
        .collect();
    let vias = board
        .vias
        .iter()
        .filter(|v| !v.locked && nets.contains(&v.net) && area.contains(v.at))
        .collect();
    (tracks, vias)
}

/// The nets with a pad, a track end, or a via in the rectangle.
pub fn nets_in(board: &Board, area: Rect) -> Vec<String> {
    let pads = board
        .footprints
        .iter()
        .flat_map(|f| &f.pads)
        .filter(|p| area.contains(p.at))
        .map(|p| &p.net);
    let tracks = board
        .tracks
        .iter()
        .filter(|t| area.contains(t.start) || area.contains(t.end))
        .map(|t| &t.net);
    let vias = board.vias.iter().filter(|v| area.contains(v.at)).map(|v| &v.net);
    let mut out: Vec<String> = pads
        .chain(tracks)
        .chain(vias)
        .filter(|n| !n.is_empty())
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

/// What a reroute of the rectangle does.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AreaChange {
    pub tracks_removed: usize,
    pub vias_removed: usize,
    pub tracks_added: usize,
    pub vias_added: usize,
    /// Taken out for the router, which drew them again where they were: they are not touched.
    pub redrawn_the_same: usize,
}

fn dist(a: Point, b: Point) -> f64 {
    ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64)
}

/// The point `s` nm along `a`→`b`.
fn along(a: Point, b: Point, s: f64) -> Point {
    let l = dist(a, b);
    Point::new(
        Nm(a.x.0 + ((b.x.0 - a.x.0) as f64 * s / l).round() as i64),
        Nm(a.y.0 + ((b.y.0 - a.y.0) as f64 * s / l).round() as i64),
    )
}

/// The parts of `t` that no track of `kept` on its net and layer already covers.
fn uncovered(t: &BoardTrack, kept: &[&BoardTrack]) -> Vec<(Point, Point)> {
    let l = dist(t.start, t.end);
    if l <= SAME_NM {
        return vec![];
    }
    let (ux, uy) = (
        (t.end.x.0 - t.start.x.0) as f64 / l,
        (t.end.y.0 - t.start.y.0) as f64 / l,
    );
    let place = |p: Point| {
        let (dx, dy) = ((p.x.0 - t.start.x.0) as f64, (p.y.0 - t.start.y.0) as f64);
        (dx * ux + dy * uy, (dx * uy - dy * ux).abs())
    };
    let mut spans: Vec<(f64, f64)> = kept
        .iter()
        .filter(|k| k.net == t.net && k.layer == t.layer)
        .filter_map(|k| {
            let ((s, ds), (e, de)) = (place(k.start), place(k.end));
            (ds <= SAME_NM && de <= SAME_NM).then_some((s.min(e), s.max(e)))
        })
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    let mut at = 0.0;
    for (s, e) in spans.into_iter().chain([(l, l)]) {
        let s = s.min(l);
        if s - at > SAME_NM {
            let from = if at <= 0.0 { t.start } else { along(t.start, t.end, at) };
            let to = if s >= l { t.end } else { along(t.start, t.end, s) };
            out.push((from, to));
        }
        at = f64::max(at, e);
    }
    out
}

/// The change that brings the router's result (`tracks` and `vias`, everything it wrote) into the
/// rectangle: what was taken out and not drawn again goes, and what is new comes. Refused when the
/// router drew something new outside the rectangle.
pub fn plan(
    board: &Board,
    area: Rect,
    nets: &[String],
    tracks: &[BoardTrack],
    vias: &[BoardVia],
) -> Result<(BoardEditPlan, AreaChange), ToolError> {
    let near = |a: Point, b: Point| dist(a, b) <= SAME_NM;
    let (out_tracks, out_vias) = inside(board, area, nets);
    let same_track = |a: &BoardTrack, b: &BoardTrack| {
        a.net == b.net
            && a.layer == b.layer
            && (a.width.0 - b.width.0).abs() as f64 <= SAME_NM
            && ((near(a.start, b.start) && near(a.end, b.end)) || (near(a.start, b.end) && near(a.end, b.start)))
    };
    let mut change = AreaChange::default();
    let mut operations = Vec::new();
    let mut expected = board.clone();
    for t in out_tracks {
        if tracks.iter().any(|n| same_track(n, t)) {
            change.redrawn_the_same += 1;
            continue;
        }
        change.tracks_removed += 1;
        expected.tracks.retain(|e| e.id != t.id);
        operations.push(BoardOp::RemoveTrack {
            id: t.id.clone(),
            net: t.net.clone(),
            layer: t.layer.clone(),
            start: t.start,
            end: t.end,
        });
    }
    for v in out_vias {
        if vias.iter().any(|n| n.net == v.net && near(n.at, v.at)) {
            change.redrawn_the_same += 1;
            continue;
        }
        change.vias_removed += 1;
        expected.vias.retain(|e| e.id != v.id);
        operations.push(BoardOp::RemoveVia {
            id: v.id.clone(),
            net: v.net.clone(),
            at: v.at,
        });
    }
    let kept = expected.clone();
    let kept_tracks: Vec<&BoardTrack> = kept.tracks.iter().collect();
    // A new end that is meant to meet a kept one is put exactly on it.
    let snap = |p: Point, net: &str| {
        let ends = kept
            .tracks
            .iter()
            .filter(|t| t.net == net)
            .flat_map(|t| [t.start, t.end]);
        let vias = kept.vias.iter().filter(|v| v.net == net).map(|v| v.at);
        let pads = kept
            .footprints
            .iter()
            .flat_map(|f| &f.pads)
            .filter(|p| p.net == net)
            .map(|p| p.at);
        ends.chain(vias).chain(pads).find(|q| near(*q, p)).unwrap_or(p)
    };
    let allowed = area.inflate(Nm(SAME_NM as i64));
    let mut strays = Vec::new();
    for t in tracks {
        for (a, b) in uncovered(t, &kept_tracks) {
            let (start, end) = (snap(a, &t.net), snap(b, &t.net));
            if start == end {
                continue;
            }
            if !allowed.contains(start) || !allowed.contains(end) {
                strays.push(format!(
                    "{} on {} from ({:.2}, {:.2}) to ({:.2}, {:.2})",
                    t.net,
                    t.layer,
                    start.x.to_mm(),
                    start.y.to_mm(),
                    end.x.to_mm(),
                    end.y.to_mm()
                ));
                continue;
            }
            change.tracks_added += 1;
            operations.push(BoardOp::AddTrack {
                net: t.net.clone(),
                start,
                end,
                width: t.width,
                layer: t.layer.clone(),
                locked: false,
            });
            expected.tracks.push(BoardTrack {
                id: String::new(),
                start,
                end,
                locked: false,
                ..t.clone()
            });
        }
    }
    for v in vias {
        if kept.vias.iter().any(|k| k.net == v.net && near(k.at, v.at)) {
            continue;
        }
        let at = snap(v.at, &v.net);
        if !allowed.contains(at) {
            strays.push(format!(
                "a via of {} at ({:.2}, {:.2})",
                v.net,
                at.x.to_mm(),
                at.y.to_mm()
            ));
            continue;
        }
        change.vias_added += 1;
        operations.push(BoardOp::AddVia {
            net: v.net.clone(),
            at,
            diameter: v.diameter,
            drill: v.drill,
            locked: false,
        });
        expected.vias.push(BoardVia {
            id: String::new(),
            at,
            locked: false,
            ..v.clone()
        });
    }
    if !strays.is_empty() {
        return Err(ToolError::new(
            ErrorCode::KicadError,
            format!(
                "the router drew {} item(s) outside the area, so the result is not used: {}",
                strays.len(),
                strays.iter().take(5).cloned().collect::<Vec<_>>().join("; ")
            ),
        ));
    }
    Ok((
        BoardEditPlan {
            kind: "autoroute_area",
            operations,
            before: measure(board),
            after: measure(&expected),
            warnings: vec![],
            expected,
        },
        change,
    ))
}

/// The tracks and vias not wholly inside the rectangle that are not the same on both boards. Empty
/// when a reroute left the rest of the board alone.
pub fn outside_changes(before: &Board, after: &Board, area: Rect) -> Vec<String> {
    let area = area.inflate(Nm(SAME_NM as i64));
    let list = |b: &Board| {
        let tracks = b
            .tracks
            .iter()
            .filter(|t| !(area.contains(t.start) && area.contains(t.end)))
            .map(|t| {
                let (a, b) = ((t.start.x.0, t.start.y.0), (t.end.x.0, t.end.y.0));
                let (a, b) = if a <= b { (a, b) } else { (b, a) };
                (
                    format!(
                        "{} track on {} ({:.3}, {:.3}) to ({:.3}, {:.3})",
                        t.net,
                        t.layer,
                        a.0 as f64 / 1e6,
                        a.1 as f64 / 1e6,
                        b.0 as f64 / 1e6,
                        b.1 as f64 / 1e6
                    ),
                    t.width.0,
                    t.locked,
                )
            });
        let vias = b.vias.iter().filter(|v| !area.contains(v.at)).map(|v| {
            (
                format!("{} via at ({:.3}, {:.3})", v.net, v.at.x.to_mm(), v.at.y.to_mm()),
                v.diameter.0,
                v.locked,
            )
        });
        let mut all: Vec<_> = tracks.chain(vias).collect();
        all.sort();
        all
    };
    let (was, now) = (list(before), list(after));
    // Counted, so that one of two equal tracks going is seen.
    let missing = |from: &[(String, i64, bool)], other: &[(String, i64, bool)]| {
        let mut rest = other.to_vec();
        from.iter()
            .filter(|i| match rest.iter().position(|r| r == *i) {
                Some(k) => {
                    rest.swap_remove(k);
                    false
                }
                None => true,
            })
            .map(|i| i.0.clone())
            .collect::<Vec<_>>()
    };
    let gone = missing(&was, &now).into_iter().map(|s| format!("{s} is gone"));
    let new = missing(&now, &was).into_iter().map(|s| format!("{s} is new"));
    gone.chain(new).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point {
        Point::new(Nm((x * 1e6).round() as i64), Nm((y * 1e6).round() as i64))
    }

    fn track(id: &str, net: &str, a: Point, b: Point) -> BoardTrack {
        BoardTrack {
            id: id.into(),
            start: a,
            end: b,
            width: Nm(200_000),
            layer: "F.Cu".into(),
            net: net.into(),
            locked: false,
        }
    }

    fn via(id: &str, net: &str, at: Point) -> BoardVia {
        BoardVia {
            id: id.into(),
            at,
            diameter: Nm(600_000),
            drill: Nm(300_000),
            net: net.into(),
            locked: false,
        }
    }

    fn area() -> Rect {
        Rect::from_points([p(10.0, 0.0), p(20.0, 10.0)]).unwrap()
    }

    fn nets() -> Vec<String> {
        vec!["A".into(), "B".into()]
    }

    /// A runs from outside through the area; B is all outside, C is not to be routed.
    fn board() -> Board {
        Board {
            tracks: vec![
                track("a1", "A", p(5.0, 5.0), p(12.0, 5.0)),
                track("a2", "A", p(12.0, 5.0), p(18.0, 5.0)),
                track("b1", "B", p(0.0, 20.0), p(30.0, 20.0)),
                track("c1", "C", p(12.0, 8.0), p(18.0, 8.0)),
            ],
            vias: vec![via("va", "A", p(18.0, 5.0)), via("vo", "A", p(25.0, 5.0))],
            ..Default::default()
        }
    }

    #[test]
    fn only_unlocked_items_wholly_inside_are_taken_out() {
        let mut b = board();
        let (t, v) = inside(&b, area(), &nets());
        assert_eq!(t.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a2"]);
        assert_eq!(v.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["va"]);
        b.tracks[1].locked = true;
        assert!(inside(&b, area(), &nets()).0.is_empty());
        assert_eq!(nets_in(&b, area()), ["A", "C"]);
    }

    #[test]
    fn the_result_is_a_change_of_the_area_only() {
        let b = board();
        // The router joined a1 and its new track into one, and split b1 in two.
        let session = [
            track("", "A", p(5.0, 5.0), p(15.0, 5.0)),
            track("", "A", p(15.0, 5.0), p(18.0, 2.0)),
            track("", "B", p(0.0, 20.0), p(9.0, 20.0)),
            track("", "B", p(9.0, 20.0), p(30.0, 20.0)),
            track("", "C", p(12.0, 8.0), p(18.0, 8.0)),
        ];
        let vias = [via("", "A", p(25.0, 5.0)), via("", "A", p(18.0, 2.0))];
        let (plan, change) = plan(&b, area(), &nets(), &session, &vias).unwrap();
        assert_eq!(
            change,
            AreaChange {
                tracks_removed: 1,
                vias_removed: 1,
                tracks_added: 2,
                vias_added: 1,
                redrawn_the_same: 0
            }
        );
        assert!(
            plan.operations.contains(&BoardOp::AddTrack {
                net: "A".into(),
                start: p(12.0, 5.0),
                end: p(15.0, 5.0),
                width: Nm(200_000),
                layer: "F.Cu".into(),
                locked: false,
            }),
            "only the new part, from the kept track's end: {:?}",
            plan.operations
        );
        assert!(outside_changes(&b, &plan.expected, area()).is_empty());
        for id in ["a1", "b1", "c1"] {
            assert!(plan.expected.tracks.iter().any(|t| t.id == id), "{id} is the same item");
        }
    }

    #[test]
    fn a_track_drawn_again_as_it_was_is_not_touched() {
        let b = board();
        let (plan, change) = plan(&b, area(), &nets(), &b.tracks.clone(), &b.vias.clone()).unwrap();
        assert!(plan.operations.is_empty(), "{:?}", plan.operations);
        assert_eq!(change.redrawn_the_same, 2);
    }

    #[test]
    fn a_new_end_is_put_on_the_track_it_meets() {
        let b = board();
        let mut session = b.tracks.clone();
        session[1] = track("", "A", p(12.0003, 5.0002), p(18.0, 9.0));
        let (plan, _) = plan(&b, area(), &nets(), &session, &b.vias).unwrap();
        let starts: Vec<Point> = plan
            .operations
            .iter()
            .filter_map(|o| match o {
                BoardOp::AddTrack { start, .. } => Some(*start),
                _ => None,
            })
            .collect();
        assert_eq!(starts, [p(12.0, 5.0)]);
    }

    #[test]
    fn a_track_outside_refuses_the_result() {
        let b = board();
        let mut session = b.tracks.clone();
        session.push(track("", "A", p(18.0, 5.0), p(25.0, 5.0)));
        let e = plan(&b, area(), &nets(), &session, &b.vias).unwrap_err();
        assert!(e.message.contains("outside the area"), "{}", e.message);
    }

    #[test]
    fn a_change_outside_is_seen() {
        let b = board();
        let mut after = b.clone();
        after.tracks.remove(1);
        assert!(outside_changes(&b, &after, area()).is_empty(), "a2 is inside");
        after.tracks[0].width = Nm(250_000);
        after.vias.pop();
        let c = outside_changes(&b, &after, area());
        assert_eq!(c.len(), 3, "{c:?}");
    }
}
