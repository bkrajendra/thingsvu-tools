// SPDX-License-Identifier: GPL-3.0-or-later
//! Differential pairs (Phase 16.1): finding pairs by KiCad's naming rule, measuring a routed pair
//! (each side's length, the mismatch, where the two run together and at what gap), routing a pair
//! as two tracks offset from one centre line, and length matching with a meander.
//!
//! KiCad's Specctra export carries no pair information (checked on the StickHub demo), so
//! Freerouting routes the two nets of a pair independently. The way to autoroute a board with pairs
//! is to route the pairs with [`pair_paths`] (`pcb_diff_pair_plan`), lock them, and let Freerouting
//! route the rest around them (W6).

use serde::Serialize;

use crate::board::Board;
use crate::geometry::{Nm, Point};
use crate::result::{ErrorCode, ToolError};

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, message)
}

/// Two nets that form a pair.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Pair {
    /// The name without the suffix.
    pub name: String,
    pub p: String,
    pub n: String,
}

/// The pairs among `nets` by KiCad's rule: names that differ only in a final `+`/`-` or `P`/`N`.
pub fn find_pairs(nets: &[String]) -> Vec<Pair> {
    let mut out = Vec::new();
    for net in nets {
        let (base, partner) = if let Some(b) = net.strip_suffix('+') {
            (b, format!("{b}-"))
        } else if let Some(b) = net.strip_suffix('P') {
            (b, format!("{b}N"))
        } else {
            continue;
        };
        if !base.is_empty() && nets.contains(&partner) {
            out.push(Pair {
                name: base.trim_end_matches('_').to_owned(),
                p: net.clone(),
                n: partner,
            });
        }
    }
    out.sort();
    out
}

/// The pair named `name` (a base name like `/U1D`, or either net), among `nets`.
pub fn pair_named(nets: &[String], name: &str) -> Option<Pair> {
    find_pairs(nets).into_iter().find(|p| {
        p.name == name || p.p == name || p.n == name || p.name.trim_start_matches('/') == name.trim_start_matches('/')
    })
}

