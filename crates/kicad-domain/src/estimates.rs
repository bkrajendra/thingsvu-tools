// SPDX-License-Identifier: GPL-3.0-or-later
//! Electrical and thermal estimates, first version (Phase 21): figures an engineer would
//! otherwise work out by hand from the routed board and its stackup. Each one is an estimate,
//! labelled with its method and assumptions (X10); this is not a simulator.
//!
//! - Resistance (21.1): each track is a resistor (copper resistivity at a temperature, its
//!   layer's copper thickness, its width and length); each via barrel between two copper layers
//!   is one too (plating 25 µm unless given, the drill taken as the finished hole). A net is a
//!   resistor network between its pads. Pads are taken as ideal (no resistance), and pads with the
//!   same `REF.PAD` as joined inside the part. Pours are not modelled: a path through a pour is
//!   reported as not estimated.
//! - Voltage drop (21.2): a nodal solve of the network, with the source pad at 0 V and each load
//!   drawing its current, gives the drop to each load, the current in each element, and the worst
//!   path. Meshes are solved as well as trees.
//! - Heat (21.3): I²R per element, and the temperature rise from IPC-2221 for each element's
//!   current (the same formula as the width checks, known to be conservative for most tracks).
//! - Impedance as routed (21.4): Z0 for each track's width on its layer, and the places where it
//!   steps between connected tracks (a neck-down, a layer change).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::board::{Board, BoardIssue};
use crate::geometry::Point;
use crate::impedance::{StackLayer, Stackup};
use crate::validation::Severity;

/// Annealed copper's resistivity at 20 °C, Ω·m (IACS).
pub const RHO_20C: f64 = 1.724e-8;
/// Copper's temperature coefficient of resistance, per °C.
pub const ALPHA_CU: f64 = 0.00393;
/// Via barrel plating assumed unless given, mm (IPC-2221 class 2).
pub const PLATING_MM: f64 = 0.025;
/// The copper temperature assumed unless given, °C.
pub const TEMPERATURE_C: f64 = 25.0;
/// Copper thickness assumed for a layer the stackup does not give, mm (1 oz).
const DEFAULT_COPPER_MM: f64 = 0.035;
const MIL_MM: f64 = 0.0254;

/// Copper's resistivity at `temp_c`, Ω·m.
pub fn resistivity(temp_c: f64) -> f64 {
    RHO_20C * (1.0 + ALPHA_CU * (temp_c - 20.0))
}

/// DC resistance of a track, Ω.
pub fn track_ohms(length_mm: f64, width_mm: f64, thickness_mm: f64, temp_c: f64) -> f64 {
    resistivity(temp_c) * (length_mm * 1e-3) / (width_mm * 1e-3 * thickness_mm * 1e-3)
}

/// The plated copper's cross-section in a via barrel, mm² (the drill as the finished hole).
pub fn barrel_area_mm2(drill_mm: f64, plating_mm: f64) -> f64 {
    std::f64::consts::PI * (drill_mm + plating_mm) * plating_mm
}

/// DC resistance of `length_mm` of via barrel, Ω.
pub fn via_ohms(drill_mm: f64, length_mm: f64, plating_mm: f64, temp_c: f64) -> f64 {
    resistivity(temp_c) * (length_mm * 1e-3) / (barrel_area_mm2(drill_mm, plating_mm) * 1e-6)
}

/// Temperature rise (°C) of a conductor of `area_mm2` carrying `amps`, from IPC-2221:
/// I = k · ΔT^0.44 · A^0.725 (A in mil²), k = 0.048 outside, 0.024 inside the board.
pub fn ipc2221_rise(amps: f64, area_mm2: f64, outer: bool) -> f64 {
    if amps <= 0.0 || area_mm2 <= 0.0 {
        return 0.0;
    }
    let k = if outer { 0.048 } else { 0.024 };
    let area_mil2 = area_mm2 / (MIL_MM * MIL_MM);
    (amps / (k * area_mil2.powf(0.725))).powf(1.0 / 0.44)
}

/// What the estimates assume.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Options {
    /// The copper's temperature, °C.
    pub temperature_c: f64,
    /// Via barrel plating, mm.
    pub plating_mm: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            temperature_c: TEMPERATURE_C,
            plating_mm: PLATING_MM,
        }
    }
}

/// One resistor of a net's network.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Element {
    /// `track` or `via`.
    pub kind: &'static str,
    /// The KiCad item's id (a track split where a branch meets it keeps its id for every piece).
    pub id: String,
    /// The track's layer, or the via barrel's two layers as `F.Cu-B.Cu`.
    pub layer: String,
    /// Track width or via drill, mm.
    pub width_mm: f64,
    pub length_mm: f64,
    /// Copper thickness (track) or plating (via), mm.
    pub copper_mm: f64,
    pub ohms: f64,
    /// For IPC-2221: on an outer layer (tracks) or not (vias count as inside).
    pub outer: bool,
    /// Where it starts and ends, mm.
    pub from: [f64; 2],
    pub to: [f64; 2],
}

impl Element {
    fn area_mm2(&self) -> f64 {
        if self.kind == "via" {
            barrel_area_mm2(self.width_mm, self.copper_mm)
        } else {
            self.width_mm * self.copper_mm
        }
    }
}

/// A net as a resistor network.
#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    pub net: String,
    pub nodes: usize,
    /// Each element and the two nodes it joins.
    pub edges: Vec<(usize, usize, Element)>,
    /// The node of each pad, `REF.PAD`.
    pub pads: BTreeMap<String, usize>,
    /// What the network leaves out (pours).
    pub notes: Vec<String>,
    /// Where each node is, mm.
    pub at: Vec<[f64; 2]>,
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
            let n = self.0[j];
            self.0[j] = r;
            j = n;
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

fn xy(p: Point) -> (f64, f64) {
    (p.x.0 as f64 / 1e6, p.y.0 as f64 / 1e6)
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

/// Where on segment a-b (0 to 1) the point nearest `p` is, and how far `p` is from it.
fn project(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
    };
    (t, dist(p, (a.0 + t * dx, a.1 + t * dy)))
}

