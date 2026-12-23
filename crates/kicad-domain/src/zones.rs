// SPDX-License-Identifier: GPL-3.0-or-later
//! Copper pours (Phase 12.6): a zone on one net over the board or a given area, on one or more
//! copper layers, with its clearance, minimum width, and how pads connect (thermal reliefs, solid,
//! or not at all). Planned here, created in one commit, refilled, and checked with DRC.
//!
//! Every setting is sent: a zone created without them gets a clearance and minimum width of zero
//! (the Phase 12 probe). The defaults are the net class's clearance and KiCad's own zone defaults
//! (0.25 mm minimum width, 0.5 mm thermal gap and spokes).

use serde::Serialize;

use crate::board::Board;
use crate::board_edit::{measure, BoardEditPlan, BoardOp};
use crate::geometry::{Nm, Point, Rect};
use crate::result::{ErrorCode, ToolError};
use crate::routing::BoardRules;

pub const DEFAULT_MIN_WIDTH_NM: i64 = 250_000;
pub const DEFAULT_THERMAL_GAP_NM: i64 = 500_000;
pub const DEFAULT_SPOKE_WIDTH_NM: i64 = 500_000;

#[derive(Debug, Clone, PartialEq)]
pub enum ZoneArea {
    /// The board outline's box (KiCad keeps the fill inside the edge itself).
    Board,
    Rect(Rect),
    Polygon(Vec<Point>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PadConnection {
    /// Spokes across a gap: easy to solder.
    Thermal,
    /// The pad is flooded.
    Solid,
    /// Pads are not connected by the pour.
    None,
    /// Spokes for through-hole pads, surface-mount pads flooded.
    PthThermal,
}

impl PadConnection {
    pub fn parse(s: &str) -> Option<PadConnection> {
        match s {
            "thermal" => Some(PadConnection::Thermal),
            "solid" => Some(PadConnection::Solid),
            "none" => Some(PadConnection::None),
            "pth_thermal" => Some(PadConnection::PthThermal),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PadConnection::Thermal => "thermal",
            PadConnection::Solid => "solid",
            PadConnection::None => "none",
            PadConnection::PthThermal => "pth_thermal",
        }
    }
}

/// What a refill does with pieces of a pour that connect to nothing (Phase 15.5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Islands {
    /// Removed (KiCad's default, and the only mode before 15.5).
    #[default]
    Remove,
    /// Kept: isolated copper stays on the board.
    Keep,
    /// Removed when smaller than this area, in mm².
    BelowArea(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZoneRequest {
    pub net: String,
    pub layers: Vec<String>,
    pub area: ZoneArea,
    pub clearance: Option<Nm>,
    pub min_width: Option<Nm>,
    pub connection: PadConnection,
    pub thermal_gap: Option<Nm>,
    pub spoke_width: Option<Nm>,
    pub priority: Option<u32>,
    pub name: Option<String>,
    /// Delete the zones this net already has on these layers.
    pub replace: bool,
    pub islands: Islands,
}

/// The settings a zone is created with.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ZoneSpec {
    pub name: String,
    pub net: String,
    pub layers: Vec<String>,
    pub outline: Vec<Point>,
    pub clearance: Nm,
    pub min_width: Nm,
    pub connection: PadConnection,
    pub thermal_gap: Nm,
    pub spoke_width: Nm,
    pub priority: u32,
    pub islands: Islands,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ZoneSummary {
    pub name: String,
    pub net: String,
    pub layers: Vec<String>,
    pub area_mm2: f64,
    /// Pads of the net on those layers inside the area: what the pour should reach.
    pub pads_inside: Vec<String>,
    pub replaces: Vec<String>,
}

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, message)
}

pub(crate) fn polygon_area_mm2(pts: &[Point]) -> f64 {
    let n = pts.len();
    let twice: f64 = (0..n)
        .map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            a.x.to_mm() * b.y.to_mm() - b.x.to_mm() * a.y.to_mm()
        })
        .sum();
    (twice / 2.0).abs()
}

