// SPDX-License-Identifier: GPL-3.0-or-later
//! Changing a pour that is on the board (Phase 26, P2): its settings and outline, with its id and
//! everything not named kept. Planning is pure; the session changes the fields that differ in the
//! zone as KiCad has it, and [`verify`] compares the pours read afterwards.

use serde::Serialize;

use crate::board::Board;
use crate::board_edit::{measure, BoardEditPlan, BoardOp};
use crate::geometry::{Nm, Point, Rect};
use crate::result::{ErrorCode, ToolError};
use crate::routing::BoardRules;
use crate::zones::{area_outline, contains, polygon_area_mm2, Islands, PadConnection, ZoneArea, ZoneSpec};

const TOLERANCE_NM: i64 = 2_000;

/// A copper pour on the board with its settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Pour {
    pub id: String,
    pub spec: ZoneSpec,
    pub locked: bool,
    /// Its outline is one polygon with straight sides and no cut-out, which `spec.outline` holds in
    /// full.
    pub plain_outline: bool,
}

impl Pour {
    /// Its name, or its id when it has none.
    pub fn label(&self) -> &str {
        if self.spec.name.is_empty() {
            &self.id
        } else {
            &self.spec.name
        }
    }
}

/// One pour before and after the change.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ZoneChange {
    pub id: String,
    pub from: ZoneSpec,
    pub to: ZoneSpec,
}

/// What to change; a field is none when it stays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZoneEditRequest {
    /// The pour's name or id, or its net when the net has only one.
    pub zone: String,
    pub name: Option<String>,
    pub layers: Option<Vec<String>>,
    pub area: Option<ZoneArea>,
    pub clearance: Option<Nm>,
    pub min_width: Option<Nm>,
    pub connection: Option<PadConnection>,
    pub thermal_gap: Option<Nm>,
    pub spoke_width: Option<Nm>,
    pub priority: Option<u32>,
    pub islands: Option<Islands>,
    pub allow_locked: bool,
}

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, message)
}

fn find<'a>(pours: &'a [Pour], wanted: &str) -> Result<&'a Pour, ToolError> {
    if let Some(p) = pours.iter().find(|p| p.id == wanted) {
        return Ok(p);
    }
    let mut hits: Vec<&Pour> = pours.iter().filter(|p| p.spec.name == wanted).collect();
    if hits.is_empty() {
        hits = pours.iter().filter(|p| p.spec.net == wanted).collect();
    }
    let list = |pours: &[&Pour]| {
        pours
            .iter()
            .map(|p| format!("{} ({}, id {})", p.label(), p.spec.layers.join("+"), p.id))
            .collect::<Vec<_>>()
            .join("; ")
    };
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(bad(format!(
            "no pour is called '{wanted}'; the board has: {}",
            if pours.is_empty() {
                "none (pcb_zone_plan makes one)".to_owned()
            } else {
                list(&pours.iter().collect::<Vec<_>>())
            }
        ))),
        many => Err(bad(format!(
            "'{wanted}' names {} pours; give the id of one: {}",
            many.len(),
            list(many)
        ))),
    }
}

fn pads_inside(board: &Board, spec: &ZoneSpec) -> Vec<String> {
    board
        .footprints
        .iter()
        .flat_map(|f| {
            f.pads
                .iter()
                .filter(|p| p.net == spec.net && spec.layers.iter().any(|l| p.on_layer(l)))
                .filter(|p| contains(&spec.outline, p.at))
                .map(move |p| format!("{}.{}", f.reference, p.number))
        })
        .collect()
}