/// The z of each copper layer's middle, mm from the top.
fn copper_z(stackup: &Stackup) -> BTreeMap<String, f64> {
    let mut z = 0.0;
    let mut out = BTreeMap::new();
    for l in &stackup.layers {
        match l {
            StackLayer::Copper { name, thickness_mm } => {
                out.insert(name.clone(), z + thickness_mm / 2.0);
                z += thickness_mm;
            }
            StackLayer::Dielectric { thickness_mm, .. } => z += thickness_mm,
        }
    }
    out
}

/// A point of the network on one layer before points that touch are joined.
struct Slot {
    layer: String,
    at: (f64, f64),
}

/// Builds a net's resistor network from its tracks, vias, and pads (21.1).
pub fn network(board: &Board, net: &str, stackup: &Stackup, opts: &Options) -> Network {
    let copper: Vec<String> = if board.copper_layers.is_empty() {
        stackup.copper_layers().iter().map(|s| s.to_string()).collect()
    } else {
        board.copper_layers.clone()
    };
    let outer = |l: &str| copper.first().is_some_and(|f| f == l) || copper.last().is_some_and(|f| f == l);
    let thickness = |l: &str| stackup.copper_thickness_mm(l).unwrap_or(DEFAULT_COPPER_MM);
    let z = copper_z(stackup);
    let board_mm = stackup.thickness_mm();
    let mut notes = Vec::new();
    let mut slots: Vec<Slot> = Vec::new();
    let mut joins: Vec<(usize, usize)> = Vec::new();
    let mut edges: Vec<(usize, usize, Element)> = Vec::new();

    // Pads: one slot per copper layer they are on.
    struct PadSlots {
        name: String,
        min: (f64, f64),
        max: (f64, f64),
        slots: Vec<usize>,
    }
    let mut pads: Vec<PadSlots> = Vec::new();
    for f in &board.footprints {
        for p in f.pads.iter().filter(|p| p.net == net) {
            let through = p.kind == "thru_hole";
            let layers: Vec<String> = if through {
                copper.clone()
            } else {
                copper.iter().filter(|l| p.on_layer(l)).cloned().collect()
            };
            let at = xy(p.at);
            let (min, max) = match p.copper() {
                Some(r) => (xy(r.min), xy(r.max)),
                None => (at, at),
            };
            let mut ids = Vec::new();
            for l in layers {
                ids.push(slots.len());
                slots.push(Slot { layer: l, at });
            }
            for w in ids.windows(2) {
                joins.push((w[0], w[1]));
            }
            pads.push(PadSlots {
                name: format!("{}.{}", f.reference, p.number),
                min,
                max,
                slots: ids,
            });
        }
    }
    // Pads with the same REF.PAD are joined inside the part.
    for i in 0..pads.len() {
        for j in i + 1..pads.len() {
            if pads[i].name == pads[j].name {
                if let (Some(&a), Some(&b)) = (pads[i].slots.first(), pads[j].slots.first()) {
                    joins.push((a, b));
                }
            }
        }
    }

    // Vias: a slot per copper layer, a barrel resistor between neighbouring layers.
    struct ViaSlots {
        at: (f64, f64),
        radius: f64,
        slots: Vec<usize>,
    }
    let mut vias: Vec<ViaSlots> = Vec::new();
    for v in board.vias.iter().filter(|v| v.net == net) {
        let at = xy(v.at);
        let ids: Vec<usize> = copper
            .iter()
            .map(|l| {
                slots.push(Slot { layer: l.clone(), at });
                slots.len() - 1
            })
            .collect();
        let drill = v.drill.to_mm();
        for (k, w) in ids.windows(2).enumerate() {
            let (la, lb) = (&copper[k], &copper[k + 1]);
            let length = match (z.get(la), z.get(lb)) {
                (Some(a), Some(b)) => (b - a).abs(),
                _ => board_mm / (copper.len().max(2) - 1) as f64,
            };
            edges.push((
                w[0],
                w[1],
                Element {
                    kind: "via",
                    id: v.id.clone(),
                    layer: format!("{la}-{lb}"),
                    width_mm: drill,
                    length_mm: length,
                    copper_mm: opts.plating_mm,
                    ohms: via_ohms(drill, length, opts.plating_mm, opts.temperature_c),
                    outer: false,
                    from: [at.0, at.1],
                    to: [at.0, at.1],
                },
            ));
        }
        vias.push(ViaSlots {
            at,
            radius: v.diameter.to_mm() / 2.0,
            slots: ids,
        });
    }

    // Tracks, split where another track's end or a via meets their side.
    let tracks: Vec<_> = board.tracks.iter().filter(|t| t.net == net).collect();
    let mut ends: Vec<(usize, usize)> = Vec::new();
    for t in &tracks {
        let (a, b) = (xy(t.start), xy(t.end));
        let half = t.width.to_mm() / 2.0;
        let mut cuts: Vec<f64> = Vec::new();
        let total = dist(a, b);
        let mut cut_at = |p: (f64, f64), reach: f64| {
            let (u, d) = project(p, a, b);
            if d <= reach && u * total > half && (1.0 - u) * total > half {
                cuts.push(u);
            }
        };
        for o in tracks.iter().filter(|o| o.layer == t.layer && o.id != t.id) {
            cut_at(xy(o.start), half.max(o.width.to_mm() / 2.0));
            cut_at(xy(o.end), half.max(o.width.to_mm() / 2.0));
        }
        for v in &vias {
            cut_at(v.at, half.max(v.radius));
        }
        cuts.sort_by(|x, y| x.total_cmp(y));
        cuts.dedup_by(|x, y| (*x - *y).abs() * total < 1e-6);
        let mut points = vec![a];
        points.extend(cuts.iter().map(|u| (a.0 + u * (b.0 - a.0), a.1 + u * (b.1 - a.1))));
        points.push(b);
        let width = t.width.to_mm();
        let cu = thickness(&t.layer);
        let mut prev = slots.len();
        slots.push(Slot {
            layer: t.layer.clone(),
            at: points[0],
        });
        let first = prev;
        for w in points.windows(2) {
            let next = slots.len();
            slots.push(Slot {
                layer: t.layer.clone(),
                at: w[1],
            });
            let length = dist(w[0], w[1]);
            if length < 1e-6 {
                joins.push((prev, next));
            } else {
                edges.push((
                    prev,
                    next,
                    Element {
                        kind: "track",
                        id: t.id.clone(),
                        layer: t.layer.clone(),
                        width_mm: width,
                        length_mm: length,
                        copper_mm: cu,
                        ohms: track_ohms(length, width, cu, opts.temperature_c),
                        outer: outer(&t.layer),
                        from: [w[0].0, w[0].1],
                        to: [w[1].0, w[1].1],
                    },
                ));
            }
            prev = next;
        }
        ends.push((first, prev));
        // Every point of the track (ends and cuts) is checked for what it touches below.
    }

    // Join points that touch: on one layer, within a track's half width, a via's pad, or a pad.
    let track_half: BTreeMap<usize, f64> = {
        let mut m = BTreeMap::new();
        for (t, (first, last)) in tracks.iter().zip(&ends) {
            for s in *first..=*last {
                m.insert(s, t.width.to_mm() / 2.0);
            }
        }
        m
    };
    let track_slots: Vec<usize> = track_half.keys().copied().collect();
    for (x, &i) in track_slots.iter().enumerate() {
        for &j in &track_slots[x + 1..] {
            if slots[i].layer == slots[j].layer
                && dist(slots[i].at, slots[j].at) <= track_half[&i].max(track_half[&j]) + 1e-6
            {
                joins.push((i, j));
            }
        }
        for v in &vias {
            if dist(slots[i].at, v.at) <= v.radius.max(track_half[&i]) + 1e-6 {
                if let Some(&s) = v.slots.iter().find(|&&s| slots[s].layer == slots[i].layer) {
                    joins.push((i, s));
                }
            }
        }
        for p in &pads {
            let (px, py) = slots[i].at;
            let g = track_half[&i].min(0.05);
            if px >= p.min.0 - g && px <= p.max.0 + g && py >= p.min.1 - g && py <= p.max.1 + g {
                if let Some(&s) = p.slots.iter().find(|&&s| slots[s].layer == slots[i].layer) {
                    joins.push((i, s));
                }
            }
        }
    }
    // A via in a pad.
    for v in &vias {
        for p in &pads {
            if v.at.0 >= p.min.0 && v.at.0 <= p.max.0 && v.at.1 >= p.min.1 && v.at.1 <= p.max.1 {
                for &ps in &p.slots {
                    if let Some(&vs) = v.slots.iter().find(|&&s| slots[s].layer == slots[ps].layer) {
                        joins.push((ps, vs));
                    }
                }
            }
        }
    }

    let mut sets = Sets((0..slots.len()).collect());
    for (a, b) in joins {
        sets.join(a, b);
    }
    let mut index: BTreeMap<usize, usize> = BTreeMap::new();
    let mut at = Vec::new();
    for i in 0..slots.len() {
        let r = sets.find(i);
        if let std::collections::btree_map::Entry::Vacant(e) = index.entry(r) {
            e.insert(at.len());
            at.push([slots[r].at.0, slots[r].at.1]);
        }
    }
    let node = |i: usize, sets: &mut Sets| index[&sets.find(i)];
    let edges: Vec<(usize, usize, Element)> = edges
        .into_iter()
        .filter_map(|(a, b, e)| {
            let (na, nb) = (node(a, &mut sets), node(b, &mut sets));
            (na != nb).then_some((na, nb, e))
        })
        .collect();
    let mut pad_nodes = BTreeMap::new();
    for p in &pads {
        if let Some(&s) = p.slots.first() {
            pad_nodes.insert(p.name.clone(), node(s, &mut sets));
        }
    }
    let zones: Vec<String> = board
        .zones
        .iter()
        .filter(|z| z.net == net)
        .map(|z| {
            format!(
                "{} on {}",
                if z.name.is_empty() { "a pour" } else { &z.name },
                z.layers.join(", ")
            )
        })
        .collect();
    if !zones.is_empty() {
        notes.push(format!(
            "the net has pours ({}): current through a pour is not modelled, so a pad reached only through a pour is not estimated",
            zones.join("; ")
        ));
    }
    Network {
        net: net.to_owned(),
        nodes: at.len(),
        edges,
        pads: pad_nodes,
        notes,
        at,
    }
}

