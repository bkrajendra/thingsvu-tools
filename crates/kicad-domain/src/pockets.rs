// SPDX-License-Identifier: GPL-3.0-or-later
//! Copper pockets (Phase 15.6): for each net, the groups of its copper that touch each other, so a
//! net that falls apart (a USB connector's ground pins in a pocket of their own, a pour piece cut
//! off by a track) shows as two or more pockets, each with its pads, tracks, vias, and pour pieces.
//!
//! Items touch when a track end lies on a pad's copper or on another track of the same layer (end
//! to end, or end on its side), a via is at a track end or on a pad, or a pour piece holds a pad
//! centre, via, or track end on its layer. A through-hole pad and a via are on every copper layer.
//! A pad counts as reached by a pour piece when the piece's outline comes within a thermal gap of
//! the pad's copper (`zones::PAD_REACH_NM`). This is geometry on boxes and centre lines, so it errs
//! towards "connected"; KiCad's own unrouted count (DRC) is the final word.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::board::Board;
use crate::geometry::{Nm, Point, Rect};
use crate::zones::{piece_contains, piece_reaches_pad, ZoneFill};

/// One group of a net's copper that touches itself and nothing else of the net.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Pocket {
    /// `REF.PAD`.
    pub pads: Vec<String>,
    pub tracks: usize,
    pub vias: usize,
    /// Pour pieces, as `zone name / layer #n`.
    pub zone_pieces: Vec<String>,
    /// Where it is: its first pad, else its first via or track end, mm.
    pub x_mm: f64,
    pub y_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NetPockets {
    pub net: String,
    /// The pockets, largest (most pads) first.
    pub pockets: Vec<Pocket>,
}

impl NetPockets {
    pub fn split(&self) -> bool {
        self.pockets.len() > 1
    }
}

enum Item {
    Pad {
        name: String,
        at: Point,
        min: Point,
        max: Point,
        layers: Vec<String>,
        through: bool,
    },
    Track {
        a: Point,
        b: Point,
        half: f64,
        layer: String,
    },
    Via {
        at: Point,
        radius: f64,
    },
    Piece {
        label: String,
        layer: String,
        outline: Vec<Point>,
    },
}

impl Item {
    fn on(&self, layer: &str) -> bool {
        match self {
            Item::Pad { layers, through, .. } => *through || layers.iter().any(|l| l == layer),
            Item::Track { layer: l, .. } | Item::Piece { layer: l, .. } => l == layer,
            Item::Via { .. } => true,
        }
    }
}

struct Sets(Vec<usize>);

impl Sets {
    fn find(&mut self, i: usize) -> usize {
        let mut r = i;
        while self.0[r] != r {
            r = self.0[r];
        }
        let mut j = i;
        while self.0[j] != r {
            let next = self.0[j];
            self.0[j] = r;
            j = next;
        }
        r
    }

    fn join(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.0[ra] = rb;
        }
    }
}

fn dist_point_seg(p: Point, a: Point, b: Point) -> f64 {
    let (px, py) = (p.x.0 as f64, p.y.0 as f64);
    let (ax, ay, bx, by) = (a.x.0 as f64, a.y.0 as f64, b.x.0 as f64, b.y.0 as f64);
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    };
    (px - (ax + t * dx)).hypot(py - (ay + t * dy))
}

fn in_box(p: Point, min: Point, max: Point, grow: f64) -> bool {
    let g = grow.round() as i64;
    p.x.0 >= min.x.0 - g && p.x.0 <= max.x.0 + g && p.y.0 >= min.y.0 - g && p.y.0 <= max.y.0 + g
}

