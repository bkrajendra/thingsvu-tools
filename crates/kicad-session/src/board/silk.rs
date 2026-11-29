// SPDX-License-Identifier: GPL-3.0-or-later
//! Text measured as KiCad draws it (Phase 15.4). `GetTextExtents` answers with the text's box,
//! which is about half again as tall as the strokes (1.70 mm for 1 mm text, checked live), so the
//! silkscreen tools measure the ink instead: `GetTextAsShapes` gives the strokes, and the box around
//! them, grown by half the stroke width, is what DRC's silkscreen checks see.

use std::collections::BTreeMap;

use kicad_domain::{ErrorCode, Nm, Point, Rect, ToolError};
use kicad_ipc::proto::kiapi::board::types::{BoardText, Field, FootprintInstance};
use kicad_ipc::proto::kiapi::common::commands::{
    text_or_text_box::Inner, GetItems, GetItemsResponse, GetTextAsShapes, GetTextAsShapesResponse, TextOrTextBox,
};
use kicad_ipc::proto::kiapi::common::types::{
    graphic_shape::Geometry, poly_line_node, Angle, Distance, HorizontalAlignment, ItemHeader, KiCadObjectType, Text,
    TextAttributes, Vector2, VerticalAlignment,
};
use prost::Name;

use super::BoardSession;
use crate::errors::from_ipc_error;

/// A new piece of board text, as the silkscreen plan will create it (centred on `at`).
#[derive(Debug, Clone, PartialEq)]
pub struct NewText {
    pub text: String,
    pub at: Point,
    pub height: Nm,
    pub thickness: Nm,
    pub angle_deg: f64,
    pub mirrored: bool,
}