/// Solves `a · x = b` by Gaussian elimination with partial pivoting; none when singular.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for c in 0..n {
        let p = (c..n).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[p][c].abs() < 1e-18 {
            return None;
        }
        a.swap(c, p);
        b.swap(c, p);
        for r in c + 1..n {
            let f = a[r][c] / a[c][c];
            if f != 0.0 {
                let (top, bottom) = a.split_at_mut(r);
                for (x, y) in bottom[0][c..n].iter_mut().zip(&top[c][c..n]) {
                    *x -= f * y;
                }
                b[r] -= f * b[c];
            }
        }
    }
    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let s: f64 = (r + 1..n).map(|k| a[r][k] * x[k]).sum();
        x[r] = (b[r] - s) / a[r][r];
    }
    Some(x)
}

/// One element's share of a rail's current.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ElementLoad {
    #[serde(flatten)]
    pub element: Element,
    pub amps: f64,
    /// The voltage across it, mV.
    pub drop_mv: f64,
    /// I²R, W.
    pub watts: f64,
    /// IPC-2221 temperature rise for its current, °C.
    pub rise_c: f64,
}

/// The drop from the source to one load.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoadDrop {
    pub pad: String,
    pub amps: f64,
    /// None when the load is not reached by the source's tracks.
    pub drop_mv: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The path from the source to the load with the largest drop.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorstPath {
    pub pad: String,
    pub drop_mv: f64,
    pub length_mm: f64,
    pub ohms: f64,
    /// The elements on it, from the source: `track <id> on <layer>` or `via <id>`.
    pub elements: Vec<String>,
}

/// A rail to estimate: its source, its loads and their currents.
#[derive(Debug, Clone, PartialEq)]
pub struct RailSpec {
    pub net: String,
    /// The current when no load gives one (the whole rail's).
    pub amps: f64,
    pub source: Option<String>,
    /// Loads (`REF.PAD`) and their current; None shares `amps` equally among the loads not given.
    pub loads: Vec<(String, Option<f64>)>,
    pub max_drop_mv: Option<f64>,
    pub max_rise_c: f64,
}

