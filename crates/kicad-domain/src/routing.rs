// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit routing (Phase 12.5): tracks and vias for named nets, checked against every other
//! net's copper before anything is sent to KiCad.
//!
//! A route is a net and a list of points (pads such as `U1.2`, or places). Each point may name the
//! layer of the segment that leaves it; where the layer changes a via is placed (a through-hole pad
//! needs none). A point may also ask for a via to the net's pour on another layer. A route of two points without a path is given one: straight if it is clear, else a
//! 45° dogleg or an L, on the asked layer and then on the other outer layer, the shortest that keeps
//! the clearance. Widths, clearances, and vias come from the net classes; nothing is invented.
//! Copper of other nets (pads, tracks, vias, holes) and the board edge are checked; zones are not,
//! since a pour is refilled around tracks.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::board::{Board, BoardTrack, BoardVia};
use crate::board_edit::{measure, BoardEditPlan, BoardOp};
use crate::geometry::{Nm, Point, Rect};
use crate::result::{ErrorCode, ToolError};
use crate::zones::ZoneFill;

/// The sizes one net is routed with.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct NetRules {
    pub clearance: Nm,
    pub track_width: Nm,
    pub via_diameter: Nm,
    pub via_drill: Nm,
    /// The class's differential pair track width and gap (Phase 16.1).
    pub diff_pair_width: Nm,
    pub diff_pair_gap: Nm,
}

impl Default for NetRules {
    /// KiCad's default net class.
    fn default() -> Self {
        NetRules {
            clearance: Nm(200_000),
            track_width: Nm(200_000),
            via_diameter: Nm(600_000),
            via_drill: Nm(300_000),
            diff_pair_width: Nm(200_000),
            diff_pair_gap: Nm(250_000),
        }
    }
}

/// The board's rules: each net's class, and the board-wide minimums.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardRules {
    pub nets: BTreeMap<String, NetRules>,
    pub default: NetRules,
    pub copper_edge_clearance: Nm,
    pub min_track_width: Nm,
    /// Copper to a hole that has none of its own (a mounting hole).
    pub hole_clearance: Nm,
}

impl BoardRules {
    pub fn of(&self, net: &str) -> NetRules {
        self.nets.get(net).copied().unwrap_or(self.default)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RouteEnd {
    Pad { reference: String, number: String },
    At(Point),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoutePoint {
    pub at: RouteEnd,
    /// The layer of the segment that leaves this point; on the last point, the layer to end on.
    pub layer: Option<String>,
    /// Tie this point to the net's pour on another layer with a via; the name of the pour's net.
    pub plane: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RouteRequest {
    /// The net; taken from the pads when not given.
    pub net: Option<String>,
    pub points: Vec<RoutePoint>,
    /// The layer to start on (default: the first point's, else F.Cu).
    pub layer: Option<String>,
    /// Track width; the net class's when not given.
    pub width: Option<Nm>,
    /// Lock the tracks and vias this route makes, so a later rip-up or autoroute keeps them.
    pub locked: bool,
    /// Via diameter and drill; the net class's for each one not given.
    pub via_diameter: Option<Nm>,
    pub via_drill: Option<Nm>,
}

/// A via that ties a route to a pour, and the layers whose pour it meets.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlaneTie {
    pub x_mm: f64,
    pub y_mm: f64,
    pub layers: Vec<String>,
}

/// A route that was left out of the plan, and what is in its way.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RefusedRoute {
    /// Its place in the request, from 1.
    pub route: usize,
    pub net: String,
    pub from: String,
    pub to: String,
    pub reason: String,
    /// The pad, track, or via in the way, when that is the reason.
    pub blocked_by: Option<String>,
    pub blocked_by_net: Option<String>,
}

/// The routes planned, and those left out.
#[derive(Debug, Clone)]
pub struct RoutePlan {
    pub plan: BoardEditPlan,
    pub routes: Vec<RouteSummary>,
    pub refused: Vec<RefusedRoute>,
}

/// What one route became.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouteSummary {
    pub net: String,
    /// `straight`, `dogleg`, `l_shape`, or `as_given`.
    pub shape: &'static str,
    pub layers: Vec<String>,
    pub segments: usize,
    pub vias: usize,
    pub length_mm: f64,
    pub width_mm: f64,
    /// The pads it touches, `REF.PAD`.
    pub pads: Vec<String>,
    /// Its vias to a pour.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub planes: Vec<PlaneTie>,
}

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, message)
}

fn mm(n: i64) -> f64 {
    n as f64 / 1e6
}

fn fmt_pt(p: Point) -> String {
    format!("({:.2}, {:.2})", p.x.to_mm(), p.y.to_mm())
}

// ---------------------------------------------------------------- geometry (nm, as f64)

fn sub(a: Point, b: Point) -> (f64, f64) {
    ((a.x.0 - b.x.0) as f64, (a.y.0 - b.y.0) as f64)
}

pub fn point_seg(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = sub(b, a);
    let (px, py) = sub(p, a);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
    };
    (px - t * dx).hypot(py - t * dy)
}

fn cross(o: Point, a: Point, b: Point) -> f64 {
    let (ax, ay) = sub(a, o);
    let (bx, by) = sub(b, o);
    ax * by - ay * bx
}

fn segments_cross(a1: Point, a2: Point, b1: Point, b2: Point) -> bool {
    let d1 = cross(b1, b2, a1);
    let d2 = cross(b1, b2, a2);
    let d3 = cross(a1, a2, b1);
    let d4 = cross(a1, a2, b2);
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0)) && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

fn seg_seg(a1: Point, a2: Point, b1: Point, b2: Point) -> f64 {
    if segments_cross(a1, a2, b1, b2) {
        return 0.0;
    }
    point_seg(a1, b1, b2)
        .min(point_seg(a2, b1, b2))
        .min(point_seg(b1, a1, a2))
        .min(point_seg(b2, a1, a2))
}

fn inside(p: Point, r: Rect) -> bool {
    p.x >= r.min.x && p.x <= r.max.x && p.y >= r.min.y && p.y <= r.max.y
}

fn seg_rect(a: Point, b: Point, r: Rect) -> f64 {
    if inside(a, r) || inside(b, r) {
        return 0.0;
    }
    let c = [r.min, Point::new(r.max.x, r.min.y), r.max, Point::new(r.min.x, r.max.y)];
    (0..4)
        .map(|i| seg_seg(a, b, c[i], c[(i + 1) % 4]))
        .fold(f64::INFINITY, f64::min)
}

fn point_rect(p: Point, r: Rect) -> f64 {
    let dx = (r.min.x.0 - p.x.0).max(0).max(p.x.0 - r.max.x.0) as f64;
    let dy = (r.min.y.0 - p.y.0).max(0).max(p.y.0 - r.max.y.0) as f64;
    dx.hypot(dy)
}

