// SPDX-License-Identifier: GPL-3.0-or-later
//! The copper pours of the board with their settings (Phase 26), as the tools describe them.

use kicad_domain::zone_edit::Pour;
use kicad_domain::zones::{Islands, PadConnection, ZoneSpec};
use kicad_domain::{ErrorCode, Nm, Point, ToolError};
use kicad_ipc::proto::kiapi::board::types::{zone, IslandRemovalMode, Zone, ZoneConnectionStyle};
use kicad_ipc::proto::kiapi::common::commands::{GetItems, GetItemsResponse};
use kicad_ipc::proto::kiapi::common::types::{poly_line_node, Distance, ItemHeader, KiCadObjectType, LockedState};
use prost::Name;

use super::{layer_name, net_name, BoardSession};
use crate::errors::from_ipc_error;

/// A zone as a pour; none for a rule area and for a teardrop, which KiCad makes itself.
pub(super) fn pour(z: &Zone) -> Option<Pour> {
    let Some(zone::Settings::CopperSettings(c)) = &z.settings else {
        return None;
    };
    // TDT_NONE is 1; a teardrop's kind is above it.
    if c.teardrop.as_ref().is_some_and(|t| t.r#type > 1) {
        return None;
    }
    let size = |d: &Option<Distance>| Nm(d.as_ref().map_or(0, |d| d.value_nm));
    let polygons = z.outline.as_ref().map(|o| o.polygons.as_slice()).unwrap_or_default();
    let mut plain = polygons.len() == 1 && polygons[0].holes.is_empty();
    let mut outline = Vec::new();
    for node in polygons.iter().take(1).flat_map(|p| &p.outline).flat_map(|l| &l.nodes) {
        match &node.geometry {
            Some(poly_line_node::Geometry::Point(v)) => outline.push(Point::new(Nm(v.x_nm), Nm(v.y_nm))),
            Some(poly_line_node::Geometry::Arc(a)) => {
                plain = false;
                for v in [&a.start, &a.mid, &a.end].into_iter().flatten() {
                    outline.push(Point::new(Nm(v.x_nm), Nm(v.y_nm)));
                }
            }
            None => {}
        }
    }
    let connection = c.connection.unwrap_or_default();
    let spokes = connection.thermal_spokes.unwrap_or_default();
    Some(Pour {
        id: z.id.as_ref()?.value.clone(),
        spec: ZoneSpec {
            name: z.name.clone(),
            net: net_name(&c.net),
            layers: z.layers.iter().map(|l| layer_name(*l)).collect(),
            outline,
            clearance: size(&c.clearance),
            min_width: size(&c.min_thickness),
            connection: match ZoneConnectionStyle::try_from(connection.zone_connection) {
                Ok(ZoneConnectionStyle::ZcsFull) => PadConnection::Solid,
                Ok(ZoneConnectionStyle::ZcsNone) => PadConnection::None,
                Ok(ZoneConnectionStyle::ZcsPthThermal) => PadConnection::PthThermal,
                _ => PadConnection::Thermal,
            },
            thermal_gap: size(&spokes.gap),
            spoke_width: size(&spokes.width),
            priority: z.priority,
            islands: match IslandRemovalMode::try_from(c.island_mode) {
                Ok(IslandRemovalMode::IrmNever) => Islands::Keep,
                // Kept in nm².
                Ok(IslandRemovalMode::IrmArea) => Islands::BelowArea(c.min_island_area as f64 / 1e12),
                _ => Islands::Remove,
            },
        },
        locked: z.locked == LockedState::LsLocked as i32,
        plain_outline: plain,
    })
}

impl BoardSession {
    /// Every copper pour with its settings. Needs a live session.
    pub async fn pours(&self) -> Result<Vec<Pour>, ToolError> {
        let Some(ipc) = &self.ipc else {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "reading the pours' settings needs a live KiCad 11 session (headless or gui)",
            ));
        };
        let mut ipc = ipc.lock().await;
        let document = ipc.document.clone();
        let items: GetItemsResponse = ipc
            .client
            .call(&GetItems {
                header: Some(ItemHeader {
                    document: Some(document),
                    ..Default::default()
                }),
                types: vec![KiCadObjectType::KotPcbZone as i32],
            })
            .await
            .map_err(|e| from_ipc_error(&e, false))?;
        Ok(items
            .items
            .iter()
            .filter(|a| a.type_url == Zone::type_url())
            .filter_map(|a| a.to_msg::<Zone>().ok())
            .filter_map(|z| pour(&z))
            .collect())
    }
}