/// What a rail's estimate gives (21.2, 21.3).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RailEstimate {
    pub net: String,
    pub amps: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// `nodal` (a solve from the source to the loads) or `full_current` (no source and loads:
    /// every element taken to carry the whole current, the worst case for heat).
    pub method: &'static str,
    pub loads: Vec<LoadDrop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst: Option<WorstPath>,
    /// The element that runs hottest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hottest: Option<ElementLoad>,
    /// All the rail's copper: track and via count, length, resistance end to end not implied.
    pub tracks: usize,
    pub vias: usize,
    pub track_length_mm: f64,
    /// Sum of I²R over the elements, W.
    pub watts: f64,
    /// Every element with its current, heaviest first (when asked).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub elements: Vec<ElementLoad>,
    pub max_rise_c: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_drop_mv: Option<f64>,
    pub notes: Vec<String>,
}

fn element_load(e: &Element, amps: f64) -> ElementLoad {
    let amps = amps.abs();
    ElementLoad {
        element: e.clone(),
        amps,
        drop_mv: amps * e.ohms * 1e3,
        watts: amps * amps * e.ohms,
        rise_c: ipc2221_rise(amps, e.area_mm2(), e.outer),
    }
}

fn describe(e: &Element) -> String {
    if e.kind == "via" {
        format!("via {} ({})", e.id, e.layer)
    } else {
        format!("track {} on {}", e.id, e.layer)
    }
}

/// The drop to each load and the heat in each element of a rail (21.2, 21.3). Errors name a
/// source or load pad that is not on the net.
pub fn rail(net: &Network, spec: &RailSpec) -> Result<RailEstimate, String> {
    let tracks: BTreeSet<&str> = net
        .edges
        .iter()
        .filter(|e| e.2.kind == "track")
        .map(|e| e.2.id.as_str())
        .collect();
    let vias: BTreeSet<&str> = net
        .edges
        .iter()
        .filter(|e| e.2.kind == "via")
        .map(|e| e.2.id.as_str())
        .collect();
    let length: f64 = net
        .edges
        .iter()
        .filter(|e| e.2.kind == "track")
        .map(|e| e.2.length_mm)
        .sum();
    let mut notes = net.notes.clone();
    for p in spec.source.iter().chain(spec.loads.iter().map(|(p, _)| p)) {
        if !net.pads.contains_key(p) {
            return Err(format!(
                "{p} is not a pad of {} (pads are REF.PAD: {})",
                spec.net,
                net.pads.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    let given: f64 = spec.loads.iter().filter_map(|(_, a)| *a).sum();
    let open = spec.loads.iter().filter(|(_, a)| a.is_none()).count();
    let share = if open > 0 {
        ((spec.amps - given).max(0.0)) / open as f64
    } else {
        0.0
    };
    let loads: Vec<(String, f64)> = spec
        .loads
        .iter()
        .map(|(p, a)| (p.clone(), a.unwrap_or(share)))
        .collect();
    let total = if spec.loads.is_empty() {
        spec.amps
    } else {
        loads.iter().map(|l| l.1).sum()
    };

    let (Some(source), false) = (&spec.source, loads.is_empty()) else {
        // No source and loads: every element carries the whole current (the worst case).
        notes.push(
            "no source and loads: every element is taken to carry the whole current (the worst case for heat); give source and loads for the drop"
                .into(),
        );
        let mut all: Vec<ElementLoad> = net.edges.iter().map(|e| element_load(&e.2, total)).collect();
        all.sort_by(|a, b| b.rise_c.total_cmp(&a.rise_c));
        return Ok(RailEstimate {
            net: spec.net.clone(),
            amps: total,
            source: spec.source.clone(),
            method: "full_current",
            loads: Vec::new(),
            worst: None,
            hottest: all.first().cloned(),
            tracks: tracks.len(),
            vias: vias.len(),
            track_length_mm: length,
            watts: all.iter().map(|e| e.watts).sum(),
            elements: all,
            max_rise_c: spec.max_rise_c,
            max_drop_mv: spec.max_drop_mv,
            notes,
        });
    };

    // The source's part of the network.
    let s = net.pads[source];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); net.nodes];
    for (k, (a, b, _)) in net.edges.iter().enumerate() {
        adj[*a].push(k);
        adj[*b].push(k);
    }
    let mut reached = vec![false; net.nodes];
    reached[s] = true;
    let mut stack = vec![s];
    while let Some(u) = stack.pop() {
        for &k in &adj[u] {
            let (a, b, _) = &net.edges[k];
            let v = if *a == u { *b } else { *a };
            if !reached[v] {
                reached[v] = true;
                stack.push(v);
            }
        }
    }
    let unknowns: Vec<usize> = (0..net.nodes).filter(|&i| reached[i] && i != s).collect();
    let col: BTreeMap<usize, usize> = unknowns.iter().enumerate().map(|(k, &i)| (i, k)).collect();
    let n = unknowns.len();
    let mut g = vec![vec![0.0; n]; n];
    let mut inj = vec![0.0; n];
    for (a, b, e) in &net.edges {
        if !reached[*a] {
            continue;
        }
        let c = 1.0 / e.ohms;
        match (col.get(a), col.get(b)) {
            (Some(&i), Some(&j)) => {
                g[i][i] += c;
                g[j][j] += c;
                g[i][j] -= c;
                g[j][i] -= c;
            }
            (Some(&i), None) | (None, Some(&i)) => g[i][i] += c,
            (None, None) => {}
        }
    }
    let mut load_out = Vec::new();
    let mut unreached = Vec::new();
    for (p, amps) in &loads {
        let node = net.pads[p];
        if node == s {
            load_out.push(LoadDrop {
                pad: p.clone(),
                amps: *amps,
                drop_mv: Some(0.0),
                note: Some("on the source's own copper".into()),
            });
        } else if let Some(&i) = col.get(&node) {
            inj[i] -= amps;
            load_out.push(LoadDrop {
                pad: p.clone(),
                amps: *amps,
                drop_mv: None,
                note: None,
            });
        } else {
            unreached.push(p.clone());
            load_out.push(LoadDrop {
                pad: p.clone(),
                amps: *amps,
                drop_mv: None,
                note: Some(if net.notes.is_empty() {
                    "not connected to the source by tracks: not estimated".into()
                } else {
                    "not connected to the source by tracks (through a pour, or not routed): not estimated".into()
                }),
            });
        }
    }
    let v = if n == 0 { Some(Vec::new()) } else { solve(g, inj) };
    let Some(v) = v else {
        return Err(format!("{}: the network could not be solved", spec.net));
    };
    let volt = |i: usize| {
        if i == s {
            0.0
        } else {
            col.get(&i).map(|&k| v[k]).unwrap_or(0.0)
        }
    };
    for l in load_out.iter_mut().filter(|l| l.note.is_none()) {
        l.drop_mv = Some(-volt(net.pads[&l.pad]) * 1e3);
    }
    let currents: Vec<f64> = net
        .edges
        .iter()
        .map(|(a, b, e)| {
            if reached[*a] {
                (volt(*a) - volt(*b)) / e.ohms
            } else {
                0.0
            }
        })
        .collect();
    let mut all: Vec<ElementLoad> = net
        .edges
        .iter()
        .zip(&currents)
        .map(|((_, _, e), i)| element_load(e, *i))
        .collect();
    // The worst path: from the load with the largest drop, back along the current to the source.
    let worst_load = load_out
        .iter()
        .filter_map(|l| l.drop_mv.map(|d| (l, d)))
        .max_by(|a, b| a.1.total_cmp(&b.1));
    let worst = worst_load.map(|(l, d)| {
        let mut u = net.pads[&l.pad];
        let mut path = Vec::new();
        let mut seen = BTreeSet::new();
        while u != s && seen.insert(u) {
            // The element bringing the most current into u.
            let best = adj[u]
                .iter()
                .filter_map(|&k| {
                    let (a, b, _) = &net.edges[k];
                    let into = if *b == u { currents[k] } else { -currents[k] };
                    let from = if *b == u { *a } else { *b };
                    (into > 0.0).then_some((k, from, into))
                })
                .max_by(|x, y| x.2.total_cmp(&y.2));
            let Some((k, from, _)) = best else { break };
            path.push(k);
            u = from;
        }
        path.reverse();
        WorstPath {
            pad: l.pad.clone(),
            drop_mv: d,
            length_mm: path
                .iter()
                .filter(|&&k| net.edges[k].2.kind == "track")
                .map(|&k| net.edges[k].2.length_mm)
                .sum(),
            ohms: path.iter().map(|&k| net.edges[k].2.ohms).sum(),
            elements: path.iter().map(|&k| describe(&net.edges[k].2)).collect(),
        }
    });
    if !unreached.is_empty() {
        notes.push(format!("not reached from {source} by tracks: {}", unreached.join(", ")));
    }
    all.sort_by(|a, b| b.rise_c.total_cmp(&a.rise_c));
    Ok(RailEstimate {
        net: spec.net.clone(),
        amps: total,
        source: Some(source.clone()),
        method: "nodal",
        loads: load_out,
        worst,
        hottest: all.first().cloned(),
        tracks: tracks.len(),
        vias: vias.len(),
        track_length_mm: length,
        watts: all.iter().map(|e| e.watts).sum(),
        elements: all,
        max_rise_c: spec.max_rise_c,
        max_drop_mv: spec.max_drop_mv,
        notes,
    })
}

/// One track's impedance as routed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoutedSegment {
    pub id: String,
    pub layer: String,
    pub width_mm: f64,
    pub length_mm: f64,
    pub z_ohm: f64,
}

/// Where the impedance changes between connected tracks.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImpedanceStep {
    /// `width` (a neck-down or widening on one layer) or `layer_change` (through a via).
    pub kind: &'static str,
    pub x_mm: f64,
    pub y_mm: f64,
    pub from_ohm: f64,
    pub to_ohm: f64,
    pub from: String,
    pub to: String,
}