// ---------------------------------------------------------------- obstacles

/// Farther than this from a pad outline's box, the box's distance is exact enough.
const NEAR_NM: f64 = 5_000_000.0;

fn in_polygon(p: Point, poly: &[Point]) -> bool {
    let (px, py) = (p.x.0 as f64, p.y.0 as f64);
    let mut inside = false;
    for (i, a) in poly.iter().enumerate() {
        let b = poly[(i + 1) % poly.len()];
        let (ax, ay, bx, by) = (a.x.0 as f64, a.y.0 as f64, b.x.0 as f64, b.y.0 as f64);
        if (ay > py) != (by > py) && px < (bx - ax) * (py - ay) / (by - ay) + ax {
            inside = !inside;
        }
    }
    inside
}

/// Distance from a segment to a filled polygon; zero when they meet.
fn seg_polygon(a: Point, b: Point, poly: &[Point]) -> f64 {
    if in_polygon(a, poly) || in_polygon(b, poly) {
        return 0.0;
    }
    (0..poly.len())
        .map(|i| seg_seg(a, b, poly[i], poly[(i + 1) % poly.len()]))
        .fold(f64::INFINITY, f64::min)
}

/// Copper that a new track or via must keep clear of.
enum Shape {
    /// A pad's exact outline and the box around it.
    Polygon(Vec<Point>, Rect),
    /// A pad's copper box (or a point with a radius when its size is unknown).
    Box(Rect),
    Disc(Point, f64),
    Line(Point, Point, f64),
}

struct Obstacle {
    net: String,
    /// The copper layers it is on; empty for every layer.
    layers: Vec<String>,
    shape: Shape,
    clearance: Nm,
    what: String,
}

impl Obstacle {
    fn on(&self, layer: &str) -> bool {
        self.layers.is_empty() || self.layers.iter().any(|l| l == layer)
    }

    /// Distance from the copper's edge to the segment's centre line (nm).
    fn to_segment(&self, a: Point, b: Point) -> f64 {
        match &self.shape {
            Shape::Polygon(poly, around) => {
                let far = seg_rect(a, b, *around);
                if far > NEAR_NM {
                    far
                } else {
                    seg_polygon(a, b, poly)
                }
            }
            Shape::Box(r) => seg_rect(a, b, *r),
            Shape::Disc(c, radius) => point_seg(*c, a, b) - radius,
            Shape::Line(p, q, half) => seg_seg(a, b, *p, *q) - half,
        }
    }

    fn to_point(&self, c: Point) -> f64 {
        match &self.shape {
            Shape::Polygon(..) => self.to_segment(c, c),
            Shape::Box(r) => point_rect(c, *r),
            Shape::Disc(o, radius) => {
                let (dx, dy) = sub(c, *o);
                dx.hypot(dy) - radius
            }
            Shape::Line(p, q, half) => point_seg(c, *p, *q) - half,
        }
    }
}

fn obstacles(board: &Board, rules: &BoardRules) -> Vec<Obstacle> {
    let mut out = Vec::new();
    for f in &board.footprints {
        for p in &f.pads {
            let shape = match p.copper() {
                Some(r) => Shape::Box(r),
                None => Shape::Disc(p.at, 500_000.0),
            };
            let through = p.kind == "thru_hole" || p.kind == "np_thru_hole";
            let clearance = if p.kind == "np_thru_hole" {
                Nm(rules.of(&p.net).clearance.0.max(rules.hole_clearance.0))
            } else {
                rules.of(&p.net).clearance
            };
            let what = if p.number.is_empty() {
                format!("{} (hole)", f.reference)
            } else {
                format!("{}.{}", f.reference, p.number)
            };
            // The exact outline on each layer it was read for (one obstacle for equal ones), the
            // box on the others.
            let mut exact: Vec<(&Vec<Point>, Vec<String>)> = Vec::new();
            for (layer, poly) in p.outlines.iter().filter(|(_, poly)| poly.len() >= 3) {
                match exact.iter_mut().find(|(q, _)| *q == poly) {
                    Some((_, layers)) => layers.push(layer.clone()),
                    None => exact.push((poly, vec![layer.clone()])),
                }
            }
            let boxed: Option<Vec<String>> = if exact.is_empty() {
                Some(if through { vec![] } else { p.layers.clone() })
            } else {
                let all = if through { &board.copper_layers } else { &p.layers };
                let left: Vec<String> = all
                    .iter()
                    .filter(|l| !exact.iter().any(|(_, layers)| layers.contains(l)))
                    .cloned()
                    .collect();
                (!left.is_empty()).then_some(left)
            };
            for (poly, layers) in exact {
                let around = Rect::from_points(poly.iter().copied()).expect("three points or more");
                out.push(Obstacle {
                    net: p.net.clone(),
                    layers,
                    shape: Shape::Polygon(poly.clone(), around),
                    clearance,
                    what: what.clone(),
                });
            }
            if let Some(layers) = boxed {
                out.push(Obstacle {
                    net: p.net.clone(),
                    layers,
                    shape,
                    clearance,
                    what,
                });
            }
        }
    }
    for t in &board.tracks {
        out.push(Obstacle {
            net: t.net.clone(),
            layers: vec![t.layer.clone()],
            shape: Shape::Line(t.start, t.end, t.width.0 as f64 / 2.0),
            clearance: rules.of(&t.net).clearance,
            what: format!("the {} track at {}", t.net, fmt_pt(t.start)),
        });
    }
    for v in &board.vias {
        out.push(Obstacle {
            net: v.net.clone(),
            layers: vec![],
            shape: Shape::Disc(v.at, v.diameter.0 as f64 / 2.0),
            clearance: rules.of(&v.net).clearance,
            what: format!("the {} via at {}", v.net, fmt_pt(v.at)),
        });
    }
    out
}

/// A segment or via of the plan, before it becomes an operation.
#[derive(Debug, Clone)]
enum Piece {
    Track { a: Point, b: Point, layer: String },
    Via { at: Point },
}

/// Why a piece cannot be placed, and the item in the way when there is one.
struct Conflict {
    reason: String,
    /// What it is and its net.
    item: Option<(String, String)>,
}

impl From<String> for Conflict {
    fn from(reason: String) -> Self {
        Conflict { reason, item: None }
    }
}

struct Checker<'a> {
    obstacles: Vec<Obstacle>,
    outline: Option<Rect>,
    rules: &'a BoardRules,
}