/// Plans changes to pours that are on the board.
pub fn plan_zone_edits(
    board: &Board,
    rules: &BoardRules,
    pours: &[Pour],
    requests: &[ZoneEditRequest],
) -> Result<BoardEditPlan, ToolError> {
    if requests.is_empty() {
        return Err(bad("nothing to change; name at least one pour"));
    }
    let mut operations: Vec<BoardOp> = Vec::new();
    let mut warnings = Vec::new();
    let mut expected = board.clone();
    let mut seen: Vec<&str> = Vec::new();
    for req in requests {
        let pour = find(pours, &req.zone)?;
        let label = pour.label();
        if seen.contains(&pour.id.as_str()) {
            return Err(bad(format!("{label} is named twice; give one entry per pour")));
        }
        seen.push(&pour.id);
        if pour.locked && !req.allow_locked {
            return Err(bad(format!("{label} is locked; pass allow_locked: true to change it")));
        }
        let from = &pour.spec;
        let mut to = from.clone();
        if let Some(name) = &req.name {
            if name.trim().is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control) {
                return Err(bad(format!("{label}: a name is 1 to 120 characters on one line")));
            }
            to.name = name.clone();
        }
        if let Some(layers) = &req.layers {
            let mut wanted: Vec<String> = Vec::new();
            for l in layers {
                if !board.copper_layers.contains(l) {
                    return Err(bad(format!(
                        "{label}: '{l}' is not a copper layer of this board ({})",
                        board.copper_layers.join(", ")
                    )));
                }
                if !wanted.contains(l) {
                    wanted.push(l.clone());
                }
            }
            if wanted.is_empty() {
                return Err(bad(format!("{label}: give at least one copper layer")));
            }
            // The same set in another order is no change.
            if wanted.len() != from.layers.len() || wanted.iter().any(|l| !from.layers.contains(l)) {
                to.layers = wanted;
            }
        }
        if let Some(area) = &req.area {
            if !pour.plain_outline {
                warnings.push(format!(
                    "{label}: its outline has arcs, cut-outs, or several parts; the new outline replaces all of it"
                ));
            }
            to.outline = area_outline(board, area, label)?;
        }
        let size = |v: Nm, what: &str, zero: bool| {
            if v.0 > 10_000_000 || v.0 < 0 || (v.0 == 0 && !zero) {
                let least = if zero { "0" } else { "above 0" };
                return Err(bad(format!("{label}: {what} is {least} to 10 mm")));
            }
            Ok(v)
        };
        if let Some(v) = req.clearance {
            to.clearance = size(v, "clearance_mm", true)?;
        }
        if let Some(v) = req.min_width {
            to.min_width = size(v, "min_width_mm", false)?;
        }
        if let Some(v) = req.thermal_gap {
            to.thermal_gap = size(v, "thermal_gap_mm", true)?;
        }
        if let Some(v) = req.spoke_width {
            to.spoke_width = size(v, "spoke_width_mm", false)?;
        }
        if let Some(v) = req.connection {
            to.connection = v;
        }
        if let Some(v) = req.priority {
            to.priority = v;
        }
        if let Some(v) = req.islands {
            if let Islands::BelowArea(a) = v {
                if !(a > 0.0 && a <= 10_000.0) {
                    return Err(bad(format!("{label}: islands_below_mm2 is above 0 and at most 10000")));
                }
            }
            to.islands = v;
        }
        if &to == from {
            warnings.push(format!("{label} already has these settings; nothing to change"));
            continue;
        }

        let thermal = matches!(to.connection, PadConnection::Thermal | PadConnection::PthThermal);
        if thermal && to.spoke_width < to.min_width {
            return Err(bad(format!(
                "{label}: spokes of {:.2} mm are thinner than the pour's thinnest copper of {:.2} mm, so the fill would drop them",
                to.spoke_width.to_mm(),
                to.min_width.to_mm()
            )));
        }
        let class = rules.of(&to.net);
        if to.clearance != from.clearance && to.clearance < class.clearance {
            warnings.push(format!(
                "{label}: a clearance of {:.2} mm is below the net class's {:.2} mm; DRC will use the larger",
                to.clearance.to_mm(),
                class.clearance.to_mm()
            ));
        }
        if to.connection == PadConnection::None && from.connection != PadConnection::None {
            warnings.push(format!(
                "{label}: pad connection none: the pour will no longer connect the net's pads"
            ));
        }
        if to.islands == Islands::Keep && from.islands != Islands::Keep {
            warnings.push(format!(
                "{label}: islands are kept, so copper that connects to nothing stays on the board (DRC: isolated_copper)"
            ));
        }
        if to.outline != from.outline || to.layers != from.layers {
            let after = pads_inside(board, &to);
            let lost: Vec<String> = pads_inside(board, from)
                .into_iter()
                .filter(|p| !after.contains(p))
                .collect();
            if !lost.is_empty() {
                warnings.push(format!(
                    "{label}: {} pad(s) of {} that it covers now would be outside it: {}{}",
                    lost.len(),
                    to.net,
                    lost.iter().take(12).cloned().collect::<Vec<_>>().join(", "),
                    if lost.len() > 12 { ", …" } else { "" }
                ));
            }
        }
        let bounds = Rect::from_points(to.outline.iter().copied());
        if let Some(z) = expected.zones.iter_mut().find(|z| z.id == pour.id) {
            z.name = to.name.clone();
            z.layers = to.layers.clone();
            z.priority = to.priority;
            z.bounds = bounds;
            z.filled = true;
        }
        operations.push(BoardOp::EditZone(Box::new(ZoneChange {
            id: pour.id.clone(),
            from: from.clone(),
            to,
        })));
    }
    if operations.is_empty() {
        return Err(bad("every pour named already has these settings"));
    }
    // Pours of two nets on one layer with one priority fill unpredictably.
    for (i, a) in expected.zones.iter().enumerate() {
        for b in &expected.zones[i + 1..] {
            let changed = |id: &str| {
                operations
                    .iter()
                    .any(|o| matches!(o, BoardOp::EditZone(c) if c.id == id && (c.from.priority != c.to.priority || c.from.outline != c.to.outline || c.from.layers != c.to.layers)))
            };
            if a.net != b.net
                && a.priority == b.priority
                && a.layers.iter().any(|l| b.layers.contains(l))
                && matches!((a.bounds, b.bounds), (Some(x), Some(y)) if x.overlaps(y))
                && (changed(&a.id) || changed(&b.id))
            {
                warnings.push(format!(
                    "the pours {} and {} overlap on the same layer with the same priority; give one of them a higher priority so the fill is predictable",
                    a.name, b.name
                ));
            }
        }
    }
    Ok(BoardEditPlan {
        kind: "zone_edit",
        operations,
        before: measure(board),
        after: measure(&expected),
        warnings,
        expected,
    })
}