/// A controlled net's impedance as routed (21.4).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoutedImpedance {
    pub net: String,
    pub class: String,
    /// `single_ended` or `differential` (with the gap used).
    pub mode: &'static str,
    pub target_ohm: f64,
    pub tolerance_pct: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap_mm: Option<f64>,
    /// Each distinct (layer, width) run: its total length and impedance.
    pub runs: Vec<RoutedSegment>,
    pub min_ohm: Option<f64>,
    pub max_ohm: Option<f64>,
    pub steps: Vec<ImpedanceStep>,
}

/// The impedance of each of a net's tracks, and where it steps by more than `step_ohm` (21.4).
/// `gap_mm` makes it differential (a pair's measured or designed gap).
pub fn routed_impedance(
    net: &Network,
    stackup: &Stackup,
    class: &str,
    target_ohm: f64,
    tolerance_pct: f64,
    gap_mm: Option<f64>,
    step_ohm: f64,
) -> RoutedImpedance {
    let z_of = |layer: &str, w: f64| -> Option<f64> {
        let g = stackup.geometry(layer)?;
        let r = g.line(w, gap_mm);
        Some(if gap_mm.is_some() {
            r.zdiff.unwrap_or(r.z0)
        } else {
            r.z0
        })
    };
    // Runs by layer and width.
    let mut runs: BTreeMap<(String, i64), RoutedSegment> = BTreeMap::new();
    let mut zs: Vec<Option<f64>> = Vec::new();
    for (_, _, e) in &net.edges {
        if e.kind != "track" {
            zs.push(None);
            continue;
        }
        let z = z_of(&e.layer, e.width_mm);
        zs.push(z);
        let Some(z) = z else { continue };
        let r = runs
            .entry((e.layer.clone(), (e.width_mm * 1e4).round() as i64))
            .or_insert(RoutedSegment {
                id: e.id.clone(),
                layer: e.layer.clone(),
                width_mm: e.width_mm,
                length_mm: 0.0,
                z_ohm: z,
            });
        r.length_mm += e.length_mm;
    }
    // Nodes joined through vias count as one place for steps.
    let mut sets = Sets((0..net.nodes).collect());
    for (a, b, e) in &net.edges {
        if e.kind == "via" {
            sets.join(*a, *b);
        }
    }
    let mut at_place: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (k, (a, b, e)) in net.edges.iter().enumerate() {
        if e.kind == "track" && zs[k].is_some() {
            at_place.entry(sets.find(*a)).or_default().push(k);
            at_place.entry(sets.find(*b)).or_default().push(k);
        }
    }
    let mut steps = Vec::new();
    let mut seen = BTreeSet::new();
    for (place, ks) in &at_place {
        for (x, &i) in ks.iter().enumerate() {
            for &j in &ks[x + 1..] {
                let (zi, zj) = (zs[i].unwrap_or(0.0), zs[j].unwrap_or(0.0));
                let (ei, ej) = (&net.edges[i].2, &net.edges[j].2);
                if (zi - zj).abs() <= step_ohm {
                    continue;
                }
                let key = (
                    *place,
                    ei.layer.clone(),
                    (ei.width_mm * 1e4).round() as i64,
                    ej.layer.clone(),
                    (ej.width_mm * 1e4).round() as i64,
                );
                if !seen.insert(key) {
                    continue;
                }
                let p = net.at[*place];
                // The node of the place on the first track's side gives where it is.
                let shared = [net.edges[i].0, net.edges[i].1]
                    .into_iter()
                    .find(|n| sets.find(*n) == *place)
                    .map(|n| net.at[n])
                    .unwrap_or(p);
                steps.push(ImpedanceStep {
                    kind: if ei.layer == ej.layer { "width" } else { "layer_change" },
                    x_mm: (shared[0] * 1000.0).round() / 1000.0,
                    y_mm: (shared[1] * 1000.0).round() / 1000.0,
                    from_ohm: (zi * 10.0).round() / 10.0,
                    to_ohm: (zj * 10.0).round() / 10.0,
                    from: format!("{} mm on {}", (ei.width_mm * 1000.0).round() / 1000.0, ei.layer),
                    to: format!("{} mm on {}", (ej.width_mm * 1000.0).round() / 1000.0, ej.layer),
                });
            }
        }
    }
    let runs: Vec<RoutedSegment> = runs.into_values().collect();
    let min = runs.iter().map(|r| r.z_ohm).reduce(f64::min);
    let max = runs.iter().map(|r| r.z_ohm).reduce(f64::max);
    RoutedImpedance {
        net: net.net.clone(),
        class: class.to_owned(),
        mode: if gap_mm.is_some() {
            "differential"
        } else {
            "single_ended"
        },
        target_ohm,
        tolerance_pct,
        gap_mm,
        runs,
        min_ohm: min,
        max_ohm: max,
        steps,
    }
}