/// Is `p` inside the polygon (even-odd rule)?
pub(crate) fn contains(poly: &[Point], p: Point) -> bool {
    let mut inside = false;
    let n = poly.len();
    let (px, py) = (p.x.0 as f64, p.y.0 as f64);
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + n - 1) % n]);
        let (ax, ay, bx, by) = (a.x.0 as f64, a.y.0 as f64, b.x.0 as f64, b.y.0 as f64);
        if (ay > py) != (by > py) && px < (bx - ax) * (py - ay) / (by - ay) + ax {
            inside = !inside;
        }
    }
    inside
}

/// The corners of an area on the board, checked: three or more, 1 mm² or more, on the board.
pub(crate) fn area_outline(board: &Board, area: &ZoneArea, label: &str) -> Result<Vec<Point>, ToolError> {
    let outline: Vec<Point> = match area {
        ZoneArea::Board => {
            let o = board.outline.ok_or_else(|| {
                bad(format!(
                    "{label}: the board has no outline to pour over; give it one (pcb_outline_plan) or give an area"
                ))
            })?;
            vec![o.min, Point::new(o.max.x, o.min.y), o.max, Point::new(o.min.x, o.max.y)]
        }
        ZoneArea::Rect(r) => vec![r.min, Point::new(r.max.x, r.min.y), r.max, Point::new(r.min.x, r.max.y)],
        ZoneArea::Polygon(p) => p.clone(),
    };
    if outline.len() < 3 {
        return Err(bad(format!("{label}: an area needs at least three corners")));
    }
    let size = polygon_area_mm2(&outline);
    if size < 1.0 {
        return Err(bad(format!(
            "{label}: the area is {size:.2} mm²; a pour needs at least 1 mm²"
        )));
    }
    if let (Some(o), Some(b)) = (board.outline, Rect::from_points(outline.iter().copied())) {
        if !o.overlaps(b) {
            return Err(bad(format!("{label}: the area is outside the board")));
        }
    }
    Ok(outline)
}