/// The settings that differ between two pours, as `(name, a, b)`.
pub fn differences(a: &ZoneSpec, b: &ZoneSpec) -> Vec<(&'static str, String, String)> {
    let mm = |v: Nm| format!("{:.3} mm", v.to_mm());
    let near = |x: Nm, y: Nm| (x.0 - y.0).abs() <= TOLERANCE_NM;
    let at = |p: Point, q: Point| near(p.x, q.x) && near(p.y, q.y);
    let mut out = Vec::new();
    let mut put = |name, same: bool, x: String, y: String| {
        if !same {
            out.push((name, x, y));
        }
    };
    let mut layers = (a.layers.clone(), b.layers.clone());
    layers.0.sort();
    layers.1.sort();
    let islands = |i: Islands| match i {
        Islands::Remove => "remove".to_owned(),
        Islands::Keep => "keep".to_owned(),
        Islands::BelowArea(x) => format!("below {x} mm²"),
    };
    let same_islands = match (a.islands, b.islands) {
        (Islands::BelowArea(x), Islands::BelowArea(y)) => (x - y).abs() < 1e-6,
        (x, y) => x == y,
    };
    put("net", a.net == b.net, a.net.clone(), b.net.clone());
    put("name", a.name == b.name, a.name.clone(), b.name.clone());
    put("layers", layers.0 == layers.1, a.layers.join("+"), b.layers.join("+"));
    let corners = |z: &ZoneSpec| format!("{} corners, {:.2} mm²", z.outline.len(), polygon_area_mm2(&z.outline));
    let same_outline = a.outline.len() == b.outline.len() && a.outline.iter().zip(&b.outline).all(|(p, q)| at(*p, *q));
    put("outline", same_outline, corners(a), corners(b));
    for (name, x, y) in [
        ("clearance", a.clearance, b.clearance),
        ("min_width", a.min_width, b.min_width),
        ("thermal_gap", a.thermal_gap, b.thermal_gap),
        ("spoke_width", a.spoke_width, b.spoke_width),
    ] {
        put(name, near(x, y), mm(x), mm(y));
    }
    put(
        "pad_connection",
        a.connection == b.connection,
        a.connection.name().to_owned(),
        b.connection.name().to_owned(),
    );
    put(
        "priority",
        a.priority == b.priority,
        a.priority.to_string(),
        b.priority.to_string(),
    );
    put("islands", same_islands, islands(a.islands), islands(b.islands));
    out
}