/// Whether two items of one net touch.
fn touch(a: &Item, b: &Item) -> bool {
    use Item::*;
    match (a, b) {
        (
            Pad {
                min,
                max,
                layers,
                through,
                ..
            },
            Track {
                a: p,
                b: q,
                half,
                layer,
            },
        )
        | (
            Track {
                a: p,
                b: q,
                half,
                layer,
            },
            Pad {
                min,
                max,
                layers,
                through,
                ..
            },
        ) => (*through || layers.contains(layer)) && (in_box(*p, *min, *max, *half) || in_box(*q, *min, *max, *half)),
        (Pad { min, max, .. }, Via { at, radius }) | (Via { at, radius }, Pad { min, max, .. }) => {
            in_box(*at, *min, *max, *radius)
        }
        (
            Pad {
                min: a0,
                max: a1,
                layers: la,
                through: ta,
                ..
            },
            Pad {
                min: b0,
                max: b1,
                layers: lb,
                through: tb,
                ..
            },
        ) => {
            // Overlapping copper of two pads (a footprint's pads stacked on one number).
            a0.x <= b1.x
                && b0.x <= a1.x
                && a0.y <= b1.y
                && b0.y <= a1.y
                && (*ta || *tb || la.iter().any(|l| lb.contains(l)))
        }
        (
            Track {
                a: p,
                b: q,
                half: h1,
                layer: l1,
            },
            Track {
                a: r,
                b: s,
                half: h2,
                layer: l2,
            },
        ) => {
            l1 == l2 && {
                let reach = h1 + h2;
                [*p, *q].iter().any(|e| dist_point_seg(*e, *r, *s) <= reach)
                    || [*r, *s].iter().any(|e| dist_point_seg(*e, *p, *q) <= reach)
            }
        }
        (Track { a: p, b: q, half, .. }, Via { at, radius }) | (Via { at, radius }, Track { a: p, b: q, half, .. }) => {
            dist_point_seg(*at, *p, *q) <= radius + half
        }
        (Via { at: p, radius: r1 }, Via { at: q, radius: r2 }) => {
            ((p.x.0 - q.x.0) as f64).hypot((p.y.0 - q.y.0) as f64) <= r1 + r2
        }
        (Piece { outline, layer, .. }, other) | (other, Piece { outline, layer, .. }) => {
            if let Piece { .. } = other {
                return false; // Two pieces of one net touch only through other copper.
            }
            other.on(layer)
                && match other {
                    Pad { min, max, .. } => piece_reaches_pad(outline, Rect { min: *min, max: *max }),
                    Via { at, .. } => piece_contains(outline, *at),
                    Track { a, b, .. } => piece_contains(outline, *a) || piece_contains(outline, *b),
                    Piece { .. } => false,
                }
        }
    }
}

fn mm(n: Nm) -> f64 {
    (n.0 as f64 / 1e4).round() / 100.0
}

