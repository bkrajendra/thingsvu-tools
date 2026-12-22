// SPDX-License-Identifier: GPL-3.0-or-later
//! The exact copper outline of each pad (Phase 25.4), as KiCad draws it (`GetPadShapeAsPolygon`):
//! rounded corners, turned pads, and custom shapes with everything merged into them. Asked for only
//! where clearances are planned, so the common board read stays small.

use std::collections::HashMap;

use kicad_domain::board::Board;
use kicad_domain::{ErrorCode, Nm, Point, ToolError};
use kicad_ipc::proto::kiapi::board::commands::{GetPadShapeAsPolygon, PadShapeAsPolygonResponse};
use kicad_ipc::proto::kiapi::common::types::{poly_line_node, Kiid, PolyLine};

use super::edit::board_layer;
use super::BoardSession;
use crate::errors::from_ipc_error;

/// The largest turn between two points of an arc that is made straight (0.1% of the radius).
const ARC_STEP_RAD: f64 = 5.0 * std::f64::consts::PI / 180.0;

/// Points along the arc through three points, both ends included.
fn arc_points(start: Point, mid: Point, end: Point) -> Vec<Point> {
    use std::f64::consts::TAU;
    let xy = |p: Point| ((p.x.0 - start.x.0) as f64, (p.y.0 - start.y.0) as f64);
    let ((bx, by), (cx, cy)) = (xy(mid), xy(end));
    let d = 2.0 * (bx * cy - by * cx);
    if d.abs() < 1.0 {
        return vec![start, mid, end];
    }
    let (b2, c2) = (bx * bx + by * by, cx * cx + cy * cy);
    let (ox, oy) = ((cy * b2 - by * c2) / d, (bx * c2 - cx * b2) / d);
    let radius = ox.hypot(oy);
    let angle = |x: f64, y: f64| (y - oy).atan2(x - ox);
    let from = angle(0.0, 0.0);
    // Turn from the start to the end by way of the middle point.
    let ccw = (angle(cx, cy) - from).rem_euclid(TAU);
    let turn = if (angle(bx, by) - from).rem_euclid(TAU) <= ccw {
        ccw
    } else {
        ccw - TAU
    };
    let steps = (turn.abs() / ARC_STEP_RAD).ceil().max(1.0) as usize;
    let mut out = vec![start];
    for i in 1..steps {
        let a = from + turn * i as f64 / steps as f64;
        out.push(Point::new(
            Nm(start.x.0 + (ox + radius * a.cos()).round() as i64),
            Nm(start.y.0 + (oy + radius * a.sin()).round() as i64),
        ));
    }
    out.push(end);
    out
}

fn outline(line: &PolyLine) -> Vec<Point> {
    let point = |v: &kicad_ipc::proto::kiapi::common::types::Vector2| Point::new(Nm(v.x_nm), Nm(v.y_nm));
    let mut out: Vec<Point> = Vec::new();
    for node in &line.nodes {
        match &node.geometry {
            Some(poly_line_node::Geometry::Point(v)) => out.push(point(v)),
            Some(poly_line_node::Geometry::Arc(a)) => {
                if let (Some(s), Some(m), Some(e)) = (&a.start, &a.mid, &a.end) {
                    out.extend(arc_points(point(s), point(m), point(e)));
                }
            }
            None => {}
        }
    }
    out.dedup();
    out
}

impl BoardSession {
    /// Adds each pad's exact copper outline, per copper layer it is on, to a board that this
    /// session has just read; returns how many pads have one. Holes without copper are left out.
    pub async fn read_pad_outlines(&self, board: &mut Board) -> Result<usize, ToolError> {
        let Some(ipc) = &self.ipc else {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "reading the pads' exact outlines needs a live KiCad 11 session (headless or gui)",
            ));
        };
        let mut found: HashMap<String, Vec<(String, Vec<Point>)>> = HashMap::new();
        for layer in &board.copper_layers {
            let pads: Vec<Kiid> = board
                .footprints
                .iter()
                .flat_map(|f| &f.pads)
                .filter(|p| !p.id.is_empty() && p.kind != "np_thru_hole" && p.on_layer(layer))
                .map(|p| Kiid { value: p.id.clone() })
                .collect();
            if pads.is_empty() {
                continue;
            }
            let answer: PadShapeAsPolygonResponse = {
                let mut ipc = ipc.lock().await;
                let document = ipc.document.clone();
                ipc.client
                    .call(&GetPadShapeAsPolygon {
                        board: Some(document),
                        pads,
                        layer: board_layer(layer)? as i32,
                    })
                    .await
                    .map_err(|e| from_ipc_error(&e, false))?
            };
            for (id, polygon) in answer.pads.into_iter().zip(&answer.polygons) {
                let points = polygon.outline.as_ref().map(outline).unwrap_or_default();
                if points.len() >= 3 {
                    found.entry(id.value).or_default().push((layer.clone(), points));
                }
            }
        }
        let mut count = 0;
        for pad in board.footprints.iter_mut().flat_map(|f| &mut f.pads) {
            if let Some(outlines) = found.remove(&pad.id) {
                pad.outlines = outlines.into_iter().collect();
                count += 1;
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arc_is_followed_the_way_its_middle_point_says() {
        let p = |x: i64, y: i64| Point::new(Nm(x), Nm(y));
        let r = 1_000_000;
        let h = 707_107;
        // A quarter turn, and the other three quarters between the same ends.
        for (mid, steps) in [(p(h, h), 18), (p(-h, -h), 54)] {
            let points = arc_points(p(r, 0), mid, p(0, r));
            // One step more when the centre, found from whole nanometres, makes the turn a hair longer.
            assert!((steps + 1..=steps + 2).contains(&points.len()), "{}", points.len());
            assert_eq!((points[0], points[points.len() - 1]), (p(r, 0), p(0, r)));
            for q in &points {
                let d = (q.x.0 as f64).hypot(q.y.0 as f64);
                assert!((d - r as f64).abs() < 5.0, "{q:?} is {d} from the centre");
            }
            assert!(points
                .iter()
                .any(|q| (q.x.0 - mid.x.0).abs() < 50_000 && (q.y.0 - mid.y.0).abs() < 50_000));
        }
    }
}