/// Compares the pours read after applying with the plan: every changed pour by its id, setting by
/// setting, and every other pour as it was.
pub fn verify(operations: &[BoardOp], before: &[Pour], after: &[Pour]) -> Vec<String> {
    let changed = |id: &str| {
        operations.iter().find_map(|o| match o {
            BoardOp::EditZone(c) if c.id == id => Some(&c.to),
            _ => None,
        })
    };
    let mut problems = Vec::new();
    for was in before {
        let want = changed(&was.id).unwrap_or(&was.spec);
        let Some(now) = after.iter().find(|p| p.id == was.id) else {
            problems.push(format!("the pour {} ({}) is gone", was.label(), was.id));
            continue;
        };
        for (name, w, n) in differences(want, &now.spec) {
            problems.push(format!("the pour {}: {name} is {n}, not {w}", was.label()));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardFootprint, BoardPad, BoardZone};

    fn p(x: f64, y: f64) -> Point {
        Point::from_mm(x, y).unwrap()
    }

    fn square(side: f64) -> Vec<Point> {
        vec![p(0.0, 0.0), p(side, 0.0), p(side, side), p(0.0, side)]
    }

    fn pour(id: &str, net: &str, priority: u32) -> Pour {
        Pour {
            id: id.into(),
            spec: ZoneSpec {
                name: format!("{net} pour"),
                net: net.into(),
                layers: vec!["F.Cu".into(), "B.Cu".into()],
                outline: square(50.0),
                clearance: Nm(250_000),
                min_width: Nm(250_000),
                connection: PadConnection::Thermal,
                thermal_gap: Nm(300_000),
                spoke_width: Nm(500_000),
                priority,
                islands: Islands::Remove,
            },
            locked: false,
            plain_outline: true,
        }
    }

    fn board(pours: &[Pour]) -> Board {
        let pad = |x: f64, net: &str| BoardPad {
            number: "1".into(),
            kind: "smd".into(),
            at: p(x, 10.0),
            net: net.into(),
            size: Some((Nm(1_000_000), Nm(1_000_000))),
            layers: vec!["F.Cu".into()],
            ..Default::default()
        };
        let part = |r: &str, x: f64| BoardFootprint {
            id: r.into(),
            reference: r.into(),
            value: String::new(),
            lib_id: "L:F".into(),
            layer: "F.Cu".into(),
            position: p(x, 10.0),
            rotation_deg: 0.0,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads: vec![pad(x, "GND")],
            courtyard: None,
            courtyard_local: None,
        };
        Board {
            footprints: vec![part("C1", 10.0), part("C2", 40.0)],
            nets: vec!["GND".into(), "+3V3".into()],
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            outline: Rect::from_points(square(50.0)),
            zones: pours
                .iter()
                .map(|z| BoardZone {
                    id: z.id.clone(),
                    name: z.spec.name.clone(),
                    layers: z.spec.layers.clone(),
                    net: z.spec.net.clone(),
                    priority: z.spec.priority,
                    bounds: Rect::from_points(z.spec.outline.iter().copied()),
                    locked: z.locked,
                    filled: true,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn plan(pours: &[Pour], r: ZoneEditRequest) -> Result<BoardEditPlan, ToolError> {
        plan_zone_edits(&board(pours), &BoardRules::default(), pours, &[r])
    }

    fn change(plan: &BoardEditPlan) -> &ZoneChange {
        match &plan.operations[0] {
            BoardOp::EditZone(c) => c,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_new_clearance_leaves_the_rest() {
        let pours = [pour("a", "GND", 0), pour("b", "+3V3", 1)];
        for name in ["a", "GND pour", "GND"] {
            let plan = plan(
                &pours,
                ZoneEditRequest {
                    zone: name.into(),
                    clearance: Some(Nm(400_000)),
                    ..Default::default()
                },
            )
            .unwrap();
            let c = change(&plan);
            assert_eq!(c.id, "a");
            let diff = differences(&c.from, &c.to);
            assert_eq!(diff.len(), 1);
            assert_eq!(diff[0].0, "clearance");
            // Read back as planned, then with another setting changed along the way.
            let mut after = pours.to_vec();
            after[0].spec = c.to.clone();
            assert!(verify(&plan.operations, &pours, &after).is_empty());
            after[0].spec.spoke_width = Nm(200_000);
            after[1].spec.priority = 7;
            assert_eq!(verify(&plan.operations, &pours, &after).len(), 2);
            after.remove(1);
            assert!(verify(&plan.operations, &pours, &after)[1].contains("gone"));
        }
    }

    #[test]
    fn a_smaller_outline_says_which_pads_it_leaves() {
        let pours = [pour("a", "GND", 0), pour("b", "+3V3", 1)];
        let r = ZoneEditRequest {
            zone: "a".into(),
            area: Some(ZoneArea::Polygon(square(20.0))),
            priority: Some(1),
            ..Default::default()
        };
        let plan = plan(&pours, r).unwrap();
        assert!(plan.warnings.iter().any(|w| w.contains("C2.1") && !w.contains("C1.1")));
        assert!(plan.warnings.iter().any(|w| w.contains("same priority")));
        assert_eq!(change(&plan).to.outline, square(20.0));
    }

    #[test]
    fn what_cannot_be_planned_is_refused() {
        let mut locked = pour("c", "+3V3", 1);
        locked.locked = true;
        let pours = [pour("a", "GND", 0), pour("b", "GND", 2), locked];
        let ask = |zone: &str| ZoneEditRequest {
            zone: zone.into(),
            clearance: Some(Nm(400_000)),
            ..Default::default()
        };
        assert!(plan(&pours, ask("GND")).unwrap_err().message.contains("names 2 pours"));
        assert!(plan(&pours, ask("VBUS")).unwrap_err().message.contains("no pour"));
        assert!(plan(&pours, ask("c")).unwrap_err().message.contains("locked"));
        let same = ZoneEditRequest {
            clearance: Some(Nm(250_000)),
            layers: Some(vec!["B.Cu".into(), "F.Cu".into()]),
            ..ask("a")
        };
        assert!(plan(&pours, same).unwrap_err().message.contains("already"));
        let thin = ZoneEditRequest {
            spoke_width: Some(Nm(200_000)),
            ..ask("a")
        };
        assert!(plan(&pours, thin).unwrap_err().message.contains("thinner"));
        let twice = [ask("a"), ask("a")];
        assert!(plan_zone_edits(&board(&pours), &BoardRules::default(), &pours, &twice).is_err());
    }
}
