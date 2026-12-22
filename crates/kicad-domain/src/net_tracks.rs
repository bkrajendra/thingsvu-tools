// SPDX-License-Identifier: GPL-3.0-or-later
//! What each net has in tracks (Phase 25.5): its track length, vias, layers, and loose ends, so one
//! call answers "how far is each net" for a whole board.
//!
//! A loose end is a track end on nothing of its net: no pad, via, other track, or pour on that
//! layer. Pads count by their copper box and pours by their filled outlines, or, when the fills were
//! not read (a file session), by the box of the zone. KiCad's DRC (`track_dangling`) is the final
//! word.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::board::{Board, BoardPad, BoardTrack, BoardVia, BoardZone};
use crate::geometry::{Nm, Point};
use crate::zones::{piece_contains, ZoneFill};

/// A track end that touches nothing of its net.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LooseEnd {
    pub x_mm: f64,
    pub y_mm: f64,
    pub layer: String,
    /// The track's id.
    pub track: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct NetTracks {
    pub net: String,
    pub pads: usize,
    pub tracks: usize,
    /// Track length only; the height of the vias is not counted.
    pub length_mm: f64,
    pub vias: usize,
    /// Layers with tracks of the net.
    pub layers: Vec<String>,
    /// Layers its pours are on.
    pub zone_layers: Vec<String>,
    pub loose_ends: Vec<LooseEnd>,
}

#[derive(Default)]
struct Copper<'a> {
    pads: Vec<&'a BoardPad>,
    tracks: Vec<&'a BoardTrack>,
    vias: Vec<&'a BoardVia>,
    zones: Vec<&'a BoardZone>,
    fills: Vec<&'a ZoneFill>,
}

fn distance(p: Point, q: Point) -> f64 {
    ((p.x.0 - q.x.0) as f64).hypot((p.y.0 - q.y.0) as f64)
}

fn to_segment(p: Point, t: &BoardTrack) -> f64 {
    let (dx, dy) = ((t.end.x.0 - t.start.x.0) as f64, (t.end.y.0 - t.start.y.0) as f64);
    let (px, py) = ((p.x.0 - t.start.x.0) as f64, (p.y.0 - t.start.y.0) as f64);
    let len2 = dx * dx + dy * dy;
    let along = if len2 == 0.0 {
        0.0
    } else {
        ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
    };
    (px - along * dx).hypot(py - along * dy)
}

impl Copper<'_> {
    /// Does the end `p` of the track at `index` touch anything else of the net?
    fn holds(&self, p: Point, index: usize) -> bool {
        let track = self.tracks[index];
        let half = track.width.0 as f64 / 2.0;
        let layer = track.layer.as_str();
        self.pads.iter().any(|pad| {
            (pad.kind == "thru_hole" || pad.on_layer(layer))
                && match pad.copper() {
                    Some(c) => c.inflate(Nm(track.width.0 / 2)).contains(p),
                    None => distance(pad.at, p) <= half,
                }
        }) || self
            .vias
            .iter()
            .any(|v| distance(v.at, p) <= v.diameter.0 as f64 / 2.0 + half)
            || self.tracks.iter().enumerate().any(|(i, t)| {
                i != index
                    && t.layer == layer
                    && (to_segment(p, t) <= t.width.0 as f64 / 2.0
                        || distance(t.start, p) <= half
                        || distance(t.end, p) <= half)
            })
            || if self.fills.is_empty() {
                self.zones
                    .iter()
                    .any(|z| z.filled && z.layers.iter().any(|l| l == layer) && z.bounds.is_some_and(|b| b.contains(p)))
            } else {
                self.fills
                    .iter()
                    .any(|f| f.layer == layer && f.pieces.iter().any(|piece| piece_contains(piece, p)))
            }
    }
}