/// Findings from estimates (21.5): `DROP_TOO_HIGH`, `TRACK_HOT`, `IMPEDANCE_STEP`.
pub fn findings(rails: &[RailEstimate], impedances: &[RoutedImpedance]) -> Vec<BoardIssue> {
    let mut out = Vec::new();
    for r in rails {
        if let (Some(max), Some(w)) = (r.max_drop_mv, &r.worst) {
            if w.drop_mv > max + 1e-9 {
                out.push(BoardIssue {
                    code: "DROP_TOO_HIGH",
                    severity: Severity::Warning,
                    message: format!(
                        "{}: about {:.1} mV is lost from {} to {} at {:.2} A, more than the {max} mV allowed (estimate: DC, tracks only)",
                        r.net,
                        w.drop_mv,
                        r.source.as_deref().unwrap_or("the source"),
                        w.pad,
                        r.amps
                    ),
                    references: vec![r.net.clone(), w.pad.clone()],
                });
            }
        }
        let hot: Vec<&ElementLoad> = r.elements.iter().filter(|e| e.rise_c > r.max_rise_c + 1e-9).collect();
        if let Some(h) = hot.first() {
            out.push(BoardIssue {
                code: "TRACK_HOT",
                severity: Severity::Warning,
                message: format!(
                    "{}: {} element(s) rise more than {} °C; the hottest, {} ({} mm), about {:.1} °C at {:.2} A (IPC-2221 estimate)",
                    r.net,
                    hot.len(),
                    r.max_rise_c,
                    describe(&h.element),
                    (h.element.width_mm * 1000.0).round() / 1000.0,
                    h.rise_c,
                    h.amps
                ),
                references: vec![r.net.clone(), h.element.id.clone()],
            });
        }
    }
    for z in impedances {
        let band = z.target_ohm * z.tolerance_pct / 100.0;
        let big: Vec<&ImpedanceStep> = z
            .steps
            .iter()
            .filter(|s| (s.from_ohm - s.to_ohm).abs() > band)
            .collect();
        if let Some(s) = big.first() {
            out.push(BoardIssue {
                code: "IMPEDANCE_STEP",
                severity: Severity::Warning,
                message: format!(
                    "{} ({}): the impedance steps from {} Ω ({}) to {} Ω ({}) at ({}, {}) mm, more than the {}% band of {} Ω{}",
                    z.net,
                    z.class,
                    s.from_ohm,
                    s.from,
                    s.to_ohm,
                    s.to,
                    s.x_mm,
                    s.y_mm,
                    z.tolerance_pct,
                    z.target_ohm,
                    if big.len() > 1 { format!("; {} such steps", big.len()) } else { String::new() }
                ),
                references: vec![z.net.clone()],
            });
        }
    }
    out
}