fn len(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

/// What a routed pair measures.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PairReport {
    pub pair: Pair,
    pub p_length_mm: f64,
    pub n_length_mm: f64,
    pub p_vias: usize,
    pub n_vias: usize,
    /// P minus N, mm (positive: P is longer).
    pub mismatch_mm: f64,
    /// The mismatch as time, ps.
    pub skew_ps: f64,
    /// Length of P that runs beside N on the same layer, and the rest.
    pub coupled_mm: f64,
    pub uncoupled_mm: f64,
    /// The edge-to-edge gap where they run together: smallest, largest, and length-weighted mean.
    pub gap_min_mm: Option<f64>,
    pub gap_max_mm: Option<f64>,
    pub gap_mean_mm: Option<f64>,
    /// The class's pair width and gap.
    pub class_width_mm: f64,
    pub class_gap_mm: f64,
    /// Widths the two nets' tracks have.
    pub widths_mm: Vec<f64>,
    pub routed: bool,
    pub findings: Vec<String>,
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Measures a pair. `via_mm` is the length a via adds (the board thickness, as an estimate),
/// `delay_ps_per_mm` the signal's delay (from the stackup), and `max_skew_mm` the mismatch allowed.
pub fn measure(
    board: &Board,
    pair: &Pair,
    class_width: Nm,
    class_gap: Nm,
    via_mm: f64,
    delay_ps_per_mm: f64,
    max_skew_mm: f64,
) -> PairReport {
    fn tracks<'a>(board: &'a Board, net: &'a str) -> impl Iterator<Item = &'a crate::board::BoardTrack> + 'a {
        board.tracks.iter().filter(move |t| t.net == net)
    }
    let side_len = |net: &str| tracks(board, net).map(|t| len(t.start, t.end)).sum::<f64>() / 1e6;
    let vias = |net: &str| board.vias.iter().filter(|v| v.net == net).count();
    let (pv, nv) = (vias(&pair.p), vias(&pair.n));
    let p_len = side_len(&pair.p) + pv as f64 * via_mm;
    let n_len = side_len(&pair.n) + nv as f64 * via_mm;
    let cg = class_gap.0 as f64;
    // Coupling: P segments beside N segments on the same layer, near-parallel and overlapping.
    let (mut coupled, mut gaps): (f64, Vec<(f64, f64)>) = (0.0, Vec::new());
    for p in tracks(board, &pair.p) {
        let lp = len(p.start, p.end);
        if lp == 0.0 {
            continue;
        }
        let (ux, uy) = (
            (p.end.x.0 - p.start.x.0) as f64 / lp,
            (p.end.y.0 - p.start.y.0) as f64 / lp,
        );
        let mut covered: Vec<(f64, f64)> = Vec::new();
        for n in tracks(board, &pair.n).filter(|n| n.layer == p.layer) {
            let ln = len(n.start, n.end);
            if ln == 0.0 {
                continue;
            }
            let (vx, vy) = (
                (n.end.x.0 - n.start.x.0) as f64 / ln,
                (n.end.y.0 - n.start.y.0) as f64 / ln,
            );
            if (ux * vy - uy * vx).abs() > 0.035 {
                continue; // Not parallel (more than 2°).
            }
            let rel = |q: Point| ((q.x.0 - p.start.x.0) as f64, (q.y.0 - p.start.y.0) as f64);
            let (cx, cy) = rel(n.start);
            let (dx, dy) = rel(n.end);
            let dist = (ux * cy - uy * cx).abs();
            let edge = dist - (p.width.0 + n.width.0) as f64 / 2.0;
            if edge < 0.0 || edge > 3.0 * cg.max(100_000.0) {
                continue;
            }
            let (t0, t1) = {
                let (a, b) = (ux * cx + uy * cy, ux * dx + uy * dy);
                (a.min(b).max(0.0), a.max(b).min(lp))
            };
            if t1 > t0 {
                covered.push((t0, t1));
                gaps.push((edge, t1 - t0));
            }
        }
        covered.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut end = f64::MIN;
        for (a, b) in covered {
            let a = a.max(end);
            if b > a {
                coupled += b - a;
                end = b;
            }
        }
    }
    let coupled_mm = coupled / 1e6;
    let gap_min = gaps.iter().map(|g| g.0).reduce(f64::min).map(|g| r3(g / 1e6));
    let gap_max = gaps.iter().map(|g| g.0).reduce(f64::max).map(|g| r3(g / 1e6));
    let weight: f64 = gaps.iter().map(|g| g.1).sum();
    let gap_mean = (weight > 0.0).then(|| r3(gaps.iter().map(|g| g.0 * g.1).sum::<f64>() / weight / 1e6));
    let mut widths: Vec<f64> = tracks(board, &pair.p)
        .chain(tracks(board, &pair.n))
        .map(|t| r3(t.width.0 as f64 / 1e6))
        .collect();
    widths.sort_by(f64::total_cmp);
    widths.dedup();
    let routed = p_len > 0.0 && n_len > 0.0;
    let mismatch = p_len - n_len;
    let mut findings = Vec::new();
    if !routed {
        findings.push("not routed (one side or both have no tracks)".to_owned());
    } else {
        if mismatch.abs() > max_skew_mm {
            findings.push(format!(
                "the sides differ by {:.3} mm ({} is longer), more than {max_skew_mm} mm; pcb_length_match_plan adds a meander to the shorter",
                mismatch.abs(),
                if mismatch > 0.0 { &pair.p } else { &pair.n }
            ));
        }
        let cw = class_width.0 as f64 / 1e6;
        if widths.iter().any(|w| (w - cw).abs() > 0.001) {
            findings.push(format!(
                "tracks are {} mm wide; the class's pair width is {cw:.3} mm",
                widths.iter().map(|w| format!("{w}")).collect::<Vec<_>>().join(", ")
            ));
        }
        if let Some(m) = gap_mean {
            let want = cg / 1e6;
            if (m - want).abs() > want * 0.1 + 0.005 {
                findings.push(format!(
                    "where they run together the gap is {m:.3} mm on average; the class's is {want:.3} mm"
                ));
            }
        }
        let p_tracks = side_len(&pair.p);
        if p_tracks > 0.0 && coupled_mm < 0.5 * p_tracks {
            findings.push(format!(
                "only {coupled_mm:.1} of {p_tracks:.1} mm run side by side; the rest is uncoupled"
            ));
        }
    }
    PairReport {
        pair: pair.clone(),
        p_length_mm: r3(p_len),
        n_length_mm: r3(n_len),
        p_vias: pv,
        n_vias: nv,
        mismatch_mm: r3(mismatch),
        skew_ps: (mismatch * delay_ps_per_mm * 10.0).round() / 10.0,
        coupled_mm: r3(coupled_mm),
        uncoupled_mm: r3((side_len(&pair.p) - coupled_mm).max(0.0)),
        gap_min_mm: gap_min,
        gap_max_mm: gap_max,
        gap_mean_mm: gap_mean,
        class_width_mm: r3(class_width.0 as f64 / 1e6),
        class_gap_mm: r3(cg / 1e6),
        widths_mm: widths,
        routed,
        findings,
    }
}