/// The pockets of every net that has copper (or of `nets` only). `fills` may be empty (a file
/// session): then pours are not counted.
pub fn pockets(board: &Board, fills: &[ZoneFill], nets: &[String]) -> Vec<NetPockets> {
    let mut by_net: BTreeMap<&str, Vec<Item>> = BTreeMap::new();
    let wanted = |n: &str| !n.is_empty() && (nets.is_empty() || nets.iter().any(|x| x == n));
    for f in &board.footprints {
        for p in f.pads.iter().filter(|p| wanted(&p.net)) {
            let (min, max) = match p.copper() {
                Some(c) => (c.min, c.max),
                None => (p.at, p.at),
            };
            by_net.entry(p.net.as_str()).or_default().push(Item::Pad {
                name: format!("{}.{}", f.reference, p.number),
                at: p.at,
                min,
                max,
                layers: p.layers.clone(),
                through: p.kind == "thru_hole",
            });
        }
    }
    for t in board.tracks.iter().filter(|t| wanted(&t.net)) {
        by_net.entry(t.net.as_str()).or_default().push(Item::Track {
            a: t.start,
            b: t.end,
            half: t.width.0 as f64 / 2.0,
            layer: t.layer.clone(),
        });
    }
    for v in board.vias.iter().filter(|v| wanted(&v.net)) {
        by_net.entry(v.net.as_str()).or_default().push(Item::Via {
            at: v.at,
            radius: v.diameter.0 as f64 / 2.0,
        });
    }
    for z in fills.iter().filter(|z| wanted(&z.net)) {
        for (i, piece) in z.pieces.iter().enumerate() {
            by_net.entry(z.net.as_str()).or_default().push(Item::Piece {
                label: format!(
                    "{} / {} #{}",
                    if z.name.is_empty() { &z.id } else { &z.name },
                    z.layer,
                    i + 1
                ),
                layer: z.layer.clone(),
                outline: piece.clone(),
            });
        }
    }
    let mut out = Vec::new();
    for (net, items) in by_net {
        let mut sets = Sets((0..items.len()).collect());
        for i in 0..items.len() {
            for j in i + 1..items.len() {
                if touch(&items[i], &items[j]) {
                    sets.join(i, j);
                }
            }
        }
        let mut groups: BTreeMap<usize, Pocket> = BTreeMap::new();
        let mut placed: BTreeMap<usize, bool> = BTreeMap::new();
        for (i, item) in items.iter().enumerate() {
            let root = sets.find(i);
            let p = groups.entry(root).or_default();
            let mut place = |at: Point, strong: bool| {
                let done = placed.entry(root).or_insert(false);
                if !*done {
                    p.x_mm = mm(at.x);
                    p.y_mm = mm(at.y);
                    *done = strong;
                }
            };
            match item {
                Item::Pad { name, at, .. } => {
                    p.pads.push(name.clone());
                    place(*at, true);
                }
                Item::Track { a, .. } => {
                    p.tracks += 1;
                    place(*a, false);
                }
                Item::Via { at, .. } => {
                    p.vias += 1;
                    place(*at, false);
                }
                Item::Piece { label, outline, .. } => {
                    p.zone_pieces.push(label.clone());
                    if let Some(first) = outline.first() {
                        place(*first, false);
                    }
                }
            }
        }
        let mut pockets: Vec<Pocket> = groups.into_values().collect();
        pockets.sort_by(|a, b| b.pads.len().cmp(&a.pads.len()).then(b.tracks.cmp(&a.tracks)));
        out.push(NetPockets {
            net: net.to_owned(),
            pockets,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardFootprint, BoardPad, BoardTrack, BoardVia};

    fn n(mm: f64) -> Nm {
        Nm((mm * 1e6).round() as i64)
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(n(x), n(y))
    }

    fn part(reference: &str, x: f64, nets: [&str; 2]) -> BoardFootprint {
        let pad = |number: &str, dx: f64, net: &str| BoardPad {
            number: number.into(),
            kind: "smd".into(),
            at: p(x + dx, 10.0),
            net: net.into(),
            size: Some((n(1.0), n(1.0))),
            angle_deg: 0.0,
            layers: vec!["F.Cu".into()],
            ..Default::default()
        };
        BoardFootprint {
            id: reference.into(),
            reference: reference.into(),
            value: "X".into(),
            lib_id: "L:X".into(),
            layer: "F.Cu".into(),
            position: p(x, 10.0),
            rotation_deg: 0.0,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads: vec![pad("1", -1.0, nets[0]), pad("2", 1.0, nets[1])],
            courtyard: None,
            courtyard_local: None,
        }
    }

    fn track(x0: f64, x1: f64, y: f64, layer: &str, net: &str) -> BoardTrack {
        BoardTrack {
            id: format!("t{x0}{layer}"),
            start: p(x0, y),
            end: p(x1, y),
            width: n(0.25),
            layer: layer.into(),
            net: net.into(),
            locked: false,
        }
    }

    fn board() -> Board {
        Board {
            footprints: vec![part("R1", 5.0, ["A", "GND"]), part("R2", 15.0, ["A", "GND"])],
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            ..Board::default()
        }
    }

    #[test]
    fn a_net_joined_by_a_track_is_one_pocket_and_an_unjoined_one_is_two() {
        let mut b = board();
        b.tracks.push(track(4.0, 14.0, 10.0, "F.Cu", "A"));
        let r = pockets(&b, &[], &[]);
        let a = r.iter().find(|x| x.net == "A").unwrap();
        assert!(!a.split(), "{a:?}");
        assert_eq!(a.pockets[0].pads, vec!["R1.1", "R2.1"]);
        assert_eq!(a.pockets[0].tracks, 1);
        let gnd = r.iter().find(|x| x.net == "GND").unwrap();
        assert_eq!(gnd.pockets.len(), 2, "{gnd:?}");
    }

    #[test]
    fn a_via_joins_layers_and_a_pour_piece_joins_pads() {
        let mut b = board();
        // A: R1.1 -> top track -> via -> bottom track -> via -> top track -> R2.1.
        b.tracks.push(track(4.0, 8.0, 10.0, "F.Cu", "A"));
        b.tracks.push(track(8.0, 12.0, 10.0, "B.Cu", "A"));
        b.tracks.push(track(12.0, 14.0, 10.0, "F.Cu", "A"));
        for x in [8.0, 12.0] {
            b.vias.push(BoardVia {
                id: format!("v{x}"),
                at: p(x, 10.0),
                diameter: n(0.6),
                drill: n(0.3),
                net: "A".into(),
                locked: false,
            });
        }
        let piece = |x0: f64, x1: f64| vec![p(x0, 8.0), p(x1, 8.0), p(x1, 12.0), p(x0, 12.0)];
        let fills = vec![ZoneFill {
            id: "z".into(),
            name: "GND".into(),
            net: "GND".into(),
            layer: "F.Cu".into(),
            pieces: vec![piece(5.5, 16.5), piece(30.0, 32.0)],
            holes: vec![],
        }];
        let r = pockets(&b, &fills, &[]);
        let a = r.iter().find(|x| x.net == "A").unwrap();
        assert!(!a.split(), "{a:?}");
        assert_eq!(a.pockets[0].vias, 2);
        let gnd = r.iter().find(|x| x.net == "GND").unwrap();
        // The pour joins both GND pads; the far piece holds nothing and is a pocket of its own.
        assert_eq!(gnd.pockets.len(), 2, "{gnd:?}");
        assert_eq!(gnd.pockets[0].pads, vec!["R1.2", "R2.2"]);
        assert_eq!(gnd.pockets[1].zone_pieces, vec!["GND / F.Cu #2"]);
    }

    #[test]
    fn a_pad_in_a_notch_at_the_edge_of_a_pour_is_reached() {
        // The pour stops 0.5 mm short of R1.2's copper (a thermal gap), with R1.2 outside its
        // outline: still joined, as KiCad's spokes join it. A piece 3 mm away is not.
        let b = board();
        let near = vec![p(6.5, 8.0), p(9.0, 8.0), p(9.0, 12.0), p(6.5, 12.0)];
        let far = vec![p(9.5, 8.0), p(12.0, 8.0), p(12.0, 12.0), p(9.5, 12.0)];
        let fills = vec![ZoneFill {
            id: "z".into(),
            name: "GND".into(),
            net: "GND".into(),
            layer: "F.Cu".into(),
            pieces: vec![near, far],
            holes: vec![],
        }];
        let r = pockets(&b, &fills, &["GND".into()]);
        let joined = r[0]
            .pockets
            .iter()
            .find(|k| k.pads.contains(&"R1.2".to_owned()))
            .unwrap();
        assert_eq!(joined.zone_pieces, vec!["GND / F.Cu #1"], "{:?}", r[0]);
        let report = crate::zones::fill_report(&b, &fills);
        assert_eq!(
            report[0].islands.len(),
            1,
            "only the far piece is an island: {report:?}"
        );
    }

    #[test]
    fn a_track_on_the_other_layer_does_not_touch_a_surface_pad() {
        let mut b = board();
        b.tracks.push(track(4.0, 14.0, 10.0, "B.Cu", "A"));
        let r = pockets(&b, &[], &["A".into()]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].pockets.len(), 3, "two pads and a stray track: {:?}", r[0]);
    }
}