impl Checker<'_> {
    /// The first conflict of a candidate route, in words.
    fn conflict(&self, net: &str, width: Nm, via: (Nm, Nm), pieces: &[Piece]) -> Option<Conflict> {
        let own = self.rules.of(net).clearance;
        let half = width.0 as f64 / 2.0;
        let vr = via.0 .0 as f64 / 2.0;
        for piece in pieces {
            // The board edge.
            if let Some(o) = self.outline {
                let keep = self.rules.copper_edge_clearance.0 as f64;
                let pts: Vec<(Point, f64)> = match piece {
                    Piece::Track { a, b, .. } => vec![(*a, half), (*b, half)],
                    Piece::Via { at } => vec![(*at, vr)],
                };
                for (p, r) in pts {
                    let gap = [
                        p.x.0 - o.min.x.0,
                        o.max.x.0 - p.x.0,
                        p.y.0 - o.min.y.0,
                        o.max.y.0 - p.y.0,
                    ]
                    .into_iter()
                    .min()
                    .unwrap_or(0) as f64
                        - r;
                    if gap < keep - 1.0 {
                        return Some(
                            format!(
                                "copper at {} is {:.2} mm from the board edge; it needs {:.2} mm",
                                fmt_pt(p),
                                gap.max(0.0) / 1e6,
                                keep / 1e6
                            )
                            .into(),
                        );
                    }
                }
            }
            for o in self.obstacles.iter().filter(|o| o.net != net) {
                let need = own.0.max(o.clearance.0) as f64;
                let (gap, layer_ok, desc) = match piece {
                    Piece::Track { a, b, layer } => (
                        o.to_segment(*a, *b) - half,
                        o.on(layer),
                        format!("the track {} to {} on {layer}", fmt_pt(*a), fmt_pt(*b)),
                    ),
                    Piece::Via { at } => (o.to_point(*at) - vr, true, format!("the via at {}", fmt_pt(*at))),
                };
                if layer_ok && gap < need - 1.0 {
                    return Some(Conflict {
                        reason: format!(
                            "{desc} comes {:.2} mm from {} (net '{}'); the clearance is {:.2} mm",
                            gap.max(0.0) / 1e6,
                            o.what,
                            o.net,
                            need / 1e6
                        ),
                        item: Some((o.what.clone(), o.net.clone())),
                    });
                }
            }
        }
        None
    }

    /// The route's pieces become obstacles for the routes after it.
    fn add(&mut self, net: &str, width: Nm, via: Nm, pieces: &[Piece]) {
        for piece in pieces {
            self.obstacles.push(match piece {
                Piece::Track { a, b, layer } => Obstacle {
                    net: net.to_owned(),
                    layers: vec![layer.clone()],
                    shape: Shape::Line(*a, *b, width.0 as f64 / 2.0),
                    clearance: self.rules.of(net).clearance,
                    what: format!("the planned {net} track at {}", fmt_pt(*a)),
                },
                Piece::Via { at } => Obstacle {
                    net: net.to_owned(),
                    layers: vec![],
                    shape: Shape::Disc(*at, via.0 as f64 / 2.0),
                    clearance: self.rules.of(net).clearance,
                    what: format!("the planned {net} via at {}", fmt_pt(*at)),
                },
            });
        }
    }
}

/// Checks single vias against the board as routes are checked (Phase 15.5, stitching): other nets'
/// pads, tracks, vias, and holes at the larger of the two clearances, and the board edge.
pub struct ViaChecker<'a> {
    checker: Checker<'a>,
}

impl<'a> ViaChecker<'a> {
    pub fn new(board: &Board, rules: &'a BoardRules) -> ViaChecker<'a> {
        ViaChecker {
            checker: Checker {
                obstacles: obstacles(board, rules),
                outline: board.outline,
                rules,
            },
        }
    }

    /// The first conflict of a via of `net` at `at` (diameter, drill), in words.
    pub fn conflict(&self, net: &str, at: Point, via: (Nm, Nm)) -> Option<String> {
        self.checker
            .conflict(net, Nm(0), via, &[Piece::Via { at }])
            .map(|c| c.reason)
    }

    /// A planned via becomes an obstacle for other nets.
    pub fn add(&mut self, net: &str, at: Point, diameter: Nm) {
        self.checker.add(net, Nm(0), diameter, &[Piece::Via { at }]);
    }
}

/// The path a route takes: the shortest clear candidate.
struct Chosen {
    length: f64,
    shape: &'static str,
    path: Vec<Point>,
    layers: Vec<String>,
    pieces: Vec<Piece>,
    planes: Vec<PlaneTie>,
}

/// The paths tried between two points, shortest kinds first.
fn simple_paths(a: Point, b: Point) -> Vec<(&'static str, Vec<Point>)> {
    let (dx, dy) = (b.x.0 - a.x.0, b.y.0 - a.y.0);
    let mut out = vec![("straight", vec![a, b])];
    if dx != 0 && dy != 0 {
        let d = dx.abs().min(dy.abs());
        let diag = Point::new(Nm(dx.signum() * d), Nm(dy.signum() * d));
        out.push(("dogleg", vec![a, a + diag, b]));
        out.push(("dogleg", vec![a, b - diag, b]));
        out.push(("l_shape", vec![a, Point::new(b.x, a.y), b]));
        out.push(("l_shape", vec![a, Point::new(a.x, b.y), b]));
    }
    // Drop zero-length legs (a dogleg on a 45° line is straight).
    for (_, pts) in &mut out {
        pts.dedup();
    }
    out
}

fn length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|w| {
            let (dx, dy) = sub(w[1], w[0]);
            dx.hypot(dy)
        })
        .sum()
}

/// Plans the routes; refuses the whole plan if any route cannot keep its clearance.
pub fn plan_routes(
    board: &Board,
    rules: &BoardRules,
    requests: &[RouteRequest],
) -> Result<(BoardEditPlan, Vec<RouteSummary>), ToolError> {
    plan_routes_with(board, rules, &[], requests, false).map(|p| (p.plan, p.routes))
}

/// The layers, other than `from`, where the net's pour has copper at a point: by the fills when
/// the net has any, else by the box of the zones' outlines.
fn plane_layers(board: &Board, fills: &[ZoneFill], net: &str, at: Point, from: &str) -> Vec<String> {
    let own: Vec<&ZoneFill> = fills.iter().filter(|f| f.net == net).collect();
    let mut layers: Vec<String> = if own.is_empty() {
        board
            .zones
            .iter()
            .filter(|z| z.net == net && z.bounds.is_some_and(|b| b.contains(at)))
            .flat_map(|z| z.layers.iter().cloned())
            .collect()
    } else {
        own.iter().filter(|f| f.covers(at)).map(|f| f.layer.clone()).collect()
    };
    layers.retain(|l| l != from);
    layers.sort();
    layers.dedup();
    layers
}