// ---------------------------------------------------------------- routing a pair

fn mid(a: Point, b: Point) -> Point {
    Point::new(Nm((a.x.0 + b.x.0) / 2), Nm((a.y.0 + b.y.0) / 2))
}

/// The polyline `line` offset by `d` nm to its left (screen coordinates: left of the direction of
/// travel, y down), corners mitred.
fn offset(line: &[Point], d: f64) -> Vec<Point> {
    let normal = |a: Point, b: Point| {
        let l = len(a, b);
        // Left of travel with y down: (dy, -dx) / l.
        ((b.y.0 - a.y.0) as f64 / l, -(b.x.0 - a.x.0) as f64 / l)
    };
    let shift = |p: Point, (nx, ny): (f64, f64), k: f64| {
        Point::new(Nm(p.x.0 + (nx * k).round() as i64), Nm(p.y.0 + (ny * k).round() as i64))
    };
    let m = line.len();
    let mut out = Vec::with_capacity(m);
    out.push(shift(line[0], normal(line[0], line[1]), d));
    for k in 1..m - 1 {
        let (a, b) = (normal(line[k - 1], line[k]), normal(line[k], line[k + 1]));
        let dot = a.0 * b.0 + a.1 * b.1;
        let (sx, sy) = (a.0 + b.0, a.1 + b.1);
        // The mitre: d · (n1 + n2) / (1 + n1·n2).
        out.push(shift(line[k], (sx, sy), d / (1.0 + dot)));
    }
    out.push(shift(line[m - 1], normal(line[m - 2], line[m - 1]), d));
    out
}

/// A pair to route: its two nets' start and end pads (centres), the centre line's points between
/// them, the track width, and the gap.
#[derive(Debug, Clone, PartialEq)]
pub struct PairRoute {
    pub p_start: Point,
    pub n_start: Point,
    pub p_end: Point,
    pub n_end: Point,
    pub waypoints: Vec<Point>,
    pub width: Nm,
    pub gap: Nm,
}

