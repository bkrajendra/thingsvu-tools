// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 15.4 probe: what `GetTextExtents` measures (place, turn, alignment, stroke), whether it
//! matches a footprint's reference as placed, and how board text is created (`CreateItems` with a
//! `BoardText` on silkscreen, mirrored on the back, and on copper) and read back. Skipped unless
//! `KICAD_LIVE=1`.

use std::path::PathBuf;

use kicad_ipc::proto::kiapi::board::types::{BoardLayer, BoardText, FootprintInstance};
use kicad_ipc::proto::kiapi::common::commands::{
    CreateItems, CreateItemsResponse, GetItems, GetItemsResponse, GetTextExtents,
};
use kicad_ipc::proto::kiapi::common::types::{
    Angle, Box2, Distance, HorizontalAlignment, ItemHeader, KiCadObjectType, Text, TextAttributes, Vector2,
    VerticalAlignment,
};
use kicad_session::{BoardSession, SessionConfig};
use prost::Name;
use prost_types::Any;

fn mm(v: f64) -> i64 {
    (v * 1e6).round() as i64
}

#[allow(clippy::too_many_arguments)]
fn text(s: &str, x: f64, y: f64, h: f64, angle: f64, ha: HorizontalAlignment, stroke: f64, mirrored: bool) -> Text {
    Text {
        position: Some(Vector2 {
            x_nm: mm(x),
            y_nm: mm(y),
        }),
        text: s.into(),
        attributes: Some(TextAttributes {
            size: Some(Vector2 {
                x_nm: mm(h),
                y_nm: mm(h),
            }),
            angle: Some(Angle { value_degrees: angle }),
            horizontal_alignment: ha as i32,
            vertical_alignment: VerticalAlignment::VaCenter as i32,
            stroke_width: Some(Distance { value_nm: mm(stroke) }),
            mirrored,
            visible: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn show_box(label: &str, b: &Result<Box2, kicad_ipc::Error>) {
    match b {
        Ok(b) => {
            let p = b.position.unwrap_or_default();
            let s = b.size.unwrap_or_default();
            println!(
                "PROBE {label}: at ({:.3}, {:.3}) size {:.3} x {:.3} mm",
                p.x_nm as f64 / 1e6,
                p.y_nm as f64 / 1e6,
                s.x_nm as f64 / 1e6,
                s.y_nm as f64 / 1e6
            );
        }
        Err(e) => println!("PROBE {label}: error {e}"),
    }
}

#[tokio::test]
async fn text_extents_and_board_text() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let dir = std::env::temp_dir().join(format!("thingsvu-probe15s-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/v11/regulator-board");
    for f in ["regulator.kicad_pcb", "regulator.kicad_sch"] {
        std::fs::copy(root.join(f), dir.join(f)).unwrap();
    }
    let board = BoardSession::open_headless(&SessionConfig::default(), &installs, &dir.join("regulator.kicad_pcb"))
        .await
        .unwrap();
    let document = board.document_specifier().await.unwrap();
    let header = || {
        Some(ItemHeader {
            document: Some(document.clone()),
            ..Default::default()
        })
    };
    let extents = |t: Text| {
        let board = &board;
        async move { board.raw_call::<_, Box2>(&GetTextExtents { text: Some(t) }).await }
    };
    use HorizontalAlignment::*;
    for (label, t) in [
        (
            "R1 1mm left at 0,0",
            text("R1", 0.0, 0.0, 1.0, 0.0, HaLeft, 0.15, false),
        ),
        (
            "R1 1mm center at 0,0",
            text("R1", 0.0, 0.0, 1.0, 0.0, HaCenter, 0.15, false),
        ),
        (
            "R1 1mm center at 10,20",
            text("R1", 10.0, 20.0, 1.0, 0.0, HaCenter, 0.15, false),
        ),
        (
            "R1 1mm center 90deg at 10,20",
            text("R1", 10.0, 20.0, 1.0, 90.0, HaCenter, 0.15, false),
        ),
        (
            "R1 1mm center stroke 0.3",
            text("R1", 0.0, 0.0, 1.0, 0.0, HaCenter, 0.3, false),
        ),
        (
            "R1 1mm center mirrored",
            text("R1", 0.0, 0.0, 1.0, 0.0, HaCenter, 0.15, true),
        ),
        ("R1 2mm center", text("R1", 0.0, 0.0, 2.0, 0.0, HaCenter, 0.15, false)),
        (
            "VBUS 1mm center",
            text("VBUS", 0.0, 0.0, 1.0, 0.0, HaCenter, 0.15, false),
        ),
        (
            "R1 1mm center 45deg",
            text("R1", 0.0, 0.0, 1.0, 45.0, HaCenter, 0.15, false),
        ),
    ] {
        show_box(label, &extents(t).await);
    }

    // The same as drawn strokes: the box of the ink.
    {
        use kicad_ipc::proto::kiapi::common::commands::{
            text_or_text_box::Inner, GetTextAsShapes, GetTextAsShapesResponse, TextOrTextBox,
        };
        use kicad_ipc::proto::kiapi::common::types::graphic_shape::Geometry;
        let samples = [
            (
                "ink R1 1mm center",
                text("R1", 0.0, 0.0, 1.0, 0.0, HaCenter, 0.15, false),
            ),
            (
                "ink VBUS 1mm center",
                text("VBUS", 0.0, 0.0, 1.0, 0.0, HaCenter, 0.15, false),
            ),
            (
                "ink gjy 1mm center",
                text("gjy", 0.0, 0.0, 1.0, 0.0, HaCenter, 0.15, false),
            ),
            ("ink R1 90deg", text("R1", 0.0, 0.0, 1.0, 90.0, HaCenter, 0.15, false)),
        ];
        let r: Result<GetTextAsShapesResponse, _> = board
            .raw_call(&GetTextAsShapes {
                text: samples
                    .iter()
                    .map(|(_, t)| TextOrTextBox {
                        inner: Some(Inner::Text(t.clone())),
                    })
                    .collect(),
            })
            .await;
        match r {
            Ok(r) => {
                for ((label, _), tw) in samples.iter().zip(r.text_with_shapes.iter()) {
                    let mut pts = Vec::new();
                    let mut kinds = std::collections::BTreeMap::new();
                    let mut stroke = 0;
                    for s in tw.shapes.iter().flat_map(|c| c.shapes.iter()) {
                        stroke = s
                            .attributes
                            .as_ref()
                            .and_then(|a| a.stroke.as_ref())
                            .and_then(|s| s.width)
                            .map_or(stroke, |w| w.value_nm);
                        match &s.geometry {
                            Some(Geometry::Segment(g)) => {
                                *kinds.entry("segment").or_insert(0) += 1;
                                pts.extend([g.start, g.end].into_iter().flatten());
                            }
                            Some(Geometry::Polygon(p)) => {
                                *kinds.entry("polygon").or_insert(0) += 1;
                                for poly in &p.polygons {
                                    for n in poly.outline.iter().flat_map(|o| o.nodes.iter()) {
                                        if let Some(
                                            kicad_ipc::proto::kiapi::common::types::poly_line_node::Geometry::Point(v),
                                        ) = &n.geometry
                                        {
                                            pts.push(*v);
                                        }
                                    }
                                }
                            }
                            other => {
                                *kinds.entry(if other.is_some() { "other" } else { "none" }).or_insert(0) += 1;
                            }
                        }
                    }
                    let (x0, x1) = (pts.iter().map(|p| p.x_nm).min(), pts.iter().map(|p| p.x_nm).max());
                    let (y0, y1) = (pts.iter().map(|p| p.y_nm).min(), pts.iter().map(|p| p.y_nm).max());
                    println!(
                        "PROBE {label}: {kinds:?} stroke {stroke} x {:?}..{:?} y {:?}..{:?}",
                        x0.map(|v| v as f64 / 1e6),
                        x1.map(|v| v as f64 / 1e6),
                        y0.map(|v| v as f64 / 1e6),
                        y1.map(|v| v as f64 / 1e6)
                    );
                }
            }
            Err(e) => println!("PROBE GetTextAsShapes error {e}"),
        }
    }

    // A footprint's reference as it is placed.
    let r: GetItemsResponse = board
        .raw_call(&GetItems {
            header: header(),
            types: vec![KiCadObjectType::KotPcbFootprint as i32],
        })
        .await
        .unwrap();
    for f in r
        .items
        .iter()
        .filter(|a| a.type_url == FootprintInstance::type_url())
        .map(|a| a.to_msg::<FootprintInstance>().unwrap())
        .take(3)
    {
        let t = f
            .reference_field
            .as_ref()
            .and_then(|x| x.text.as_ref())
            .and_then(|t| t.text.clone())
            .unwrap();
        println!(
            "PROBE ref {} at {:?} attrs {:?}",
            t.text,
            t.position,
            t.attributes.as_ref().map(|a| (
                a.horizontal_alignment,
                a.vertical_alignment,
                a.size,
                a.stroke_width,
                a.angle
            ))
        );
        show_box(&format!("ref {}", t.text), &extents(t).await);
    }

    // Board text: front silkscreen, back silkscreen mirrored, front copper with knockout.
    let mk = |s: &str, layer: BoardLayer, mirrored: bool, knockout: bool| BoardText {
        text: Some(text(s, 5.0, 15.0, 1.0, 0.0, HaCenter, 0.15, mirrored)),
        layer: layer as i32,
        knockout,
        ..Default::default()
    };
    let items = vec![
        Any::from_msg(&mk("V1.0", BoardLayer::BlFSilkS, false, false)).unwrap(),
        Any::from_msg(&mk("BACK", BoardLayer::BlBSilkS, true, false)).unwrap(),
        Any::from_msg(&mk("CU", BoardLayer::BlFCu, false, true)).unwrap(),
    ];
    let r: Result<CreateItemsResponse, _> = board
        .raw_call(&CreateItems {
            header: header(),
            items,
            ..Default::default()
        })
        .await;
    println!(
        "PROBE create texts {:?}",
        r.as_ref()
            .map(|r| r.created_items.iter().map(|c| c.status.clone()).collect::<Vec<_>>())
    );
    let r: GetItemsResponse = board
        .raw_call(&GetItems {
            header: header(),
            types: vec![KiCadObjectType::KotPcbText as i32],
        })
        .await
        .unwrap();
    for t in r
        .items
        .iter()
        .filter(|a| a.type_url == BoardText::type_url())
        .map(|a| a.to_msg::<BoardText>().unwrap())
    {
        let x = t.text.clone().unwrap_or_default();
        println!(
            "PROBE board text {:?} layer {} knockout {} id {:?} at {:?} mirrored {:?} ha {:?}",
            x.text,
            t.layer,
            t.knockout,
            t.id.as_ref().map(|k| k.value.clone()),
            x.position,
            x.attributes.as_ref().map(|a| a.mirrored),
            x.attributes.as_ref().map(|a| a.horizontal_alignment)
        );
    }
}
