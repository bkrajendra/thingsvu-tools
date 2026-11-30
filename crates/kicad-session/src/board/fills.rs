// SPDX-License-Identifier: GPL-3.0-or-later
//! The copper a refill leaves in each pour (Phase 15.5): every filled piece, per layer, as KiCad
//! sends it in `Zone.filled_polygons`. Islands and pockets are worked out from these in
//! `kicad_domain::zones`.

use kicad_domain::zones::ZoneFill;
use kicad_domain::{ErrorCode, Nm, Point, ToolError};
use kicad_ipc::proto::kiapi::board::types::Zone;
use kicad_ipc::proto::kiapi::common::commands::{GetItems, GetItemsResponse};
use kicad_ipc::proto::kiapi::common::types::{poly_line_node, ItemHeader, KiCadObjectType, PolyLine};
use prost::Name;

use super::{layer_name, net_name, BoardSession};
use crate::errors::from_ipc_error;

fn outline(line: &PolyLine) -> Vec<Point> {
    let mut out = Vec::new();
    for n in &line.nodes {
        match &n.geometry {
            Some(poly_line_node::Geometry::Point(v)) => out.push(Point::new(Nm(v.x_nm), Nm(v.y_nm))),
            // An arc in a fill is kept by its three points; close enough for "is it inside".
            Some(poly_line_node::Geometry::Arc(a)) => {
                for v in [&a.start, &a.mid, &a.end].into_iter().flatten() {
                    out.push(Point::new(Nm(v.x_nm), Nm(v.y_nm)));
                }
            }
            None => {}
        }
    }
    out
}

impl BoardSession {
    /// Every copper pour's filled pieces, per layer (outer outlines; holes are not kept). A pour
    /// that is not filled has none.
    pub async fn zone_fills(&self) -> Result<Vec<ZoneFill>, ToolError> {
        let Some(ipc) = &self.ipc else {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "reading the filled copper needs a live KiCad 11 session (headless or gui)",
            ));
        };
        let items: GetItemsResponse = {
            let mut ipc = ipc.lock().await;
            let document = ipc.document.clone();
            ipc.client
                .call(&GetItems {
                    header: Some(ItemHeader {
                        document: Some(document),
                        ..Default::default()
                    }),
                    types: vec![KiCadObjectType::KotPcbZone as i32],
                })
                .await
                .map_err(|e| from_ipc_error(&e, false))?
        };
        let mut out = Vec::new();
        for any in items.items.iter().filter(|a| a.type_url == Zone::type_url()) {
            let z: Zone = any
                .to_msg()
                .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("undecodable zone: {e}")))?;
            // Only copper pours have a net; rule areas are skipped.
            let net = match &z.settings {
                Some(kicad_ipc::proto::kiapi::board::types::zone::Settings::CopperSettings(c)) => net_name(&c.net),
                _ => continue,
            };
            for fill in &z.filled_polygons {
                let mut pieces: Vec<Vec<Point>> = Vec::new();
                let mut holes: Vec<Vec<Vec<Point>>> = Vec::new();
                for p in fill.shapes.iter().flat_map(|s| s.polygons.iter()) {
                    let Some(o) = p.outline.as_ref().map(outline).filter(|o| o.len() >= 3) else {
                        continue;
                    };
                    pieces.push(o);
                    holes.push(p.holes.iter().map(outline).filter(|h| h.len() >= 3).collect());
                }
                out.push(ZoneFill {
                    id: z.id.as_ref().map(|k| k.value.clone()).unwrap_or_default(),
                    name: z.name.clone(),
                    net: net.clone(),
                    layer: layer_name(fill.layer),
                    pieces,
                    holes,
                });
            }
        }
        Ok(out)
    }
}