/// As [`plan_routes`], with the pours' copper for `plane` points, and with `skip_blocked` the
/// routes that cannot keep their clearance left out and reported instead of refusing them all. A
/// request that makes no sense (an unknown pad, a short) is refused either way.
pub fn plan_routes_with(
    board: &Board,
    rules: &BoardRules,
    fills: &[ZoneFill],
    requests: &[RouteRequest],
    skip_blocked: bool,
) -> Result<RoutePlan, ToolError> {
    if requests.is_empty() {
        return Err(bad("nothing to route; give at least one route"));
    }
    let outer = |l: &str| board.copper_layers.iter().any(|c| c == l);
    // KiCad lists the outer layers first, not in stack order, so they are taken by name.
    let front = "F.Cu".to_owned();
    let back = "B.Cu".to_owned();
    let mut checker = Checker {
        obstacles: obstacles(board, rules),
        outline: board.outline,
        rules,
    };
    let mut expected = board.clone();
    let mut operations = Vec::new();
    let mut summaries = Vec::new();
    let mut refused: Vec<RefusedRoute> = Vec::new();
    let mut warnings = Vec::new();

    for (n, req) in requests.iter().enumerate() {
        let label = format!("route {}", n + 1);
        if req.points.len() < 2 {
            return Err(bad(format!("{label}: give at least two points")));
        }
        // Resolve the points.
        let mut pts: Vec<(Point, Option<&crate::board::BoardPad>, String)> = Vec::new();
        for p in &req.points {
            match &p.at {
                RouteEnd::At(at) => pts.push((*at, None, fmt_pt(*at))),
                RouteEnd::Pad { reference, number } => {
                    let f = board
                        .footprints
                        .iter()
                        .find(|f| &f.reference == reference)
                        .ok_or_else(|| {
                            ToolError::new(
                                ErrorCode::SymbolNotFound,
                                format!("{label}: no footprint {reference} on the board"),
                            )
                        })?;
                    let pad = f.pads.iter().find(|q| &q.number == number).ok_or_else(|| {
                        ToolError::new(
                            ErrorCode::SymbolNotFound,
                            format!("{label}: {reference} has no pad {number}"),
                        )
                    })?;
                    pts.push((pad.at, Some(pad), format!("{reference}.{number}")));
                }
            }
        }
        // The net.
        let pad_nets: Vec<(&String, &str)> = pts
            .iter()
            .filter_map(|(_, pad, name)| pad.map(|p| (name, p.net.as_str())))
            .collect();
        let plane = req.points.iter().find_map(|p| p.plane.as_ref());
        let net = match (&req.net, pad_nets.first(), plane) {
            (Some(n), ..) => n.clone(),
            (None, Some((_, n)), _) => (*n).to_owned(),
            (None, None, Some(n)) => n.clone(),
            (None, None, None) => return Err(bad(format!("{label}: give the net, or start or end at a pad"))),
        };
        if net.is_empty() {
            return Err(bad(format!(
                "{label}: the pad is on no net; a track there would connect nothing"
            )));
        }
        if !board.nets.iter().any(|x| x == &net) {
            return Err(bad(format!(
                "{label}: the board has no net '{net}' (use pcb_list_nets)"
            )));
        }
        for (name, pn) in &pad_nets {
            if *pn != net {
                return Err(bad(format!(
                    "{label}: {name} is on net '{pn}', the route is for '{net}'; a track would short them"
                )));
            }
        }
        if let Some(other) = req.points.iter().filter_map(|p| p.plane.as_ref()).find(|n| **n != net) {
            return Err(bad(format!(
                "{label}: to_plane is '{other}', the route is for '{net}'; a via there would short them"
            )));
        }
        let class = rules.of(&net);
        let width = req.width.unwrap_or(class.track_width);
        if width < rules.min_track_width || width.0 <= 0 {
            return Err(bad(format!(
                "{label}: a {:.2} mm track is below the board's minimum of {:.2} mm",
                mm(width.0),
                mm(rules.min_track_width.0)
            )));
        }
        let via = (
            req.via_diameter.unwrap_or(class.via_diameter),
            req.via_drill.unwrap_or(class.via_drill),
        );
        if via.1 .0 <= 0 || via.1 >= via.0 {
            return Err(bad(format!(
                "{label}: a via of {:.2} mm with a {:.2} mm drill; the drill must be above zero and smaller than the diameter",
                mm(via.0 .0),
                mm(via.1 .0)
            )));
        }
        // Layers: the asked one, else the first point's, else a layer every pad of the route is
        // on, front first.
        let reaches = |pad: Option<&crate::board::BoardPad>, layer: &str| {
            pad.is_none_or(|p| p.kind == "thru_hole" || p.layers.is_empty() || p.on_layer(layer))
        };
        for l in req
            .points
            .iter()
            .filter_map(|p| p.layer.as_deref())
            .chain(req.layer.as_deref())
        {
            if !outer(l) {
                return Err(bad(format!(
                    "{label}: '{l}' is not a copper layer of this board ({})",
                    board.copper_layers.join(", ")
                )));
            }
        }
        let start = req
            .points
            .first()
            .and_then(|p| p.layer.clone())
            .or_else(|| req.layer.clone());

        let auto = req.points.len() == 2 && req.points.iter().all(|p| p.layer.is_none());
        let candidates: Vec<(&'static str, Vec<Point>, Vec<String>)> = if auto {
            let (a, b) = (pts[0].0, pts[1].0);
            let mut layers: Vec<String> = match &start {
                Some(l) => vec![l.clone()],
                None => vec![front.clone(), back.clone()],
            };
            layers.dedup();
            layers.retain(|l| reaches(pts[0].1, l) && reaches(pts[1].1, l));
            if layers.is_empty() {
                return Err(bad(format!(
                    "{label}: {} and {} share no copper layer{}; give a point with a layer to change layer through a via",
                    pts[0].2,
                    pts[1].2,
                    start.as_ref().map(|l| format!(" with {l}")).unwrap_or_default()
                )));
            }
            let mut c = Vec::new();
            for l in &layers {
                for (shape, path) in simple_paths(a, b) {
                    let n = path.len() - 1;
                    c.push((shape, path, vec![l.clone(); n]));
                }
            }
            c
        } else {
            // As given: each point's layer holds until the next point names another.
            let mut layer = start.clone().unwrap_or_else(|| {
                if reaches(pts[0].1, &front) {
                    front.clone()
                } else {
                    back.clone()
                }
            });
            let mut layers = Vec::new();
            for p in &req.points[..req.points.len() - 1] {
                if let Some(l) = &p.layer {
                    layer = l.clone();
                }
                layers.push(layer.clone());
            }
            vec![("as_given", pts.iter().map(|(p, _, _)| *p).collect(), layers)]
        };

        // Build each candidate's pieces and keep the shortest clear one.
        let mut best: Option<Chosen> = None;
        let mut first_problem: Option<Conflict> = None;
        for (shape, path, layers) in candidates {
            let mut pieces = Vec::new();
            let mut problem: Option<Conflict> = None;
            let mut planes = Vec::new();
            // The asked point at each corner of the path: every one when given, else the two ends.
            let last = path.len() - 1;
            let point_at = |k: usize| -> Option<usize> {
                match (auto, k) {
                    (false, k) => Some(k),
                    (true, 0) => Some(0),
                    (true, k) if k == last => Some(1),
                    _ => None,
                }
            };
            for (i, w) in path.windows(2).enumerate() {
                let layer = &layers[i];
                // A leg that starts or ends on a pad must be on one of its layers.
                for k in [i, i + 1] {
                    if let Some(idx) = point_at(k) {
                        if !reaches(pts[idx].1, layer) {
                            problem = Some(format!(
                                "{} is not on {layer}; give that point the pad's layer, or route to it on its own layer",
                                pts[idx].2
                            ).into());
                        }
                    }
                }
                // The via at the start of this leg, and after the last leg the one at its end.
                let mut via_at = |k: usize, at: Point, arriving: Option<&str>, leaving: Option<&str>| {
                    let idx = point_at(k);
                    let pad = idx.and_then(|idx| pts[idx].1);
                    let mut wanted = matches!((arriving, leaving), (Some(a), Some(b)) if a != b);
                    if idx.is_some_and(|idx| req.points[idx].plane.is_some()) {
                        let on = arriving.or(leaving).unwrap_or(layer);
                        let met = plane_layers(board, fills, &net, at, on);
                        if met.is_empty() {
                            problem.get_or_insert_with(|| {
                                Conflict::from(format!(
                                    "'{net}' has no pour at {} on a layer other than {on}; pour it there first (pcb_zone_plan), or move the point",
                                    fmt_pt(at)
                                ))
                            });
                        }
                        planes.push(PlaneTie {
                            x_mm: (at.x.0 as f64 / 1e3).round() / 1e3,
                            y_mm: (at.y.0 as f64 / 1e3).round() / 1e3,
                            layers: met,
                        });
                        wanted = true;
                    }
                    if !wanted || pad.is_some_and(|p| p.kind == "thru_hole") {
                        return None;
                    }
                    Some(Piece::Via { at })
                };
                let arriving = i.checked_sub(1).map(|j| layers[j].as_str());
                let before = via_at(i, w[0], arriving, Some(layer));
                let after = if i + 1 == last {
                    let end = req.points.last().and_then(|p| p.layer.as_deref());
                    via_at(last, w[1], Some(layer), end)
                } else {
                    None
                };
                pieces.extend(before);
                pieces.push(Piece::Track {
                    a: w[0],
                    b: w[1],
                    layer: layer.clone(),
                });
                pieces.extend(after);
            }
            if problem.is_none() {
                problem = checker.conflict(&net, width, via, &pieces);
            }
            match problem {
                Some(p) => {
                    first_problem.get_or_insert(p);
                }
                None => {
                    let len = length(&path);
                    if best.as_ref().is_none_or(|b| len < b.length - 1.0) {
                        best = Some(Chosen {
                            length: len,
                            shape,
                            path,
                            layers,
                            pieces,
                            planes,
                        });
                    }
                }
            }
        }
        let Some(Chosen {
            length: len,
            shape,
            path,
            layers,
            pieces,
            planes,
        }) = best
        else {
            let why = first_problem.unwrap_or_else(|| Conflict::from("no path".to_owned()));
            let (blocked_by, blocked_by_net) = why.item.unzip();
            refused.push(RefusedRoute {
                route: n + 1,
                net,
                from: pts[0].2.clone(),
                to: pts[pts.len() - 1].2.clone(),
                reason: format!(
                    "{}{}",
                    why.reason,
                    if auto {
                        "; no straight, 45° or L path is clear: give waypoints"
                    } else {
                        ""
                    }
                ),
                blocked_by,
                blocked_by_net,
            });
            continue;
        };
        checker.add(&net, width, via.0, &pieces);
        let mut vias = 0;
        for piece in &pieces {
            match piece {
                Piece::Track { a, b, layer } => {
                    operations.push(BoardOp::AddTrack {
                        net: net.clone(),
                        start: *a,
                        end: *b,
                        width,
                        layer: layer.clone(),
                        locked: req.locked,
                    });
                    expected.tracks.push(BoardTrack {
                        id: String::new(),
                        start: *a,
                        end: *b,
                        width,
                        layer: layer.clone(),
                        net: net.clone(),
                        locked: req.locked,
                    });
                }
                Piece::Via { at } => {
                    vias += 1;
                    if let Some((_, _, name)) = pts.iter().find(|(p, pad, _)| p == at && pad.is_some()) {
                        warnings.push(format!(
                            "{label}: the via is in the pad {name}; solder can run into it unless the board house fills and caps it"
                        ));
                    }
                    operations.push(BoardOp::AddVia {
                        net: net.clone(),
                        at: *at,
                        diameter: via.0,
                        drill: via.1,
                        locked: req.locked,
                    });
                    expected.vias.push(BoardVia {
                        id: String::new(),
                        at: *at,
                        diameter: via.0,
                        drill: via.1,
                        net: net.clone(),
                        locked: req.locked,
                    });
                }
            }
        }
        let mut used = layers.clone();
        used.dedup();
        summaries.push(RouteSummary {
            net: net.clone(),
            shape,
            layers: used,
            segments: path.len() - 1,
            vias,
            length_mm: (len / 1e4).round() / 100.0,
            width_mm: mm(width.0),
            pads: pts.iter().filter(|p| p.1.is_some()).map(|p| p.2.clone()).collect(),
            planes,
        });
    }
    if !refused.is_empty() && (!skip_blocked || summaries.is_empty()) {
        let list: Vec<String> = refused
            .iter()
            .map(|r| format!("route {} ({}, {} to {}): {}", r.route, r.net, r.from, r.to, r.reason))
            .collect();
        return Err(bad(format!(
            "{} of {} route(s) cannot keep their clearance; nothing was planned: {}",
            refused.len(),
            requests.len(),
            list.join(" | ")
        )));
    }
    if !refused.is_empty() {
        warnings.push(format!(
            "{} of {} route(s) are left out of the plan (listed under refused); the others are planned",
            refused.len(),
            requests.len()
        ));
    }
    Ok(RoutePlan {
        plan: BoardEditPlan {
            kind: "route",
            operations,
            before: measure(board),
            after: measure(&expected),
            warnings,
            expected,
        },
        routes: summaries,
        refused,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardFootprint, BoardPad};

    fn p(x: f64, y: f64) -> Point {
        Point::from_mm(x, y).unwrap()
    }

    fn pad(number: &str, at: Point, net: &str, layer: &str) -> BoardPad {
        BoardPad {
            number: number.into(),
            kind: "smd".into(),
            at,
            net: net.into(),
            size: Some((Nm(1_000_000), Nm(1_000_000))),
            angle_deg: 0.0,
            layers: vec![layer.into()],
            ..Default::default()
        }
    }

    fn fp(reference: &str, pads: Vec<BoardPad>) -> BoardFootprint {
        BoardFootprint {
            id: reference.into(),
            reference: reference.into(),
            value: String::new(),
            lib_id: "L:F".into(),
            layer: "F.Cu".into(),
            position: pads[0].at,
            rotation_deg: 0.0,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads,
            courtyard: None,
            courtyard_local: None,
        }
    }

    /// R1.1 (A) at (10, 10) and R2.1 (A) at (20, 10); R1.2 (B) at (10, 14), R2.2 (B) at (20, 14).
    fn board() -> Board {
        Board {
            footprints: vec![
                fp(
                    "R1",
                    vec![
                        pad("1", p(10.0, 10.0), "A", "F.Cu"),
                        pad("2", p(10.0, 14.0), "B", "F.Cu"),
                    ],
                ),
                fp(
                    "R2",
                    vec![
                        pad("1", p(20.0, 10.0), "A", "F.Cu"),
                        pad("2", p(20.0, 14.0), "B", "F.Cu"),
                    ],
                ),
            ],
            nets: vec!["A".into(), "B".into(), "C".into()],
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            outline: Rect::from_points([p(0.0, 0.0), p(30.0, 30.0)]),
            ..Default::default()
        }
    }

    fn rules() -> BoardRules {
        BoardRules {
            copper_edge_clearance: Nm(500_000),
            min_track_width: Nm(150_000),
            ..Default::default()
        }
    }

    fn pads(a: &str, b: &str) -> RouteRequest {
        let end = |s: &str| {
            let (r, n) = s.split_once('.').unwrap();
            RoutePoint {
                at: RouteEnd::Pad {
                    reference: r.into(),
                    number: n.into(),
                },
                layer: None,
                plane: None,
            }
        };
        RouteRequest {
            points: vec![end(a), end(b)],
            ..Default::default()
        }
    }

    #[test]
    fn a_clear_pair_of_pads_is_joined_straight_at_the_class_width() {
        let (plan, s) = plan_routes(&board(), &rules(), &[pads("R1.1", "R2.1")]).unwrap();
        assert_eq!(s[0].shape, "straight");
        assert_eq!(s[0].net, "A");
        assert_eq!(s[0].length_mm, 10.0);
        assert!(
            matches!(&plan.operations[0], BoardOp::AddTrack { width, layer, .. } if *width == Nm(200_000) && layer == "F.Cu")
        );
        assert_eq!(plan.expected.tracks.len(), 1);
    }

    #[test]
    fn a_track_that_would_cross_another_net_goes_around_or_is_refused() {
        // R1.1 to R2.2 diagonally: the straight line passes nothing, but put a C pad in the way.
        let mut b = board();
        b.footprints.push(fp("X1", vec![pad("1", p(15.0, 12.0), "C", "F.Cu")]));
        let (_, s) = plan_routes(&b, &rules(), &[pads("R1.2", "R2.2")]).unwrap();
        assert_eq!(s[0].shape, "straight", "y = 14 passes 1.5 mm from X1.1");
        let r = RouteRequest {
            net: Some("A".into()),
            points: vec![
                RoutePoint {
                    at: RouteEnd::At(p(5.0, 12.0)),
                    layer: Some("F.Cu".into()),
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::At(p(25.0, 12.0)),
                    layer: None,
                    plane: None,
                },
            ],
            ..Default::default()
        };
        let err = plan_routes(&b, &rules(), &[r]).unwrap_err();
        assert!(err.message.contains("X1.1"), "{}", err.message);
        // The same on the back is clear: X1 is a front pad.
        let mut on_back = pads("R1.1", "R2.1");
        on_back.points[0].layer = None;
        on_back.layer = Some("B.Cu".into());
        let err = plan_routes(&b, &rules(), &[on_back]).unwrap_err();
        assert!(err.message.contains("share no copper layer"), "{}", err.message);
    }

    #[test]
    fn a_route_around_an_obstacle_is_found_when_one_is_clear() {
        let mut b = board();
        // On the straight line from R1.1 (10, 10) to (24, 20), clear of the 45° dogleg.
        b.footprints.push(fp("X1", vec![pad("1", p(17.0, 15.0), "C", "F.Cu")]));
        let mut r = pads("R1.1", "R2.2");
        r.net = Some("A".into());
        // R2.2 is on B: that would short; refused.
        assert!(plan_routes(&b, &rules(), &[r]).is_err());
        // From R1.1 to a place below-right, around X1.
        let req = RouteRequest {
            net: None,
            points: vec![
                RoutePoint {
                    at: RouteEnd::Pad {
                        reference: "R1".into(),
                        number: "1".into(),
                    },
                    layer: None,
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::At(p(24.0, 20.0)),
                    layer: None,
                    plane: None,
                },
            ],
            ..Default::default()
        };
        let (_, s) = plan_routes(&b, &rules(), &[req]).unwrap();
        assert_eq!(s[0].shape, "dogleg", "the straight line passes X1");
    }

    #[test]
    fn a_layer_change_places_a_via_from_the_class() {
        let req = RouteRequest {
            net: None,
            points: vec![
                RoutePoint {
                    at: RouteEnd::Pad {
                        reference: "R1".into(),
                        number: "1".into(),
                    },
                    layer: Some("F.Cu".into()),
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::At(p(10.0, 5.0)),
                    layer: Some("B.Cu".into()),
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::At(p(20.0, 5.0)),
                    layer: Some("F.Cu".into()),
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::Pad {
                        reference: "R2".into(),
                        number: "1".into(),
                    },
                    layer: None,
                    plane: None,
                },
            ],
            ..Default::default()
        };
        let (plan, s) = plan_routes(&board(), &rules(), &[req]).unwrap();
        assert_eq!((s[0].segments, s[0].vias), (3, 2));
        assert!(plan.operations.iter().any(
            |o| matches!(o, BoardOp::AddVia { at, diameter, .. } if *at == p(10.0, 5.0) && *diameter == Nm(600_000))
        ));
    }

    #[test]
    fn wrong_nets_edges_widths_and_unknown_pads_are_refused() {
        let b = board();
        assert!(plan_routes(&b, &rules(), &[pads("R1.1", "R2.2")])
            .unwrap_err()
            .message
            .contains("short"));
        assert_eq!(
            plan_routes(&b, &rules(), &[pads("R1.1", "R9.1")]).unwrap_err().code,
            ErrorCode::SymbolNotFound
        );
        let mut thin = pads("R1.1", "R2.1");
        thin.width = Some(Nm(100_000));
        assert!(plan_routes(&b, &rules(), &[thin])
            .unwrap_err()
            .message
            .contains("minimum"));
        let edge = RouteRequest {
            net: Some("A".into()),
            points: vec![
                RoutePoint {
                    at: RouteEnd::At(p(0.2, 5.0)),
                    layer: None,
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::At(p(0.2, 9.0)),
                    layer: None,
                    plane: None,
                },
            ],
            ..Default::default()
        };
        assert!(plan_routes(&b, &rules(), &[edge]).unwrap_err().message.contains("edge"));
    }

    #[test]
    fn routes_in_one_plan_keep_clear_of_each_other() {
        // A from R1.1 straight down to (10, 20) on F.Cu, then B from (5, 15) to (15, 15) crosses it.
        let a = RouteRequest {
            net: Some("A".into()),
            points: vec![
                RoutePoint {
                    at: RouteEnd::At(p(8.0, 16.0)),
                    layer: Some("F.Cu".into()),
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::At(p(8.0, 24.0)),
                    layer: None,
                    plane: None,
                },
            ],
            ..Default::default()
        };
        let b_route = RouteRequest {
            net: Some("B".into()),
            points: vec![
                RoutePoint {
                    at: RouteEnd::At(p(4.0, 20.0)),
                    layer: Some("F.Cu".into()),
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::At(p(12.0, 20.0)),
                    layer: None,
                    plane: None,
                },
            ],
            ..Default::default()
        };
        let err = plan_routes(&board(), &rules(), &[a.clone(), b_route.clone()]).unwrap_err();
        assert!(err.message.contains("planned A track"), "{}", err.message);
        // On different layers they pass.
        let mut b2 = b_route;
        b2.points[0].layer = Some("B.Cu".into());
        assert!(plan_routes(&board(), &rules(), &[a, b2]).is_ok());
    }

    #[test]
    fn a_mounting_hole_keeps_the_board_hole_clearance() {
        let mut b = board();
        let mut hole = pad("", p(20.0, 20.0), "", "F.Cu");
        hole.kind = "np_thru_hole".into();
        hole.size = Some((Nm(3_200_000), Nm(3_200_000)));
        b.footprints.push(fp("H1", vec![hole]));
        let mut r = rules();
        r.hole_clearance = Nm(250_000);
        // Track edge 0.21 mm below the hole: clear of 0.2, inside 0.25.
        let y = 20.0 + 1.6 + 0.21 + 0.1;
        let req = RouteRequest {
            net: Some("A".into()),
            points: vec![
                RoutePoint {
                    at: RouteEnd::At(p(15.0, y)),
                    layer: Some("F.Cu".into()),
                    plane: None,
                },
                RoutePoint {
                    at: RouteEnd::At(p(25.0, y)),
                    layer: None,
                    plane: None,
                },
            ],
            ..Default::default()
        };
        let err = plan_routes(&b, &r, std::slice::from_ref(&req)).unwrap_err();
        assert!(
            err.message.contains("H1 (hole)") && err.message.contains("0.25"),
            "{}",
            err.message
        );
        r.hole_clearance = Nm(0);
        assert!(plan_routes(&b, &r, &[req]).is_ok());
    }

    #[test]
    fn geometry() {
        assert_eq!(point_seg(p(0.0, 1.0), p(-1.0, 0.0), p(1.0, 0.0)), 1e6);
        assert_eq!(seg_seg(p(0.0, -1.0), p(0.0, 1.0), p(-1.0, 0.0), p(1.0, 0.0)), 0.0);
        let r = Rect::from_points([p(0.0, 0.0), p(1.0, 1.0)]).unwrap();
        assert_eq!(seg_rect(p(2.0, -1.0), p(2.0, 2.0), r), 1e6);
        assert_eq!(seg_rect(p(-1.0, 0.5), p(2.0, 0.5), r), 0.0);
        assert_eq!(point_rect(p(4.0, 5.0), r), 5e6);
    }

    fn at(x: f64, y: f64, layer: Option<&str>, plane: Option<&str>) -> RoutePoint {
        RoutePoint {
            at: RouteEnd::At(p(x, y)),
            layer: layer.map(Into::into),
            plane: plane.map(Into::into),
        }
    }

    fn from_pad(reference: &str, number: &str) -> RoutePoint {
        RoutePoint {
            at: RouteEnd::Pad {
                reference: reference.into(),
                number: number.into(),
            },
            layer: None,
            plane: None,
        }
    }

    #[test]
    fn a_blocked_route_is_left_out_when_asked_and_the_rest_planned() {
        let mut b = board();
        b.footprints.push(fp("X1", vec![pad("1", p(15.0, 10.0), "C", "F.Cu")]));
        // R1.1 to R2.1 runs through X1; R1.2 to R2.2 is clear.
        let requests = [pads("R1.1", "R2.1"), pads("R1.2", "R2.2")];
        assert!(plan_routes(&b, &rules(), &requests)
            .unwrap_err()
            .message
            .contains("1 of 2 route(s)"));
        let r = plan_routes_with(&b, &rules(), &[], &requests, true).unwrap();
        assert_eq!(r.routes.len(), 1);
        assert_eq!(r.routes[0].net, "B");
        assert_eq!(r.plan.expected.tracks.len(), 1);
        assert_eq!((r.refused[0].route, r.refused[0].net.as_str()), (1, "A"));
        assert_eq!(r.refused[0].blocked_by.as_deref(), Some("X1.1"));
        assert_eq!(r.refused[0].blocked_by_net.as_deref(), Some("C"));
        assert!(r.plan.warnings[0].contains("1 of 2"), "{:?}", r.plan.warnings);
        // Nothing left to plan, or a request that makes no sense, is still refused.
        assert!(plan_routes_with(&b, &rules(), &[], &requests[..1], true).is_err());
        let bad = [pads("R1.1", "R9.1"), pads("R1.2", "R2.2")];
        assert!(plan_routes_with(&b, &rules(), &[], &bad, true).is_err());
    }

    /// The board with four copper layers and a filled pour of A on In1.Cu, x from 0 to 15.
    fn with_plane() -> (Board, Vec<ZoneFill>) {
        let mut b = board();
        // KiCad's own order.
        b.copper_layers = ["F.Cu", "B.Cu", "In1.Cu", "In2.Cu"].map(Into::into).to_vec();
        let fill = ZoneFill {
            id: "z".into(),
            name: String::new(),
            net: "A".into(),
            layer: "In1.Cu".into(),
            pieces: vec![vec![p(0.0, 0.0), p(15.0, 0.0), p(15.0, 30.0), p(0.0, 30.0)]],
            holes: vec![vec![]],
        };
        (b, vec![fill])
    }

    #[test]
    fn a_pad_is_tied_to_a_plane_with_one_via_of_the_asked_size() {
        let (b, fills) = with_plane();
        let req = |x: f64| RouteRequest {
            points: vec![from_pad("R1", "1"), at(x, 8.0, None, Some("A"))],
            via_diameter: Some(Nm(450_000)),
            via_drill: Some(Nm(200_000)),
            ..Default::default()
        };
        let r = plan_routes_with(&b, &rules(), &fills, &[req(10.0)], false).unwrap();
        assert_eq!((r.routes[0].segments, r.routes[0].vias), (1, 1));
        assert_eq!(r.routes[0].layers, ["F.Cu"]);
        assert_eq!(r.routes[0].planes[0].layers, ["In1.Cu"]);
        assert!(r.plan.operations.iter().any(|o| matches!(
            o,
            BoardOp::AddVia { at, diameter, drill, .. }
                if *at == p(10.0, 8.0) && *diameter == Nm(450_000) && *drill == Nm(200_000)
        )));
        assert!(r.plan.warnings.is_empty(), "{:?}", r.plan.warnings);
        // Beside the pour there is nothing to tie to.
        let err = plan_routes_with(&b, &rules(), &fills, &[req(17.0)], false).unwrap_err();
        assert!(err.message.contains("no pour at"), "{}", err.message);
        // Another net's plane would be a short.
        let mut short = req(10.0);
        short.points[1].plane = Some("B".into());
        let err = plan_routes_with(&b, &rules(), &fills, &[short], false).unwrap_err();
        assert!(err.message.contains("short"), "{}", err.message);
        // A drill as wide as its via.
        let mut ring = req(10.0);
        ring.via_drill = Some(Nm(450_000));
        assert!(plan_routes_with(&b, &rules(), &fills, &[ring], false).is_err());
    }

    #[test]
    fn a_via_in_a_pad_is_named_and_a_through_pad_needs_none() {
        let (mut b, fills) = with_plane();
        let mut start = from_pad("R1", "1");
        start.plane = Some("A".into());
        let req = RouteRequest {
            points: vec![start, at(10.0, 8.0, None, None)],
            ..Default::default()
        };
        let r = plan_routes_with(&b, &rules(), &fills, std::slice::from_ref(&req), false).unwrap();
        assert_eq!(r.routes[0].vias, 1);
        assert!(r.plan.warnings[0].contains("in the pad R1.1"), "{:?}", r.plan.warnings);
        b.footprints[0].pads[0].kind = "thru_hole".into();
        let r = plan_routes_with(&b, &rules(), &fills, &[req], false).unwrap();
        assert_eq!(r.routes[0].vias, 0);
        assert!(r.plan.warnings.is_empty());
    }

    #[test]
    fn a_layer_on_the_last_point_ends_with_a_via_only_when_it_differs() {
        let (b, _) = with_plane();
        for (layer, vias) in [("In2.Cu", 1), ("F.Cu", 0)] {
            let mut start = from_pad("R1", "1");
            start.layer = Some("F.Cu".into());
            let req = RouteRequest {
                points: vec![start, at(10.0, 8.0, Some(layer), None)],
                ..Default::default()
            };
            assert_eq!(plan_routes(&b, &rules(), &[req]).unwrap().1[0].vias, vias, "{layer}");
        }
    }

    #[test]
    fn a_free_route_on_four_layers_takes_an_outer_layer() {
        let (mut b, _) = with_plane();
        // Through-hole pads, the front blocked in every way tried.
        for f in &mut b.footprints {
            f.pads[0].kind = "thru_hole".into();
        }
        b.footprints.push(fp("X1", vec![pad("1", p(15.0, 10.0), "C", "F.Cu")]));
        let (_, s) = plan_routes(&b, &rules(), &[pads("R1.1", "R2.1")]).unwrap();
        assert_eq!(s[0].layers, ["B.Cu"]);
    }

    #[test]
    fn the_exact_outline_decides_past_a_rounded_pad() {
        // A round 1 mm pad at (15, 12): its box has corners its copper does not.
        let mut b = board();
        let mut round = pad("1", p(15.0, 12.0), "C", "F.Cu");
        let circle: Vec<Point> = (0..72)
            .map(|i| {
                let a = f64::from(i) * std::f64::consts::TAU / 72.0;
                p(15.0 + 0.5 * a.cos(), 12.0 + 0.5 * a.sin())
            })
            .collect();
        round.outlines.insert("F.Cu".into(), circle);
        let boxed = {
            let mut q = round.clone();
            q.outlines.clear();
            q
        };
        // A 45 degree track whose centre line passes `d` from the pad's centre.
        let past = |d: f64| {
            let o = d * std::f64::consts::SQRT_2;
            RouteRequest {
                net: Some("A".into()),
                points: vec![at(13.0 + o, 10.0, Some("F.Cu"), None), at(17.0 + o, 14.0, None, None)],
                ..Default::default()
            }
        };
        b.footprints.push(fp("X1", vec![round]));
        // 0.5 copper + 0.1 half width + 0.2 clearance = 0.8 mm.
        assert!(plan_routes(&b, &rules(), &[past(0.82)]).is_ok());
        assert!(plan_routes(&b, &rules(), &[past(0.78)])
            .unwrap_err()
            .message
            .contains("X1.1"));
        // The box refuses the legal one.
        b.footprints.last_mut().unwrap().pads = vec![boxed];
        assert!(plan_routes(&b, &rules(), &[past(0.82)]).is_err());
    }

    #[test]
    fn a_via_is_checked_against_each_layer_of_a_pad() {
        // A through-hole pad with an outline on one layer only: the others keep the box.
        let mut b = board();
        let mut hole = pad("1", p(15.0, 12.0), "C", "F.Cu");
        hole.kind = "thru_hole".into();
        hole.layers = b.copper_layers.clone();
        let small = [(14.8, 11.8), (15.2, 11.8), (15.2, 12.2), (14.8, 12.2)];
        hole.outlines
            .insert("B.Cu".into(), small.iter().map(|(x, y)| p(*x, *y)).collect());
        b.footprints.push(fp("X1", vec![hole]));
        let track = |layer: &str| RouteRequest {
            net: Some("A".into()),
            points: vec![at(13.0, 12.55, Some(layer), None), at(17.0, 12.55, None, None)],
            ..Default::default()
        };
        assert!(plan_routes(&b, &rules(), &[track("B.Cu")]).is_ok());
        assert!(plan_routes(&b, &rules(), &[track("F.Cu")]).is_err());
        let r = rules();
        let vias = ViaChecker::new(&b, &r);
        assert!(vias.conflict("A", p(15.0, 12.75), (Nm(600_000), Nm(300_000))).is_some());
    }
}