/// The method and assumptions every estimate carries (X10).
pub fn method(opts: &Options) -> serde_json::Value {
    serde_json::json!({
        "resistance": format!(
            "R = ρ·L/A, copper ρ = {RHO_20C:e} Ω·m at 20 °C, α = {ALPHA_CU}/°C, at {} °C; track A = width × the layer's copper thickness; via barrel A = π·(drill + plating)·plating, plating {} mm, the drill taken as the finished hole, length between the layers' copper",
            opts.temperature_c, opts.plating_mm
        ),
        "drop": "a nodal solve of the net's tracks and vias with the source pad at 0 V and each load drawing its current; pads are ideal, pads with the same REF.PAD are joined inside the part",
        "heat": "I²R per element; temperature rise from IPC-2221, I = k·ΔT^0.44·A^0.725 (A in mil², k 0.048 outer, 0.024 inner and vias): conservative for most tracks (IPC-2152 gives less rise), and it ignores pours, planes, and parts nearby",
        "impedance": "Z0 of each track's width on its layer from the stackup (the pcb_impedance formulas, about ±10%, solder mask not counted)",
        "not_modelled": "pours and planes, AC effects (skin depth, inductance), part heat, contact and solder resistance; see the 21b plan",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardFootprint, BoardPad, BoardTrack, BoardVia};
    use crate::geometry::Nm;

    fn p(x: f64, y: f64) -> Point {
        Point::new(Nm((x * 1e6) as i64), Nm((y * 1e6) as i64))
    }

    fn track(id: &str, a: (f64, f64), b: (f64, f64), w: f64, layer: &str) -> BoardTrack {
        BoardTrack {
            id: id.into(),
            start: p(a.0, a.1),
            end: p(b.0, b.1),
            width: Nm((w * 1e6) as i64),
            layer: layer.into(),
            net: "+3V3".into(),
            locked: false,
        }
    }

    fn part(reference: &str, at: (f64, f64)) -> BoardFootprint {
        BoardFootprint {
            id: reference.into(),
            reference: reference.into(),
            value: String::new(),
            lib_id: String::new(),
            layer: "F.Cu".into(),
            position: p(at.0, at.1),
            rotation_deg: 0.0,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads: vec![BoardPad {
                number: "1".into(),
                kind: "smd".into(),
                at: p(at.0, at.1),
                net: "+3V3".into(),
                size: Some((Nm(1_000_000), Nm(1_000_000))),
                angle_deg: 0.0,
                layers: vec!["F.Cu".into()],
                ..Default::default()
            }],
            courtyard: None,
            courtyard_local: None,
        }
    }

    fn board(parts: Vec<BoardFootprint>, tracks: Vec<BoardTrack>, vias: Vec<BoardVia>) -> Board {
        Board {
            footprints: parts,
            tracks,
            vias,
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            nets: vec!["+3V3".into()],
            ..Board::default()
        }
    }

    fn spec(source: &str, loads: &[(&str, f64)]) -> RailSpec {
        RailSpec {
            net: "+3V3".into(),
            amps: loads.iter().map(|l| l.1).sum(),
            source: Some(source.into()),
            loads: loads.iter().map(|(p, a)| (p.to_string(), Some(*a))).collect(),
            max_drop_mv: None,
            max_rise_c: 10.0,
        }
    }

    fn close(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= b.abs() * rel
    }

    #[test]
    fn a_ten_mm_track_is_about_twenty_milliohms() {
        // 1.724e-8 · (1 + 0.00393 · 5) · 0.01 m / (0.25e-3 m · 35e-6 m) = 20.09 mΩ.
        let r = track_ohms(10.0, 0.25, 0.035, 25.0);
        assert!(close(r, 0.02009, 0.002), "{r}");
        // Hotter copper is more resistive: +39.3% at 120 °C.
        assert!(close(
            track_ohms(10.0, 0.25, 0.035, 120.0) / track_ohms(10.0, 0.25, 0.035, 20.0),
            1.393,
            1e-6
        ));
    }

    #[test]
    fn a_via_barrel_by_hand() {
        // 0.3 mm drill, 25 µm plating, 1.545 mm: A = π · 0.325 · 0.025 = 0.02553 mm²;
        // R = 1.7579e-8 · 1.545e-3 / 2.553e-8 = 1.064 mΩ.
        let r = via_ohms(0.3, 1.545, 0.025, 25.0);
        assert!(close(r, 0.001064, 0.005), "{r}");
    }

    #[test]
    fn the_rise_inverts_the_width_rule() {
        for (amps, rise, outer) in [(1.0, 10.0, true), (2.0, 20.0, false), (0.5, 5.0, true)] {
            let w = crate::layout_checks::width_for_current(amps, rise, 0.035, outer);
            assert!(close(ipc2221_rise(amps, w * 0.035, outer), rise, 1e-6));
        }
        // 1 A in 0.25 mm of 1 oz outside: A = 9.843 · 1.378 = 13.56 mil², ΔT ≈ 13.5 °C.
        assert!(close(ipc2221_rise(1.0, 0.25 * 0.035, true), 13.5, 0.01));
    }

    #[test]
    fn a_tee_by_hand() {
        // S at 0, a 10 mm trunk to a tee at 10, 10 mm on to A and 10 mm down to B; 1 A to each.
        let b = board(
            vec![
                part("U1", (0.0, 0.0)),
                part("C1", (20.0, 0.0)),
                part("C2", (10.0, 10.0)),
            ],
            vec![
                track("t1", (0.0, 0.0), (10.0, 0.0), 0.25, "F.Cu"),
                track("t2", (10.0, 0.0), (20.0, 0.0), 0.25, "F.Cu"),
                track("t3", (10.0, 0.0), (10.0, 10.0), 0.25, "F.Cu"),
            ],
            vec![],
        );
        let net = network(&b, "+3V3", &Stackup::default_two_layer(), &Options::default());
        let r = track_ohms(10.0, 0.25, 0.035, 25.0);
        let e = rail(&net, &spec("U1.1", &[("C1.1", 1.0), ("C2.1", 1.0)])).unwrap();
        // 2 A through the trunk, 1 A through each branch: 3r to each load.
        for l in &e.loads {
            assert!(close(l.drop_mv.unwrap(), 3.0 * r * 1e3, 1e-6), "{l:?}");
        }
        assert_eq!(e.method, "nodal");
        assert!(close(e.hottest.as_ref().unwrap().amps, 2.0, 1e-9));
        assert_eq!(e.hottest.as_ref().unwrap().element.id, "t1");
        assert!(close(e.watts, (4.0 + 1.0 + 1.0) * r, 1e-6));
        let w = e.worst.unwrap();
        assert_eq!(w.elements.len(), 2);
        assert!(w.elements[0].contains("t1"));
        assert!(close(w.length_mm, 20.0, 1e-9));
    }

    #[test]
    fn a_branch_ending_on_a_track_side_splits_it() {
        // The branch to C2 ends on the middle of one 20 mm track from U1 to C1.
        let b = board(
            vec![
                part("U1", (0.0, 0.0)),
                part("C1", (20.0, 0.0)),
                part("C2", (10.0, 10.0)),
            ],
            vec![
                track("t1", (0.0, 0.0), (20.0, 0.0), 0.25, "F.Cu"),
                track("t3", (10.0, 10.0), (10.0, 0.0), 0.25, "F.Cu"),
            ],
            vec![],
        );
        let net = network(&b, "+3V3", &Stackup::default_two_layer(), &Options::default());
        let r = track_ohms(10.0, 0.25, 0.035, 25.0);
        let e = rail(&net, &spec("U1.1", &[("C1.1", 1.0), ("C2.1", 1.0)])).unwrap();
        for l in &e.loads {
            assert!(close(l.drop_mv.unwrap(), 3.0 * r * 1e3, 1e-6), "{l:?}");
        }
    }

    #[test]
    fn a_mesh_shares_the_current() {
        // Two paths from U1 to C1: straight (10 mm) and around a square (30 mm).
        let b = board(
            vec![part("U1", (0.0, 0.0)), part("C1", (10.0, 0.0))],
            vec![
                track("a", (0.0, 0.0), (10.0, 0.0), 0.25, "F.Cu"),
                track("b1", (0.0, 0.0), (0.0, 10.0), 0.25, "F.Cu"),
                track("b2", (0.0, 10.0), (10.0, 10.0), 0.25, "F.Cu"),
                track("b3", (10.0, 10.0), (10.0, 0.0), 0.25, "F.Cu"),
            ],
            vec![],
        );
        let net = network(&b, "+3V3", &Stackup::default_two_layer(), &Options::default());
        let r = track_ohms(10.0, 0.25, 0.035, 25.0);
        let e = rail(&net, &spec("U1.1", &[("C1.1", 1.0)])).unwrap();
        // r ∥ 3r = 0.75 r; 3/4 of the current takes the short path.
        assert!(close(e.loads[0].drop_mv.unwrap(), 0.75 * r * 1e3, 1e-6));
        let a = e.elements.iter().find(|x| x.element.id == "a").unwrap();
        assert!(close(a.amps, 0.75, 1e-6));
    }

    #[test]
    fn a_via_is_in_the_path() {
        // F.Cu to a via at 10, then B.Cu to a through-hole pad at 20.
        let mut c1 = part("J1", (20.0, 0.0));
        c1.pads[0].kind = "thru_hole".into();
        c1.pads[0].layers = vec!["*.Cu".into()];
        let b = board(
            vec![part("U1", (0.0, 0.0)), c1],
            vec![
                track("f", (0.0, 0.0), (10.0, 0.0), 0.25, "F.Cu"),
                track("k", (10.0, 0.0), (20.0, 0.0), 0.25, "B.Cu"),
            ],
            vec![BoardVia {
                id: "v1".into(),
                at: p(10.0, 0.0),
                diameter: Nm(600_000),
                drill: Nm(300_000),
                net: "+3V3".into(),
                locked: false,
            }],
        );
        let st = Stackup::default_two_layer();
        let net = network(&b, "+3V3", &st, &Options::default());
        let e = rail(&net, &spec("U1.1", &[("J1.1", 1.0)])).unwrap();
        // 1.51 mm core + half of each 35 µm copper = 1.545 mm of barrel.
        let want = 2.0 * track_ohms(10.0, 0.25, 0.035, 25.0) + via_ohms(0.3, 1.545, 0.025, 25.0);
        assert!(close(e.loads[0].drop_mv.unwrap(), want * 1e3, 1e-6), "{:?}", e.loads);
        assert_eq!(e.vias, 1);
        assert_eq!(e.worst.unwrap().elements.len(), 3);
    }

    #[test]
    fn unreached_loads_and_bad_pads() {
        let b = board(
            vec![part("U1", (0.0, 0.0)), part("C1", (10.0, 0.0)), part("C2", (30.0, 0.0))],
            vec![track("a", (0.0, 0.0), (10.0, 0.0), 0.25, "F.Cu")],
            vec![],
        );
        let net = network(&b, "+3V3", &Stackup::default_two_layer(), &Options::default());
        let e = rail(&net, &spec("U1.1", &[("C1.1", 0.5), ("C2.1", 0.5)])).unwrap();
        assert!(e.loads[1].drop_mv.is_none() && e.loads[1].note.is_some());
        assert!(rail(&net, &spec("U9.1", &[("C1.1", 0.5)])).is_err());
        // No source: the whole current through everything.
        let mut s = spec("U1.1", &[]);
        s.source = None;
        s.amps = 2.0;
        let e = rail(&net, &s).unwrap();
        assert_eq!(e.method, "full_current");
        assert!(close(e.hottest.unwrap().amps, 2.0, 1e-9));
    }

    #[test]
    fn a_narrowed_track_runs_hot_and_drops_too_much() {
        let b = board(
            vec![part("U1", (0.0, 0.0)), part("C1", (20.0, 0.0))],
            vec![
                track("wide", (0.0, 0.0), (10.0, 0.0), 1.0, "F.Cu"),
                track("neck", (10.0, 0.0), (20.0, 0.0), 0.1, "F.Cu"),
            ],
            vec![],
        );
        let net = network(&b, "+3V3", &Stackup::default_two_layer(), &Options::default());
        let mut s = spec("U1.1", &[("C1.1", 1.0)]);
        s.max_drop_mv = Some(30.0);
        let e = rail(&net, &s).unwrap();
        let codes: Vec<&str> = findings(std::slice::from_ref(&e), &[]).iter().map(|f| f.code).collect();
        assert_eq!(codes, vec!["DROP_TOO_HIGH", "TRACK_HOT"], "{e:?}");
        assert_eq!(e.hottest.unwrap().element.id, "neck");
    }

    #[test]
    fn impedance_steps_where_the_width_changes() {
        let b = board(
            vec![part("U1", (0.0, 0.0)), part("C1", (20.0, 0.0))],
            vec![
                track("a", (0.0, 0.0), (10.0, 0.0), 2.9, "F.Cu"),
                track("b", (10.0, 0.0), (20.0, 0.0), 1.0, "F.Cu"),
            ],
            vec![],
        );
        let st = Stackup::default_two_layer();
        let net = network(&b, "+3V3", &st, &Options::default());
        let z = routed_impedance(&net, &st, "RF", 50.0, 10.0, None, 1.0);
        assert_eq!(z.runs.len(), 2);
        assert_eq!(z.steps.len(), 1, "{z:?}");
        assert_eq!(z.steps[0].kind, "width");
        assert!((z.steps[0].x_mm - 10.0).abs() < 1e-6);
        let g = st.geometry("F.Cu").unwrap();
        assert!(close(z.max_ohm.unwrap(), g.line(1.0, None).z0, 1e-9));
        let f = findings(&[], &[z]);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].code, "IMPEDANCE_STEP");
        // One width: no step.
        let b = board(
            vec![part("U1", (0.0, 0.0)), part("C1", (20.0, 0.0))],
            vec![
                track("a", (0.0, 0.0), (10.0, 0.0), 2.9, "F.Cu"),
                track("b", (10.0, 0.0), (20.0, 0.0), 2.9, "F.Cu"),
            ],
            vec![],
        );
        let net = network(&b, "+3V3", &st, &Options::default());
        assert!(routed_impedance(&net, &st, "RF", 50.0, 10.0, None, 1.0)
            .steps
            .is_empty());
    }
}