/// The two tracks' paths: from each start pad to its side of the centre line, along it at
/// (width + gap) from the other, and into each end pad.
pub fn pair_paths(r: &PairRoute) -> Result<(Vec<Point>, Vec<Point>), ToolError> {
    if r.gap.0 <= 0 || r.width.0 <= 0 {
        return Err(bad("the pair's width and gap must be above zero"));
    }
    let mut centre = vec![mid(r.p_start, r.n_start)];
    centre.extend(r.waypoints.iter().copied());
    centre.push(mid(r.p_end, r.n_end));
    centre.dedup();
    if centre.len() < 2 {
        return Err(bad("the pair starts and ends at the same place"));
    }
    if centre.windows(3).any(|w| {
        let (a, b, c) = (w[0], w[1], w[2]);
        let (ux, uy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
        let (vx, vy) = ((c.x.0 - b.x.0) as f64, (c.y.0 - b.y.0) as f64);
        // A turn sharper than 90° folds an offset line back on itself.
        ux * vx + uy * vy < 0.0
    }) {
        return Err(bad(
            "the centre line turns back on itself (a turn sharper than 90°); add waypoints so each turn is 90° or less",
        ));
    }
    let d = (r.width.0 + r.gap.0) as f64 / 2.0;
    let left = offset(&centre, d);
    let right = offset(&centre, -d);
    let near = |a: Point, b: Point| len(a, b);
    // P takes the side its start pad is on; it must be on that side at the end too.
    let p_left_start = near(r.p_start, left[0]) <= near(r.p_start, right[0]);
    let p_left_end = near(r.p_end, *left.last().unwrap()) <= near(r.p_end, *right.last().unwrap());
    if p_left_start != p_left_end {
        return Err(bad(
            "the pads swap sides between the two ends, so the tracks would have to cross; route the crossing by hand (a layer change) or reverse the order",
        ));
    }
    let (ps, ns) = if p_left_start { (left, right) } else { (right, left) };
    let path = |pad_s: Point, side: Vec<Point>, pad_e: Point| {
        let mut out = vec![pad_s];
        out.extend(side);
        out.push(pad_e);
        out.dedup_by(|a, b| len(*a, *b) < 1_000.0);
        out
    };
    Ok((path(r.p_start, ps, r.p_end), path(r.n_start, ns, r.n_end)))
}

// ---------------------------------------------------------------- length matching

/// A meander on the straight run `a`→`b` that adds `extra` nm: bumps `amplitude` to the `side`
/// (+1 left of travel, -1 right) and `pitch` long, kept `margin` from both ends. None when the run
/// is too short for the bumps needed at the largest amplitude allowed.
pub fn meander(
    a: Point,
    b: Point,
    extra: f64,
    max_amplitude: f64,
    pitch: f64,
    margin: f64,
    side: f64,
) -> Option<(Vec<Point>, f64)> {
    let l = len(a, b);
    if extra <= 0.0 || l <= 2.0 * margin {
        return None;
    }
    let room = l - 2.0 * margin;
    let max_bumps = (room / (2.0 * pitch)).floor() as usize;
    if max_bumps == 0 {
        return None;
    }
    // The fewest bumps whose amplitude stays under the maximum.
    let bumps = (extra / (2.0 * max_amplitude)).ceil().max(1.0) as usize;
    if bumps > max_bumps {
        return None;
    }
    let amplitude = extra / (2.0 * bumps as f64);
    let (ux, uy) = ((b.x.0 - a.x.0) as f64 / l, (b.y.0 - a.y.0) as f64 / l);
    let (nx, ny) = (uy * side, -ux * side);
    let used = 2.0 * pitch * bumps as f64;
    let start = margin + (room - used) / 2.0;
    let at = |along: f64, out: f64| {
        Point::new(
            Nm(a.x.0 + (ux * along + nx * out).round() as i64),
            Nm(a.y.0 + (uy * along + ny * out).round() as i64),
        )
    };
    let mut pts = vec![a];
    let mut s = start;
    for _ in 0..bumps {
        pts.push(at(s, 0.0));
        pts.push(at(s, amplitude));
        pts.push(at(s + pitch, amplitude));
        pts.push(at(s + pitch, 0.0));
        s += 2.0 * pitch;
    }
    pts.push(b);
    pts.dedup();
    Some((pts, amplitude))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardTrack, BoardVia};

    fn n(mm: f64) -> Nm {
        Nm((mm * 1e6).round() as i64)
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(n(x), n(y))
    }

    fn track(net: &str, a: Point, b: Point, w: f64) -> BoardTrack {
        BoardTrack {
            id: format!("{net}{:?}", a),
            start: a,
            end: b,
            width: n(w),
            layer: "F.Cu".into(),
            net: net.into(),
            locked: false,
        }
    }

    fn polyline_len(pts: &[Point]) -> f64 {
        pts.windows(2).map(|w| len(w[0], w[1])).sum()
    }

    #[test]
    fn pairs_are_found_by_kicads_rule() {
        let nets: Vec<String> = ["/D+", "/D-", "USB_P", "USB_N", "CLKP", "CLKN", "VCC", "LONE+", "GND"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let pairs = find_pairs(&nets);
        let names: Vec<&str> = pairs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["/D", "CLK", "USB"]);
        assert_eq!(pairs[0].p, "/D+");
        assert_eq!(pairs[0].n, "/D-");
        assert_eq!(pair_named(&nets, "USB_N").unwrap().p, "USB_P");
        assert_eq!(pair_named(&nets, "D").unwrap().n, "/D-");
        assert!(pair_named(&nets, "LONE").is_none());
    }

    #[test]
    fn a_pair_is_measured() {
        let pair = Pair {
            name: "D".into(),
            p: "D+".into(),
            n: "D-".into(),
        };
        // Two tracks 0.2 wide, centres 0.35 apart (gap 0.15) for 10 mm; N is 1 mm longer at the end
        // and has a via.
        let mut board = Board::default();
        board.tracks.push(track("D+", p(0.0, 0.0), p(10.0, 0.0), 0.2));
        board.tracks.push(track("D-", p(0.0, 0.35), p(10.0, 0.35), 0.2));
        board.tracks.push(track("D-", p(10.0, 0.35), p(11.0, 0.35), 0.2));
        board.vias.push(BoardVia {
            id: "v".into(),
            at: p(11.0, 0.35),
            diameter: n(0.6),
            drill: n(0.3),
            net: "D-".into(),
            locked: false,
        });
        let r = measure(&board, &pair, n(0.2), n(0.15), 1.6, 6.0, 0.1);
        assert_eq!(r.p_length_mm, 10.0);
        assert_eq!(r.n_length_mm, 12.6);
        assert_eq!(r.mismatch_mm, -2.6);
        assert_eq!(r.skew_ps, -15.6);
        assert_eq!(r.coupled_mm, 10.0);
        assert_eq!(r.uncoupled_mm, 0.0);
        assert_eq!(r.gap_mean_mm, Some(0.15));
        assert!(
            r.findings.iter().any(|f| f.contains("D- is longer")),
            "{:?}",
            r.findings
        );
        assert!(!r.findings.iter().any(|f| f.contains("gap")), "{:?}", r.findings);
        // A wrong gap and width are named.
        let r = measure(&board, &pair, n(0.15), n(0.25), 1.6, 6.0, 5.0);
        assert!(r.findings.iter().any(|f| f.contains("wide")), "{:?}", r.findings);
        assert!(
            r.findings.iter().any(|f| f.contains("the gap is 0.150")),
            "{:?}",
            r.findings
        );
        // Unrouted.
        let r = measure(&Board::default(), &pair, n(0.2), n(0.15), 1.6, 6.0, 0.1);
        assert!(!r.routed);
    }

    #[test]
    fn pair_paths_keep_the_gap_round_a_corner() {
        let route = PairRoute {
            p_start: p(0.0, -0.5),
            n_start: p(0.0, 0.5),
            // P is on the left of travel, so on the outside of the right turn: the larger x at
            // the end.
            p_end: p(20.5, 20.0),
            n_end: p(19.5, 20.0),
            waypoints: vec![p(20.0, 0.0)],
            width: n(0.2),
            gap: n(0.15),
        };
        let (pp, np) = pair_paths(&route).unwrap();
        // Along the first leg the two are 0.35 mm apart, P above (y smaller).
        assert_eq!(pp[1], p(0.0, -0.175));
        assert_eq!(np[1], p(0.0, 0.175));
        // At the corner the mitre keeps them 0.35 mm apart on both legs.
        assert_eq!(pp[2], p(20.175, -0.175));
        assert_eq!(np[2], p(19.825, 0.175));
        // Into the end pads.
        assert_eq!(*pp.last().unwrap(), p(20.5, 20.0));
        // A P pad on the other side at the end would cross.
        let crossed = PairRoute {
            p_end: p(19.5, 20.0),
            n_end: p(20.5, 20.0),
            ..route.clone()
        };
        assert!(pair_paths(&crossed).unwrap_err().message.contains("cross"));
        let folded = PairRoute {
            waypoints: vec![p(20.0, 0.0), p(5.0, 1.0)],
            ..route
        };
        assert!(pair_paths(&folded).is_err());
    }

    #[test]
    fn a_meander_adds_exactly_what_is_asked() {
        let (a, b) = (p(0.0, 0.0), p(20.0, 0.0));
        let (pts, amp) = meander(a, b, 2.4e6, 1.0e6, 0.6e6, 1.0e6, 1.0).unwrap();
        let added = polyline_len(&pts) - len(a, b);
        assert!((added - 2.4e6).abs() < 10.0, "{added}");
        assert!(amp <= 1.0e6);
        // To the left of travel along +x with y down is -y.
        assert!(pts.iter().all(|q| q.y.0 <= 0));
        // Too much for the room: none.
        assert!(meander(a, b, 60.0e6, 1.0e6, 0.6e6, 1.0e6, 1.0).is_none());
        assert!(meander(a, p(1.5, 0.0), 0.5e6, 1.0e6, 0.6e6, 1.0e6, 1.0).is_none());
    }
}
