// SPDX-License-Identifier: GPL-3.0-or-later
//! Layout checks for `pcb_review` (Phase 16.3): signals running over gaps in their reference pour,
//! sparse ground stitching and layer changes with no return via, and tracks too narrow for the
//! current a person says they carry. They are findings to look at, like the rest of the review.
//!
//! The current check uses the IPC-2221 formula, I = k·ΔT^0.44·A^0.725 (A in mil², k 0.048 on
//! outer layers and 0.024 inside). The task named IPC-2152, whose charts are not a formula;
//! IPC-2221 is the usual closed form and errs wider on outer layers.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::board::{Board, BoardIssue};
use crate::geometry::{Nm, Point};
use crate::validation::Severity;
use crate::zones::ZoneFill;

/// How finely tracks are sampled, and how near a pad a sample is not counted.
const SAMPLE_NM: f64 = 500_000.0;
const PAD_SKIP_NM: f64 = 1_000_000.0;
/// Less uncovered track than this is not reported.
const MIN_GAP_NM: f64 = 1_000_000.0;

#[derive(Debug, Clone, PartialEq)]
pub struct CurrentLimit {
    pub net: String,
    pub amps: f64,
    pub temperature_rise_c: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayoutOptions {
    /// The size of a stitching cell.
    pub cell: Nm,
    /// How near a signal via a via of the pour's net must be.
    pub return_via_radius: Nm,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        LayoutOptions {
            cell: Nm(10_000_000),
            return_via_radius: Nm(2_000_000),
        }
    }
}

/// What the layout checks found, besides the findings themselves.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LayoutSummary {
    /// Nets with a pour: the references.
    pub plane_nets: Vec<String>,
    /// mm of signal track checked for a reference, and mm with none.
    pub signal_mm: f64,
    pub uncovered_mm: f64,
    pub stitch_cells: usize,
    pub stitch_cells_empty: usize,
    pub layer_changes: usize,
    pub layer_changes_without_return_via: usize,
}

fn issue(code: &'static str, severity: Severity, message: String, references: Vec<String>) -> BoardIssue {
    BoardIssue {
        code,
        severity,
        message,
        references,
    }
}

fn mm(nm: f64) -> f64 {
    (nm / 1e4).round() / 100.0
}

fn at(p: Point) -> String {
    format!("({:.2}, {:.2})", p.x.to_mm(), p.y.to_mm())
}

fn lerp(a: Point, b: Point, t: f64) -> Point {
    Point::new(
        Nm(a.x.0 + ((b.x.0 - a.x.0) as f64 * t).round() as i64),
        Nm(a.y.0 + ((b.y.0 - a.y.0) as f64 * t).round() as i64),
    )
}

fn dist(a: Point, b: Point) -> f64 {
    ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64)
}

/// The copper layers next to `layer` in the board's order.
fn neighbours<'a>(board: &'a Board, layer: &str) -> Vec<&'a str> {
    let Some(i) = board.copper_layers.iter().position(|l| l == layer) else {
        return vec![];
    };
    [i.checked_sub(1), Some(i + 1)]
        .into_iter()
        .flatten()
        .filter_map(|j| board.copper_layers.get(j).map(String::as_str))
        .collect()
}

/// Per net and layer: nm checked, nm with no pour under it, the first such place, and the layers
/// the pours were looked for on.
type Tally<'a> = (f64, f64, Option<Point>, Vec<&'a str>);