/// Plans copper pours.
pub fn plan_zones(
    board: &Board,
    rules: &BoardRules,
    requests: &[ZoneRequest],
) -> Result<(BoardEditPlan, Vec<ZoneSummary>), ToolError> {
    if requests.is_empty() {
        return Err(bad("nothing to pour; give at least one zone"));
    }
    let mut operations = Vec::new();
    let mut summaries = Vec::new();
    let mut warnings = Vec::new();
    let mut expected = board.clone();
    let mut planned: Vec<ZoneSpec> = Vec::new();
    for (i, req) in requests.iter().enumerate() {
        let label = format!("zone {}", i + 1);
        if !board.nets.iter().any(|n| n == &req.net) || req.net.is_empty() {
            return Err(bad(format!(
                "{label}: the board has no net '{}' (use pcb_list_nets)",
                req.net
            )));
        }
        if req.layers.is_empty() {
            return Err(bad(format!("{label}: give at least one copper layer")));
        }
        let mut layers: Vec<String> = Vec::new();
        for l in &req.layers {
            if !board.copper_layers.iter().any(|c| c == l) {
                return Err(bad(format!(
                    "{label}: '{l}' is not a copper layer of this board ({})",
                    board.copper_layers.join(", ")
                )));
            }
            if !layers.contains(l) {
                layers.push(l.clone());
            }
        }
        let outline = area_outline(board, &req.area, &label)?;
        let area = polygon_area_mm2(&outline);
        // Zones this net already has on these layers.
        let same: Vec<&crate::board::BoardZone> = board
            .zones
            .iter()
            .filter(|z| z.net == req.net && z.layers.iter().any(|l| layers.contains(l)))
            .collect();
        let mut replaces = Vec::new();
        if !same.is_empty() {
            if !req.replace {
                return Err(bad(format!(
                    "{label}: net '{}' already has {} zone(s) on {} ({}); pass replace: true to replace them",
                    req.net,
                    same.len(),
                    layers.join(", "),
                    same.iter()
                        .map(|z| if z.name.is_empty() {
                            z.id.as_str()
                        } else {
                            z.name.as_str()
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            if let Some(z) = same.iter().find(|z| z.locked) {
                return Err(bad(format!(
                    "{label}: the zone {} is locked; unlock it in KiCad first",
                    z.id
                )));
            }
            for z in &same {
                if !operations
                    .iter()
                    .any(|o| matches!(o, BoardOp::RemoveZone { id, .. } if id == &z.id))
                {
                    operations.push(BoardOp::RemoveZone {
                        id: z.id.clone(),
                        name: z.name.clone(),
                    });
                }
                replaces.push(if z.name.is_empty() {
                    z.id.clone()
                } else {
                    z.name.clone()
                });
            }
            expected.zones.retain(|e| !same.iter().any(|z| z.id == e.id));
        }
        let class = rules.of(&req.net);
        let positive = |v: Option<Nm>, default: Nm, what: &str| -> Result<Nm, ToolError> {
            let v = v.unwrap_or(default);
            if v.0 < 0 || v.0 > 10_000_000 {
                return Err(bad(format!("{label}: {what} is 0 to 10 mm")));
            }
            Ok(v)
        };
        let clearance = positive(req.clearance, class.clearance, "clearance_mm")?;
        if clearance < class.clearance {
            warnings.push(format!(
                "{label}: a clearance of {:.2} mm is below the net class's {:.2} mm; DRC will use the larger",
                clearance.to_mm(),
                class.clearance.to_mm()
            ));
        }
        let min_width = positive(req.min_width, Nm(DEFAULT_MIN_WIDTH_NM), "min_width_mm")?;
        if min_width.0 == 0 {
            return Err(bad(format!("{label}: min_width_mm must be above zero")));
        }
        let spec = ZoneSpec {
            name: req
                .name
                .clone()
                .unwrap_or_else(|| format!("{} {}", req.net, layers.join("+"))),
            net: req.net.clone(),
            layers: layers.clone(),
            outline: outline.clone(),
            clearance,
            min_width,
            connection: req.connection,
            thermal_gap: positive(req.thermal_gap, Nm(DEFAULT_THERMAL_GAP_NM), "thermal_gap_mm")?,
            spoke_width: positive(req.spoke_width, Nm(DEFAULT_SPOKE_WIDTH_NM), "spoke_width_mm")?,
            priority: req.priority.unwrap_or(0),
            islands: req.islands,
        };
        if let Islands::BelowArea(a) = spec.islands {
            if !(a > 0.0 && a <= 10_000.0) {
                return Err(bad(format!(
                    "{label}: islands below_area_mm2 is above 0 and at most 10000"
                )));
            }
        }
        if spec.islands == Islands::Keep {
            warnings.push(format!(
                "{label}: islands are kept, so copper that connects to nothing stays on the board (DRC: isolated_copper)"
            ));
        }
        // Other nets' zones that overlap on a shared layer with the same priority fill unpredictably.
        let bounds = Rect::from_points(outline.iter().copied()).expect("three corners");
        let clash_existing = expected.zones.iter().any(|z| {
            z.net != spec.net
                && z.priority == spec.priority
                && z.layers.iter().any(|l| layers.contains(l))
                && z.bounds.is_none_or(|b| b.overlaps(bounds))
        });
        let clash_planned = planned.iter().any(|p| {
            p.net != spec.net
                && p.priority == spec.priority
                && p.layers.iter().any(|l| layers.contains(l))
                && Rect::from_points(p.outline.iter().copied()).is_some_and(|b| b.overlaps(bounds))
        });
        if clash_existing || clash_planned {
            warnings.push(format!(
                "{label}: it overlaps a zone of another net on the same layer with the same priority; give one of them a higher priority so the fill is predictable"
            ));
        }
        let pads_inside: Vec<String> = board
            .footprints
            .iter()
            .flat_map(|f| {
                f.pads
                    .iter()
                    .filter(|p| p.net == spec.net)
                    .filter(|p| p.kind == "thru_hole" || p.layers.is_empty() || layers.iter().any(|l| p.on_layer(l)))
                    .filter(|p| contains(&outline, p.at))
                    .map(move |p| format!("{}.{}", f.reference, p.number))
            })
            .collect();
        if pads_inside.is_empty() {
            warnings.push(format!(
                "{label}: no pad of '{}' is inside the area on {}; the pour would connect nothing and may be removed as an island",
                spec.net,
                layers.join(", ")
            ));
        }
        if spec.connection == PadConnection::None {
            warnings.push(format!(
                "{label}: pad connection none: the pour will not connect the net's pads"
            ));
        }
        expected.zones.push(crate::board::BoardZone {
            id: String::new(),
            name: spec.name.clone(),
            layers: layers.clone(),
            net: spec.net.clone(),
            priority: spec.priority,
            bounds: Some(bounds),
            locked: false,
            filled: true,
        });
        summaries.push(ZoneSummary {
            name: spec.name.clone(),
            net: spec.net.clone(),
            layers,
            area_mm2: (area * 100.0).round() / 100.0,
            pads_inside,
            replaces,
        });
        operations.push(BoardOp::AddZone(Box::new(spec.clone())));
        planned.push(spec);
    }
    Ok((
        BoardEditPlan {
            kind: "zone",
            operations,
            before: measure(board),
            after: measure(&expected),
            warnings,
            expected,
        },
        summaries,
    ))
}

// ---------------------------------------------------------------- fills and islands (15.5)

/// The copper one pour has on one layer after a refill: each filled piece's outer outline.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ZoneFill {
    pub id: String,
    pub name: String,
    pub net: String,
    pub layer: String,
    #[serde(skip)]
    pub pieces: Vec<Vec<Point>>,
    /// Each piece's holes (cut-outs around other nets' copper, thermal gaps), by piece. Empty when
    /// not read; a piece with no holes has an empty list.
    #[serde(skip)]
    pub holes: Vec<Vec<Vec<Point>>>,
}

impl ZoneFill {
    /// Is `p` on the copper of this fill: inside a piece and in none of its holes?
    pub fn covers(&self, p: Point) -> bool {
        self.pieces.iter().enumerate().any(|(i, piece)| {
            contains(piece, p) && !self.holes.get(i).is_some_and(|hs| hs.iter().any(|h| contains(h, p)))
        })
    }
}

/// A filled piece that touches no pad, via, or track of its net on its layer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Island {
    /// The middle of its box, mm.
    pub x_mm: f64,
    pub y_mm: f64,
    pub area_mm2: f64,
}

/// One pour on one layer: how many pieces it fills, and which of them connect to nothing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FillReport {
    pub zone: String,
    pub net: String,
    pub layer: String,
    pub pieces: usize,
    pub islands: Vec<Island>,
}

/// How far past a pad's copper a pour's outline may stop and still reach it: a thermal relief's
/// gap (0.5 mm by default) and a little more. A pad at the edge of a pour sits in a notch of the
/// outline, joined by spokes, not inside it (seen live on a connector at the board edge).
pub const PAD_REACH_NM: i64 = 750_000;

/// Where the net's copper meets a layer: each pad's copper box (a point for a pad of unknown size),
/// and the points of vias and track ends.
pub fn net_copper(board: &Board, net: &str, layer: &str) -> (Vec<Rect>, Vec<Point>) {
    let mut pads = Vec::new();
    for f in &board.footprints {
        for p in f.pads.iter().filter(|p| p.net == net) {
            if p.kind == "thru_hole" || p.on_layer(layer) {
                pads.push(p.copper().unwrap_or(Rect { min: p.at, max: p.at }));
            }
        }
    }
    let mut points = Vec::new();
    for v in board.vias.iter().filter(|v| v.net == net) {
        points.push(v.at);
    }
    for t in board.tracks.iter().filter(|t| t.net == net && t.layer == layer) {
        points.push(t.start);
        points.push(t.end);
    }
    (pads, points)
}

/// Is `p` inside the piece's outer outline (its holes, such as a pad's thermal gap, are ignored)?
pub fn piece_contains(piece: &[Point], p: Point) -> bool {
    contains(piece, p)
}

/// Does the piece reach a pad's copper: the pad's centre inside its outline, or a corner of the
/// outline within `PAD_REACH_NM` of the pad (a pad in a notch at the edge of the pour)?
pub(crate) fn piece_reaches_pad(piece: &[Point], pad: Rect) -> bool {
    let centre = Point::new(Nm((pad.min.x.0 + pad.max.x.0) / 2), Nm((pad.min.y.0 + pad.max.y.0) / 2));
    if contains(piece, centre) {
        return true;
    }
    let reach = pad.inflate(Nm(PAD_REACH_NM));
    let n = piece.len();
    (0..n).any(|i| segment_meets_rect(piece[i], piece[(i + 1) % n], reach))
}

/// Does the segment a-b touch the rectangle (an end inside, or crossing an edge)?
fn segment_meets_rect(a: Point, b: Point, r: Rect) -> bool {
    if r.contains(a) || r.contains(b) {
        return true;
    }
    let corners = [r.min, Point::new(r.max.x, r.min.y), r.max, Point::new(r.min.x, r.max.y)];
    let cross = |o: Point, p: Point, q: Point| -> i128 {
        (p.x.0 - o.x.0) as i128 * (q.y.0 - o.y.0) as i128 - (p.y.0 - o.y.0) as i128 * (q.x.0 - o.x.0) as i128
    };
    (0..4).any(|i| {
        let (c, d) = (corners[i], corners[(i + 1) % 4]);
        let (d1, d2) = (cross(c, d, a), cross(c, d, b));
        let (d3, d4) = (cross(a, b, c), cross(a, b, d));
        ((d1 > 0) != (d2 > 0)) && ((d3 > 0) != (d4 > 0))
    })
}

/// Each pour's pieces per layer, and the islands among them.
pub fn fill_report(board: &Board, fills: &[ZoneFill]) -> Vec<FillReport> {
    fills
        .iter()
        .map(|z| {
            let (pads, points) = net_copper(board, &z.net, &z.layer);
            let islands = z
                .pieces
                .iter()
                .filter(|piece| {
                    !pads.iter().any(|pad| piece_reaches_pad(piece, *pad))
                        && !points.iter().any(|p| contains(piece, *p))
                })
                .filter_map(|piece| {
                    let b = Rect::from_points(piece.iter().copied())?;
                    let round = |v: i64| (v as f64 / 1e4).round() / 100.0;
                    Some(Island {
                        x_mm: round((b.min.x.0 + b.max.x.0) / 2),
                        y_mm: round((b.min.y.0 + b.max.y.0) / 2),
                        area_mm2: (polygon_area_mm2(piece) * 100.0).round() / 100.0,
                    })
                })
                .collect();
            FillReport {
                zone: if z.name.is_empty() {
                    z.id.clone()
                } else {
                    z.name.clone()
                },
                net: z.net.clone(),
                layer: z.layer.clone(),
                pieces: z.pieces.len(),
                islands,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardFootprint, BoardPad, BoardZone};

    fn p(x: f64, y: f64) -> Point {
        Point::from_mm(x, y).unwrap()
    }

    fn board() -> Board {
        let pad = |n: &str, at: Point, net: &str| BoardPad {
            number: n.into(),
            kind: "smd".into(),
            at,
            net: net.into(),
            size: Some((Nm(1_000_000), Nm(1_000_000))),
            angle_deg: 0.0,
            layers: vec!["F.Cu".into()],
            ..Default::default()
        };
        Board {
            footprints: vec![BoardFootprint {
                id: "c1".into(),
                reference: "C1".into(),
                value: String::new(),
                lib_id: "L:F".into(),
                layer: "F.Cu".into(),
                position: p(10.0, 10.0),
                rotation_deg: 0.0,
                locked: false,
                dnp: false,
                exclude_from_bom: false,
                exclude_from_pos: false,
                board_only: false,
                pads: vec![pad("1", p(9.0, 10.0), "+3V3"), pad("2", p(11.0, 10.0), "GND")],
                courtyard: None,
                courtyard_local: None,
            }],
            nets: vec!["GND".into(), "+3V3".into()],
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            outline: Rect::from_points([p(0.0, 0.0), p(30.0, 20.0)]),
            ..Default::default()
        }
    }

    fn gnd(layers: &[&str]) -> ZoneRequest {
        ZoneRequest {
            net: "GND".into(),
            layers: layers.iter().map(|l| (*l).to_owned()).collect(),
            area: ZoneArea::Board,
            clearance: None,
            min_width: None,
            connection: PadConnection::Thermal,
            thermal_gap: None,
            spoke_width: None,
            priority: None,
            name: None,
            replace: false,
            islands: Islands::Remove,
        }
    }

    #[test]
    fn a_ground_pour_over_the_board_takes_the_class_and_kicad_defaults() {
        let (plan, s) = plan_zones(&board(), &BoardRules::default(), &[gnd(&["F.Cu", "B.Cu"])]).unwrap();
        let BoardOp::AddZone(z) = &plan.operations[0] else {
            panic!("a zone")
        };
        assert_eq!(z.name, "GND F.Cu+B.Cu");
        assert_eq!(
            (z.clearance, z.min_width, z.thermal_gap, z.spoke_width),
            (Nm(200_000), Nm(250_000), Nm(500_000), Nm(500_000))
        );
        assert_eq!(z.outline.len(), 4);
        assert_eq!(s[0].area_mm2, 600.0);
        assert_eq!(s[0].pads_inside, vec!["C1.2".to_owned()]);
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
    }

    #[test]
    fn an_existing_zone_is_replaced_only_when_asked() {
        let mut b = board();
        b.zones.push(BoardZone {
            id: "z1".into(),
            name: "old".into(),
            layers: vec!["B.Cu".into()],
            net: "GND".into(),
            priority: 0,
            bounds: None,
            locked: false,
            filled: true,
        });
        assert!(plan_zones(&b, &BoardRules::default(), &[gnd(&["B.Cu"])]).is_err());
        let mut r = gnd(&["B.Cu"]);
        r.replace = true;
        let (plan, s) = plan_zones(&b, &BoardRules::default(), &[r.clone()]).unwrap();
        assert!(matches!(&plan.operations[0], BoardOp::RemoveZone { id, .. } if id == "z1"));
        assert_eq!(s[0].replaces, vec!["old".to_owned()]);
        b.zones[0].locked = true;
        assert!(plan_zones(&b, &BoardRules::default(), &[r]).is_err());
    }

    #[test]
    fn bad_nets_layers_and_areas_are_refused_and_empty_pours_warned() {
        let b = board();
        let mut r = gnd(&["F.Cu"]);
        r.net = "VCC".into();
        assert!(plan_zones(&b, &BoardRules::default(), &[r]).is_err());
        assert!(plan_zones(&b, &BoardRules::default(), &[gnd(&["In1.Cu"])]).is_err());
        let mut tiny = gnd(&["F.Cu"]);
        tiny.area = ZoneArea::Rect(Rect::from_points([p(1.0, 1.0), p(1.5, 1.5)]).unwrap());
        assert!(plan_zones(&b, &BoardRules::default(), &[tiny]).is_err());
        let mut away = gnd(&["F.Cu"]);
        away.area = ZoneArea::Rect(Rect::from_points([p(100.0, 100.0), p(110.0, 110.0)]).unwrap());
        assert!(plan_zones(&b, &BoardRules::default(), &[away]).is_err());
        let mut corner = gnd(&["F.Cu"]);
        corner.area = ZoneArea::Polygon(vec![p(20.0, 1.0), p(29.0, 1.0), p(29.0, 9.0)]);
        let (plan, _) = plan_zones(&b, &BoardRules::default(), &[corner]).unwrap();
        assert!(
            plan.warnings.iter().any(|w| w.contains("connect nothing")),
            "{:?}",
            plan.warnings
        );
        let mut no_outline = board();
        no_outline.outline = None;
        assert!(plan_zones(&no_outline, &BoardRules::default(), &[gnd(&["F.Cu"])]).is_err());
    }

    #[test]
    fn overlapping_pours_of_two_nets_need_priorities() {
        let mut supply = gnd(&["F.Cu"]);
        supply.net = "+3V3".into();
        let (plan, _) = plan_zones(&board(), &BoardRules::default(), &[gnd(&["F.Cu"]), supply.clone()]).unwrap();
        assert!(
            plan.warnings.iter().any(|w| w.contains("priority")),
            "{:?}",
            plan.warnings
        );
        supply.priority = Some(1);
        let (plan, _) = plan_zones(&board(), &BoardRules::default(), &[gnd(&["F.Cu"]), supply]).unwrap();
        assert!(
            !plan.warnings.iter().any(|w| w.contains("priority")),
            "{:?}",
            plan.warnings
        );
    }

    #[test]
    fn polygons() {
        let tri = [p(0.0, 0.0), p(4.0, 0.0), p(0.0, 3.0)];
        assert_eq!(polygon_area_mm2(&tri), 6.0);
        assert!(contains(&tri, p(1.0, 1.0)));
        assert!(!contains(&tri, p(3.0, 3.0)));
    }
}