/// The tracks of `nets` (every net of the board when empty), in name order. `fills` may be empty.
pub fn summarize(board: &Board, fills: &[ZoneFill], nets: &[String]) -> Vec<NetTracks> {
    let mut by_net: BTreeMap<&str, Copper> = BTreeMap::new();
    for n in if nets.is_empty() { &board.nets } else { nets } {
        by_net.insert(n, Copper::default());
    }
    for pad in board.footprints.iter().flat_map(|f| &f.pads) {
        if let Some(c) = by_net.get_mut(pad.net.as_str()) {
            c.pads.push(pad);
        }
    }
    for t in &board.tracks {
        if let Some(c) = by_net.get_mut(t.net.as_str()) {
            c.tracks.push(t);
        }
    }
    for v in &board.vias {
        if let Some(c) = by_net.get_mut(v.net.as_str()) {
            c.vias.push(v);
        }
    }
    for z in &board.zones {
        if let Some(c) = by_net.get_mut(z.net.as_str()) {
            c.zones.push(z);
        }
    }
    for f in fills {
        if let Some(c) = by_net.get_mut(f.net.as_str()) {
            c.fills.push(f);
        }
    }
    let sorted = |layers: Vec<&String>| {
        let mut layers: Vec<String> = layers.into_iter().cloned().collect();
        layers.sort();
        layers.dedup();
        layers
    };
    by_net
        .into_iter()
        .map(|(net, c)| {
            let mut loose_ends = Vec::new();
            for (i, t) in c.tracks.iter().enumerate() {
                for p in [t.start, t.end] {
                    if !c.holds(p, i) {
                        loose_ends.push(LooseEnd {
                            x_mm: (p.x.0 as f64 / 1e3).round() / 1e3,
                            y_mm: (p.y.0 as f64 / 1e3).round() / 1e3,
                            layer: t.layer.clone(),
                            track: t.id.clone(),
                        });
                    }
                }
            }
            let length: f64 = c.tracks.iter().map(|t| distance(t.start, t.end)).sum();
            NetTracks {
                net: net.to_owned(),
                pads: c.pads.len(),
                tracks: c.tracks.len(),
                length_mm: (length / 1e4).round() / 100.0,
                vias: c.vias.len(),
                layers: sorted(c.tracks.iter().map(|t| &t.layer).collect()),
                zone_layers: sorted(c.zones.iter().flat_map(|z| &z.layers).collect()),
                loose_ends,
            }
        })
        .collect()
}

/// Two ends this close are at the same place (a session is in tenths of a micrometre).
const SAME_PLACE_NM: f64 = 1_000.0;