/// Signals over gaps in the pours on the neighbouring layers (`RETURN_PATH_GAP`).
pub fn return_path(board: &Board, fills: &[ZoneFill], summary: &mut LayoutSummary) -> Vec<BoardIssue> {
    let planes: BTreeSet<&str> = fills.iter().map(|z| z.net.as_str()).collect();
    summary.plane_nets = planes.iter().map(|s| (*s).to_owned()).collect();
    let mut by_net: BTreeMap<(&str, &str), Tally> = BTreeMap::new();
    for t in &board.tracks {
        if t.net.is_empty() || planes.contains(t.net.as_str()) {
            continue;
        }
        let refs: Vec<&ZoneFill> = neighbours(board, &t.layer)
            .into_iter()
            .flat_map(|l| fills.iter().filter(move |z| z.layer == l))
            .collect();
        if refs.is_empty() {
            continue; // No pour next to this layer: nothing to have a gap in.
        }
        let pads: Vec<Point> = board
            .footprints
            .iter()
            .flat_map(|f| f.pads.iter())
            .filter(|p| p.net == t.net)
            .map(|p| p.at)
            .collect();
        let len = dist(t.start, t.end);
        let n = (len / SAMPLE_NM).ceil().max(1.0) as usize;
        let step = len / n as f64;
        let entry = by_net
            .entry((t.net.as_str(), t.layer.as_str()))
            .or_insert((0.0, 0.0, None, vec![]));
        for i in 0..n {
            let p = lerp(t.start, t.end, (i as f64 + 0.5) / n as f64);
            if pads.iter().any(|q| dist(*q, p) < PAD_SKIP_NM) {
                continue;
            }
            entry.0 += step;
            if !refs.iter().any(|z| z.covers(p)) {
                entry.1 += step;
                entry.2.get_or_insert(p);
            }
        }
        for z in &refs {
            if !entry.3.contains(&z.layer.as_str()) {
                entry.3.push(z.layer.as_str());
            }
        }
    }
    let mut out = Vec::new();
    for ((net, layer), (checked, gap, first, ref_layers)) in by_net {
        summary.signal_mm += checked / 1e6;
        summary.uncovered_mm += gap / 1e6;
        if gap >= MIN_GAP_NM {
            out.push(issue(
                "RETURN_PATH_GAP",
                Severity::Warning,
                format!(
                    "{net} on {layer}: {:.1} of {:.1} mm runs over no pour on {} (first near {}); its return current has to go around the gap",
                    mm(gap),
                    mm(checked),
                    ref_layers.join(" or "),
                    first.map(at).unwrap_or_default()
                ),
                vec![net.to_owned()],
            ));
        }
    }
    summary.signal_mm = (summary.signal_mm * 10.0).round() / 10.0;
    summary.uncovered_mm = (summary.uncovered_mm * 10.0).round() / 10.0;
    out
}

/// Sparse stitching between a net's pours on the outer layers (`STITCHING_SPARSE`), and signal
/// vias that change layer with no via of a poured net near them (`NO_RETURN_VIA`).
pub fn stitching(
    board: &Board,
    fills: &[ZoneFill],
    options: &LayoutOptions,
    summary: &mut LayoutSummary,
) -> Vec<BoardIssue> {
    let mut out = Vec::new();
    let (Some(top), Some(bottom)) = (board.copper_layers.first(), board.copper_layers.last()) else {
        return out;
    };
    if top == bottom {
        return out;
    }
    let poured_both: Vec<&str> = {
        let nets: BTreeSet<&str> = fills.iter().map(|z| z.net.as_str()).collect();
        nets.into_iter()
            .filter(|n| {
                fills.iter().any(|z| z.net == *n && &z.layer == top)
                    && fills.iter().any(|z| z.net == *n && &z.layer == bottom)
            })
            .collect()
    };
    if let Some(outline) = board.outline {
        for net in &poured_both {
            let on = |layer: &str, p: Point| fills.iter().any(|z| z.net == *net && z.layer == layer && z.covers(p));
            let vias: Vec<Point> = board.vias.iter().filter(|v| v.net == *net).map(|v| v.at).collect();
            let thru: Vec<Point> = board
                .footprints
                .iter()
                .flat_map(|f| f.pads.iter())
                .filter(|p| p.net == *net && p.kind == "thru_hole")
                .map(|p| p.at)
                .collect();
            let c = options.cell.0;
            let (mut cells, mut empty, mut examples) = (0, 0, Vec::new());
            let mut y = outline.min.y.0;
            while y < outline.max.y.0 {
                let mut x = outline.min.x.0;
                while x < outline.max.x.0 {
                    let centre = Point::new(Nm(x + c / 2), Nm(y + c / 2));
                    if on(top, centre) && on(bottom, centre) {
                        cells += 1;
                        let inside = |p: &Point| p.x.0 >= x && p.x.0 < x + c && p.y.0 >= y && p.y.0 < y + c;
                        if !vias.iter().any(inside) && !thru.iter().any(inside) {
                            empty += 1;
                            if examples.len() < 5 {
                                examples.push(at(centre));
                            }
                        }
                    }
                    x += c;
                }
                y += c;
            }
            summary.stitch_cells += cells;
            summary.stitch_cells_empty += empty;
            if empty > 0 {
                out.push(issue(
                    "STITCHING_SPARSE",
                    Severity::Warning,
                    format!(
                        "{empty} of {cells} {:.0} mm squares inside both {net} pours have no {net} via or through-hole pad (near {}); pcb_stitch_plan adds them",
                        options.cell.to_mm(),
                        examples.join(", ")
                    ),
                    vec![(*net).to_owned()],
                ));
            }
        }
    }
    // Layer changes of signals: a via whose net has tracks on two or more layers at it.
    let returns: Vec<Point> = board
        .vias
        .iter()
        .filter(|v| poured_both.contains(&v.net.as_str()))
        .map(|v| v.at)
        .chain(
            board
                .footprints
                .iter()
                .flat_map(|f| f.pads.iter())
                .filter(|p| p.kind == "thru_hole" && poured_both.contains(&p.net.as_str()))
                .map(|p| p.at),
        )
        .collect();
    if poured_both.is_empty() {
        return out;
    }
    let mut lonely: BTreeMap<&str, Vec<Point>> = BTreeMap::new();
    for v in board
        .vias
        .iter()
        .filter(|v| !v.net.is_empty() && !poured_both.contains(&v.net.as_str()))
    {
        let r = v.diameter.0 as f64 / 2.0 + 1.0;
        let layers: BTreeSet<&str> = board
            .tracks
            .iter()
            .filter(|t| t.net == v.net && (dist(t.start, v.at) <= r || dist(t.end, v.at) <= r))
            .map(|t| t.layer.as_str())
            .collect();
        if layers.len() < 2 {
            continue;
        }
        summary.layer_changes += 1;
        if !returns
            .iter()
            .any(|p| dist(*p, v.at) <= options.return_via_radius.0 as f64)
        {
            summary.layer_changes_without_return_via += 1;
            lonely.entry(v.net.as_str()).or_default().push(v.at);
        }
    }
    for (net, places) in lonely {
        out.push(issue(
            "NO_RETURN_VIA",
            Severity::Warning,
            format!(
                "{net} changes layer at {} with no {} via within {:.1} mm; its return current has no short way between the pours",
                places.iter().take(5).map(|p| at(*p)).collect::<Vec<_>>().join(", "),
                poured_both.join(" or "),
                options.return_via_radius.to_mm()
            ),
            vec![net.to_owned()],
        ));
    }
    out
}