/// The `Text` the silkscreen plan sends for a new piece of text.
pub fn new_text_message(t: &NewText) -> Text {
    Text {
        position: Some(Vector2 {
            x_nm: t.at.x.0,
            y_nm: t.at.y.0,
        }),
        text: t.text.clone(),
        attributes: Some(TextAttributes {
            size: Some(Vector2 {
                x_nm: t.height.0,
                y_nm: t.height.0,
            }),
            stroke_width: Some(Distance {
                value_nm: t.thickness.0,
            }),
            angle: Some(Angle {
                value_degrees: t.angle_deg,
            }),
            horizontal_alignment: HorizontalAlignment::HaCenter as i32,
            vertical_alignment: VerticalAlignment::VaCenter as i32,
            mirrored: t.mirrored,
            visible: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The box of each text's strokes, grown by half the stroke; none for an empty text.
fn ink(r: &GetTextAsShapesResponse) -> Vec<Option<Rect>> {
    r.text_with_shapes
        .iter()
        .map(|tw| {
            let mut points = Vec::new();
            let mut half = 0;
            for s in tw.shapes.iter().flat_map(|c| c.shapes.iter()) {
                let w = s
                    .attributes
                    .as_ref()
                    .and_then(|a| a.stroke.as_ref())
                    .and_then(|s| s.width)
                    .map_or(0, |w| w.value_nm);
                half = half.max(w / 2);
                let mut push = |v: &Option<Vector2>| {
                    if let Some(v) = v {
                        points.push(Point::new(Nm(v.x_nm), Nm(v.y_nm)));
                    }
                };
                match &s.geometry {
                    Some(Geometry::Segment(g)) => {
                        push(&g.start);
                        push(&g.end);
                    }
                    Some(Geometry::Arc(g)) => {
                        push(&g.start);
                        push(&g.mid);
                        push(&g.end);
                    }
                    Some(Geometry::Bezier(g)) => {
                        push(&g.start);
                        push(&g.control1);
                        push(&g.control2);
                        push(&g.end);
                    }
                    Some(Geometry::Rectangle(g)) => {
                        push(&g.top_left);
                        push(&g.bottom_right);
                    }
                    Some(Geometry::Polygon(p)) => {
                        for n in p
                            .polygons
                            .iter()
                            .flat_map(|poly| poly.outline.iter())
                            .flat_map(|o| o.nodes.iter())
                        {
                            match &n.geometry {
                                Some(poly_line_node::Geometry::Point(v)) => push(&Some(*v)),
                                Some(poly_line_node::Geometry::Arc(a)) => {
                                    push(&a.start);
                                    push(&a.mid);
                                    push(&a.end);
                                }
                                None => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            Rect::from_points(points).map(|r| r.inflate(Nm(half)))
        })
        .collect()
}

impl BoardSession {
    async fn text_shapes(&self, texts: Vec<Text>) -> Result<Vec<Option<Rect>>, ToolError> {
        let Some(ipc) = &self.ipc else {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "measuring text needs a live KiCad 11 session (headless or gui)",
            ));
        };
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let n = texts.len();
        let mut ipc = ipc.lock().await;
        let r: GetTextAsShapesResponse = ipc
            .client
            .call(&GetTextAsShapes {
                text: texts
                    .into_iter()
                    .map(|t| TextOrTextBox {
                        inner: Some(Inner::Text(t)),
                    })
                    .collect(),
            })
            .await
            .map_err(|e| from_ipc_error(&e, false))?;
        let boxes = ink(&r);
        if boxes.len() != n {
            return Err(ToolError::new(
                ErrorCode::KicadError,
                format!("KiCad measured {} of {n} texts", boxes.len()),
            ));
        }
        Ok(boxes)
    }

    /// The ink of new texts, in order.
    pub async fn measure_new_texts(&self, texts: &[NewText]) -> Result<Vec<Option<Rect>>, ToolError> {
        self.text_shapes(texts.iter().map(new_text_message).collect()).await
    }

    /// The ink of every footprint field (reference, value, and other fields) and every piece of
    /// board text, by the text's id (as `read_detail` gives it). Hidden text is measured too.
    pub async fn measure_texts(&self) -> Result<BTreeMap<String, Rect>, ToolError> {
        let Some(ipc) = &self.ipc else {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "measuring text needs a live KiCad 11 session (headless or gui)",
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
                    types: vec![
                        KiCadObjectType::KotPcbFootprint as i32,
                        KiCadObjectType::KotPcbText as i32,
                    ],
                })
                .await
                .map_err(|e| from_ipc_error(&e, false))?
        };
        let mut ids = Vec::new();
        let mut texts = Vec::new();
        let mut take = |t: Option<&BoardText>| {
            if let Some(bt) = t {
                if let (Some(id), Some(text)) = (bt.id.as_ref(), bt.text.as_ref()) {
                    if !text.text.is_empty() {
                        ids.push(id.value.clone());
                        texts.push(text.clone());
                    }
                }
            }
        };
        for any in &items.items {
            if any.type_url == FootprintInstance::type_url() {
                let Ok(f) = any.to_msg::<FootprintInstance>() else {
                    continue;
                };
                for field in [&f.reference_field, &f.value_field].into_iter().flatten() {
                    take(field.text.as_ref());
                }
                for item in f.definition.iter().flat_map(|d| d.items.iter()) {
                    if item.type_url == Field::type_url() {
                        if let Ok(field) = item.to_msg::<Field>() {
                            take(field.text.as_ref());
                        }
                    } else if item.type_url == BoardText::type_url() {
                        if let Ok(t) = item.to_msg::<BoardText>() {
                            take(Some(&t));
                        }
                    }
                }
            } else if any.type_url == BoardText::type_url() {
                if let Ok(t) = any.to_msg::<BoardText>() {
                    take(Some(&t));
                }
            }
        }
        let boxes = self.text_shapes(texts).await?;
        Ok(ids
            .into_iter()
            .zip(boxes)
            .filter_map(|(id, b)| b.map(|b| (id, b)))
            .collect())
    }
}