/// The run a track or via belongs to: the unlocked tracks and vias that follow each other from pad
/// to pad, or to the point where the net branches. Removing one takes no other connection apart
/// than the one it makes. Ids of tracks and vias; empty for an id that is not on the board.
pub fn run_of(board: &Board, id: &str) -> Vec<String> {
    let near = |p: Point, q: Point| distance(p, q) <= SAME_PLACE_NM;
    let mut run: Vec<String> = Vec::new();
    // Places still to walk on from, with the net and the layer arrived on (none from a via).
    let mut ends: Vec<(Point, &str, Option<&str>)> = Vec::new();
    if let Some(t) = board.tracks.iter().find(|t| t.id == id && !t.locked) {
        run.push(t.id.clone());
        ends.push((t.start, &t.net, Some(&t.layer)));
        ends.push((t.end, &t.net, Some(&t.layer)));
    } else if let Some(v) = board.vias.iter().find(|v| v.id == id && !v.locked) {
        // Without its via, every track that ends on it leads nowhere.
        run.push(v.id.clone());
        for t in board.tracks.iter().filter(|t| t.net == v.net && !t.locked) {
            for (here, there) in [(t.start, t.end), (t.end, t.start)] {
                if near(here, v.at) {
                    run.push(t.id.clone());
                    ends.push((there, &t.net, Some(&t.layer)));
                }
            }
        }
    }
    while let Some((p, net, layer)) = ends.pop() {
        let on_pad = board.footprints.iter().flat_map(|f| &f.pads).any(|pad| {
            pad.net == net
                && (pad.kind == "thru_hole" || layer.is_none_or(|l| pad.on_layer(l)))
                && pad.copper().map_or_else(|| near(pad.at, p), |c| c.contains(p))
        });
        if on_pad {
            continue;
        }
        let via = board.vias.iter().find(|v| v.net == net && near(v.at, p));
        let next: Vec<&BoardTrack> = board
            .tracks
            .iter()
            .filter(|t| {
                t.net == net
                    && (near(t.start, p) || near(t.end, p))
                    && (via.is_some() || layer.is_none_or(|l| l == t.layer))
                    && !run.contains(&t.id)
            })
            .collect();
        // More than one way on is a branch: what is beyond it stays, and so does its via.
        if next.len() > 1 {
            continue;
        }
        if let Some(v) = via.filter(|v| !v.locked && !run.contains(&v.id)) {
            run.push(v.id.clone());
        }
        if let Some(t) = next.first().filter(|t| !t.locked) {
            run.push(t.id.clone());
            ends.push((if near(t.start, p) { t.end } else { t.start }, net, Some(&t.layer)));
        }
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    fn p(x: f64, y: f64) -> Point {
        Point::from_mm(x, y).unwrap()
    }

    fn track(id: &str, net: &str, layer: &str, a: Point, b: Point) -> BoardTrack {
        BoardTrack {
            id: id.into(),
            start: a,
            end: b,
            width: Nm(200_000),
            layer: layer.into(),
            net: net.into(),
            locked: false,
        }
    }

    fn board() -> Board {
        Board {
            nets: vec!["A".into(), "B".into(), "C".into()],
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            // A: two tracks joined by a via, the first end and the last end on nothing.
            tracks: vec![
                track("t1", "A", "F.Cu", p(10.0, 10.0), p(13.0, 14.0)),
                track("t2", "A", "B.Cu", p(13.0, 14.0), p(20.0, 14.0)),
                track("t3", "B", "F.Cu", p(0.0, 0.0), p(1.0, 0.0)),
            ],
            vias: vec![BoardVia {
                id: "v".into(),
                at: p(13.0, 14.0),
                diameter: Nm(600_000),
                drill: Nm(300_000),
                net: "A".into(),
                locked: false,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn length_vias_layers_and_loose_ends_per_net() {
        let s = summarize(&board(), &[], &["A".into()]);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].tracks, s[0].vias, s[0].length_mm), (2, 1, 12.0));
        assert_eq!(s[0].layers, ["B.Cu", "F.Cu"]);
        let ends: Vec<_> = s[0].loose_ends.iter().map(|e| (e.x_mm, e.track.as_str())).collect();
        assert_eq!(ends, [(10.0, "t1"), (20.0, "t2")]);
        // Without names, every net of the board, also one with no tracks.
        let all = summarize(&board(), &[], &[]);
        assert_eq!(all.iter().map(|n| n.net.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
        assert_eq!(
            all[2],
            NetTracks {
                net: "C".into(),
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_run_goes_through_vias_and_stops_at_a_branch() {
        let mut b = board();
        assert_eq!(run_of(&b, "t1"), ["t1", "v", "t2"]);
        assert_eq!(run_of(&b, "t2").len(), 3);
        assert_eq!(run_of(&b, "v").len(), 3);
        assert_eq!(run_of(&b, "t3"), ["t3"]);
        assert!(run_of(&b, "nope").is_empty());
        // A second track from the via: the net branches there, and the via serves the others.
        b.tracks.push(track("t4", "A", "F.Cu", p(13.0, 14.0), p(13.0, 20.0)));
        assert_eq!(run_of(&b, "t1"), ["t1"]);
        // A locked track is never part of a run.
        b.tracks.pop();
        b.tracks[1].locked = true;
        assert_eq!(run_of(&b, "t1"), ["t1", "v"]);
    }

    #[test]
    fn a_pour_holds_the_ends_on_its_own_layer() {
        let mut b = board();
        b.zones.push(BoardZone {
            id: "z".into(),
            name: String::new(),
            layers: vec!["B.Cu".into()],
            net: "A".into(),
            priority: 0,
            bounds: Rect::from_points([p(0.0, 0.0), p(30.0, 30.0)]),
            locked: false,
            filled: true,
        });
        let s = summarize(&b, &[], &["A".into()]);
        assert_eq!(
            s[0].loose_ends.iter().map(|e| e.track.as_str()).collect::<Vec<_>>(),
            ["t1"]
        );
        // Once the fills are read, only their copper counts.
        let fill = ZoneFill {
            id: "z".into(),
            name: String::new(),
            net: "A".into(),
            layer: "B.Cu".into(),
            pieces: vec![vec![p(0.0, 0.0), p(5.0, 0.0), p(5.0, 5.0), p(0.0, 5.0)]],
            holes: vec![vec![]],
        };
        assert_eq!(summarize(&b, &[fill], &["A".into()])[0].loose_ends.len(), 2);
    }
}