/// The track width (mm) IPC-2221 gives for `amps` at a rise of `rise_c`, copper `copper_mm` thick.
pub fn width_for_current(amps: f64, rise_c: f64, copper_mm: f64, outer: bool) -> f64 {
    let k = if outer { 0.048 } else { 0.024 };
    let area_mil2 = (amps / (k * rise_c.powf(0.44))).powf(1.0 / 0.725);
    let thickness_mil = copper_mm / 0.0254;
    area_mil2 / thickness_mil * 0.0254
}

/// Tracks narrower than their net's current needs (`TRACK_TOO_NARROW`). `copper_mm` gives a
/// layer's copper thickness.
pub fn current(board: &Board, limits: &[CurrentLimit], copper_mm: &dyn Fn(&str) -> f64) -> Vec<BoardIssue> {
    let mut out = Vec::new();
    let outer = |l: &str| {
        board.copper_layers.first().is_some_and(|f| f == l) || board.copper_layers.last().is_some_and(|f| f == l)
    };
    for limit in limits {
        let mut worst: BTreeMap<&str, (f64, f64, usize)> = BTreeMap::new();
        for t in board.tracks.iter().filter(|t| t.net == limit.net) {
            let need = width_for_current(
                limit.amps,
                limit.temperature_rise_c,
                copper_mm(&t.layer),
                outer(&t.layer),
            );
            let w = t.width.to_mm();
            if w + 1e-6 < need {
                let e = worst.entry(t.layer.as_str()).or_insert((w, need, 0));
                e.0 = e.0.min(w);
                e.2 += 1;
            }
        }
        for (layer, (narrowest, need, count)) in worst {
            out.push(issue(
                "TRACK_TOO_NARROW",
                Severity::Warning,
                format!(
                    "{}: {count} track(s) on {layer} are narrower than the {:.2} mm that {} A needs for a {:.0} °C rise ({:.0} µm copper, IPC-2221); the narrowest is {:.2} mm",
                    limit.net,
                    need,
                    limit.amps,
                    limit.temperature_rise_c,
                    copper_mm(layer) * 1000.0,
                    narrowest
                ),
                vec![limit.net.clone()],
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardTrack, BoardVia};
    use crate::geometry::Rect;

    fn n(mm: f64) -> Nm {
        Nm((mm * 1e6).round() as i64)
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(n(x), n(y))
    }

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Point> {
        vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)]
    }

    fn track(net: &str, x0: f64, y0: f64, x1: f64, y1: f64, layer: &str, w: f64) -> BoardTrack {
        BoardTrack {
            id: format!("{net}{x0}{y0}"),
            start: p(x0, y0),
            end: p(x1, y1),
            width: n(w),
            layer: layer.into(),
            net: net.into(),
            locked: false,
        }
    }

    fn via(net: &str, x: f64, y: f64) -> BoardVia {
        BoardVia {
            id: format!("v{net}{x}{y}"),
            at: p(x, y),
            diameter: n(0.6),
            drill: n(0.3),
            net: net.into(),
            locked: false,
        }
    }

    fn board() -> Board {
        Board {
            outline: Rect::from_points([p(0.0, 0.0), p(40.0, 20.0)]),
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            nets: vec!["GND".into(), "SIG".into(), "VIN".into()],
            ..Board::default()
        }
    }

    /// GND poured on both layers, the bottom one with a slot (a hole) from x 18 to 22.
    fn fills() -> Vec<ZoneFill> {
        vec![
            ZoneFill {
                id: "t".into(),
                name: "GND top".into(),
                net: "GND".into(),
                layer: "F.Cu".into(),
                pieces: vec![square(0.5, 0.5, 39.5, 19.5)],
                holes: vec![vec![]],
            },
            ZoneFill {
                id: "b".into(),
                name: "GND bottom".into(),
                net: "GND".into(),
                layer: "B.Cu".into(),
                pieces: vec![square(0.5, 0.5, 39.5, 19.5)],
                holes: vec![vec![square(18.0, 2.0, 22.0, 18.0)]],
            },
        ]
    }

    #[test]
    fn a_signal_over_a_slot_is_found_and_one_beside_it_is_not() {
        let mut b = board();
        b.tracks.push(track("SIG", 5.0, 10.0, 35.0, 10.0, "F.Cu", 0.2));
        b.tracks.push(track("SIG", 5.0, 1.0, 35.0, 1.0, "F.Cu", 0.2));
        let mut s = LayoutSummary::default();
        let found = return_path(&b, &fills(), &mut s);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("4.0 of 60.0 mm"), "{}", found[0].message);
        assert_eq!(s.plane_nets, vec!["GND"]);
        // Without any pour, nothing is said.
        assert!(return_path(&b, &[], &mut LayoutSummary::default()).is_empty());
    }

    #[test]
    fn sparse_stitching_and_lonely_layer_changes() {
        let mut b = board();
        let none = stitching(&b, &fills(), &LayoutOptions::default(), &mut LayoutSummary::default());
        assert!(none.iter().any(|i| i.code == "STITCHING_SPARSE"), "{none:?}");
        // A via in every 10 mm cell: nothing sparse.
        for x in [5.0, 15.0, 25.0, 35.0] {
            for y in [5.0, 15.0] {
                b.vias.push(via("GND", x, y));
            }
        }
        let mut s = LayoutSummary::default();
        let found = stitching(&b, &fills(), &LayoutOptions::default(), &mut s);
        assert!(!found.iter().any(|i| i.code == "STITCHING_SPARSE"), "{found:?} {s:?}");
        // SIG drops through a via at (30, 12), 3 mm from the nearest GND via: no return via.
        b.tracks.push(track("SIG", 28.0, 12.0, 30.0, 12.0, "F.Cu", 0.2));
        b.tracks.push(track("SIG", 30.0, 12.0, 33.0, 12.0, "B.Cu", 0.2));
        b.vias.push(via("SIG", 30.0, 12.0));
        let mut s = LayoutSummary::default();
        let found = stitching(&b, &fills(), &LayoutOptions::default(), &mut s);
        assert_eq!(s.layer_changes, 1);
        assert!(found.iter().any(|i| i.code == "NO_RETURN_VIA"), "{found:?}");
        b.vias.push(via("GND", 31.0, 13.0));
        let found = stitching(&b, &fills(), &LayoutOptions::default(), &mut LayoutSummary::default());
        assert!(!found.iter().any(|i| i.code == "NO_RETURN_VIA"), "{found:?}");
    }

    #[test]
    fn the_ipc_2221_width_for_one_amp() {
        // 1 A, 10 °C rise, 1 oz (35 µm) outer copper: about 0.3 mm, as the usual calculators say.
        let w = width_for_current(1.0, 10.0, 0.035, true);
        assert!((0.28..=0.33).contains(&w), "{w}");
        // Inside, twice the area is needed for the same rise.
        assert!(width_for_current(1.0, 10.0, 0.035, false) > 2.0 * w);
    }

    #[test]
    fn a_power_track_too_narrow_for_its_current_is_found() {
        let mut b = board();
        b.tracks.push(track("VIN", 1.0, 1.0, 10.0, 1.0, "F.Cu", 0.25));
        b.tracks.push(track("VIN", 10.0, 1.0, 20.0, 1.0, "F.Cu", 1.0));
        let limits = [CurrentLimit {
            net: "VIN".into(),
            amps: 2.0,
            temperature_rise_c: 10.0,
        }];
        let found = current(&b, &limits, &|_| 0.035);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("1 track(s) on F.Cu"), "{}", found[0].message);
        assert!(found[0].message.contains("0.25 mm"), "{}", found[0].message);
    }
}
