// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 15.3 probe: can a footprint be replaced by its library copy (or another library
//! footprint) in place, through `UpdateItems` with a new definition, keeping its id, place, fields,
//! and pad nets? And on the back side, after a flip? Skipped unless `KICAD_LIVE=1`.

use std::path::PathBuf;
use std::time::Duration;

use kicad_ipc::proto::kiapi::board::commands::{BoardFlipDirection, FlipItems, FlipItemsResponse};
use kicad_ipc::proto::kiapi::board::types::{BoardGraphicShape, Footprint, FootprintInstance, Pad};
use kicad_ipc::proto::kiapi::common::commands::{
    BeginCommit, BeginCommitResponse, CommitAction, EndCommit, GetItems, GetItemsFromLibrary, GetItemsResponse,
    LoadAllLibraries, UpdateItems, UpdateItemsResponse,
};
use kicad_ipc::proto::kiapi::common::types::{
    graphic_shape, ItemHeader, KiCadObjectType, Kiid, LibraryIdentifier, LibraryType, Vector2,
};
use kicad_session::{BoardSession, SessionConfig};
use prost::Name;
use prost_types::Any;

async fn footprints(board: &BoardSession, header: &impl Fn() -> Option<ItemHeader>) -> Vec<FootprintInstance> {
    let r: GetItemsResponse = board
        .raw_call(&GetItems {
            header: header(),
            types: vec![KiCadObjectType::KotPcbFootprint as i32],
        })
        .await
        .unwrap();
    r.items
        .iter()
        .filter(|a| a.type_url == FootprintInstance::type_url())
        .map(|a| a.to_msg::<FootprintInstance>().unwrap())
        .collect()
}

fn reference(f: &FootprintInstance) -> String {
    f.reference_field
        .as_ref()
        .and_then(|x| x.text.as_ref())
        .and_then(|t| t.text.as_ref())
        .map(|t| t.text.clone())
        .unwrap_or_default()
}

fn pads(f: &Footprint) -> Vec<Pad> {
    f.items
        .iter()
        .filter(|i| i.type_url == Pad::type_url())
        .map(|i| i.to_msg::<Pad>().unwrap())
        .collect()
}

fn describe(label: &str, f: &FootprintInstance) {
    let d = f.definition.clone().unwrap_or_default();
    println!(
        "PROBE {label}: {} id {:?} lib {:?} pos {:?} angle {:?} layer {} items {:?}",
        reference(f),
        f.id.as_ref().map(|k| k.value.clone()),
        d.id.as_ref()
            .map(|l| format!("{}:{}", l.library_nickname, l.entry_name)),
        f.position,
        f.orientation.map(|a| a.value_degrees),
        f.layer,
        d.items
            .iter()
            .map(|a| a.type_url.rsplit('.').next().unwrap_or("").to_owned())
            .collect::<Vec<_>>()
    );
    for p in pads(&d) {
        let s = p.pad_stack.clone().unwrap_or_default();
        println!(
            "PROBE {label}:   pad {} at {:?} net {:?} size {:?} layers {:?}",
            p.number,
            p.position,
            p.net.as_ref().map(|n| n.name.clone()),
            s.copper_layers.first().and_then(|l| l.size),
            s.layers
        );
    }
}

fn shift(v: &mut Option<Vector2>, by: Vector2) {
    if let Some(v) = v.as_mut() {
        v.x_nm += by.x_nm;
        v.y_nm += by.y_nm;
    }
}

/// The library definition moved to `at` (no turn: the probe uses an unturned footprint), with the
/// nets of `old`'s pads by number.
fn placed(mut def: Footprint, at: Vector2, old: &Footprint) -> Footprint {
    let nets: Vec<(String, Option<kicad_ipc::proto::kiapi::board::types::Net>)> = pads(old)
        .into_iter()
        .map(|p| (p.number.clone(), p.net.clone()))
        .collect();
    for item in def.items.iter_mut() {
        if item.type_url == Pad::type_url() {
            let mut p: Pad = item.to_msg().unwrap();
            shift(&mut p.position, at);
            p.net = nets
                .iter()
                .find(|(n, _)| *n == p.number)
                .and_then(|(_, net)| net.clone());
            *item = Any::from_msg(&p).unwrap();
        } else if item.type_url == BoardGraphicShape::type_url() {
            let mut s: BoardGraphicShape = item.to_msg().unwrap();
            if let Some(g) = s.shape.as_mut() {
                match &mut g.geometry {
                    Some(graphic_shape::Geometry::Segment(x)) => {
                        shift(&mut x.start, at);
                        shift(&mut x.end, at);
                    }
                    Some(graphic_shape::Geometry::Rectangle(x)) => {
                        shift(&mut x.top_left, at);
                        shift(&mut x.bottom_right, at);
                    }
                    _ => {}
                }
            }
            *item = Any::from_msg(&s).unwrap();
        }
    }
    def
}

async fn library(
    board: &BoardSession,
    document: &kicad_ipc::proto::kiapi::common::types::DocumentSpecifier,
    lib: &str,
    name: &str,
) -> Option<Footprint> {
    for _ in 0..30 {
        let r: Result<GetItemsResponse, _> = board
            .raw_call(&GetItemsFromLibrary {
                r#type: LibraryType::LtFootprint as i32,
                document: Some(document.clone()),
                item_ids: vec![LibraryIdentifier {
                    library_nickname: lib.into(),
                    entry_name: name.into(),
                }],
            })
            .await;
        if let Some(d) = r
            .ok()
            .and_then(|r| r.items.first().and_then(|a| a.to_msg::<Footprint>().ok()))
        {
            return Some(d);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    None
}

#[tokio::test]
async fn footprint_replaced_from_library_through_update_items() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let dir = std::env::temp_dir().join(format!("thingsvu-probe15u-{}", std::process::id()));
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
    let _ = board
        .raw_call_any(&LoadAllLibraries {
            r#type: vec![LibraryType::LtFootprint as i32],
        })
        .await;
    let all = footprints(&board, &header).await;
    for f in &all {
        println!(
            "PROBE board: {} {:?} angle {:?} layer {}",
            reference(f),
            f.definition.as_ref().and_then(|d| d.id.clone()).map(|l| l.entry_name),
            f.orientation.map(|a| a.value_degrees),
            f.layer
        );
    }
    let pick = |all: &[FootprintInstance], prefix: &str| {
        all.iter()
            .find(|f| {
                reference(f).starts_with(prefix)
                    && f.orientation.map(|a| a.value_degrees).unwrap_or(0.0).abs() < 1e-6
                    && f.layer == 3
            })
            .or_else(|| all.iter().find(|f| reference(f).starts_with(prefix)))
            .cloned()
            .unwrap()
    };
    let target = pick(&all, "R");
    let id = target.id.clone();
    describe("before", &target);
    let old_def = target.definition.clone().unwrap();
    let lid = old_def.id.clone().unwrap();
    let lib = library(&board, &document, &lid.library_nickname, &lid.entry_name)
        .await
        .expect("library copy");
    println!(
        "PROBE library {}:{} items {:?} ref field {:?}",
        lid.library_nickname,
        lid.entry_name,
        lib.items
            .iter()
            .map(|a| a.type_url.rsplit('.').next().unwrap_or("").to_owned())
            .collect::<Vec<_>>(),
        lib.reference_field
            .as_ref()
            .and_then(|f| f.text.as_ref())
            .and_then(|t| t.text.as_ref())
            .map(|t| t.position)
    );
    for p in pads(&lib) {
        println!("PROBE library   pad {} at {:?}", p.number, p.position);
    }
    let at = target.position.unwrap();
    let find = |all: &[FootprintInstance]| all.iter().find(|f| f.id == id).cloned().unwrap();

    // A. The same library footprint, in place.
    let mut f = target.clone();
    f.definition = Some(placed(lib.clone(), at, &old_def));
    let r: Result<UpdateItemsResponse, _> = board
        .raw_call(&UpdateItems {
            header: header(),
            items: vec![Any::from_msg(&f).unwrap()],
        })
        .await;
    println!(
        "PROBE A same-lib update: {:?}",
        r.as_ref()
            .map(|r| r.updated_items.iter().map(|u| u.status.clone()).collect::<Vec<_>>())
    );
    describe("A after", &find(&footprints(&board, &header).await));

    // B. Another library footprint (0805), in place, inside a commit.
    let other = library(&board, &document, "Resistor_SMD", "R_0805_2012Metric")
        .await
        .expect("0805");
    let commit: BeginCommitResponse = board.raw_call(&BeginCommit { header: header() }).await.unwrap();
    let current = find(&footprints(&board, &header).await);
    let mut f = current.clone();
    let mut def = placed(other.clone(), at, current.definition.as_ref().unwrap());
    def.id = other.id.clone();
    f.definition = Some(def);
    let r: Result<UpdateItemsResponse, _> = board
        .raw_call(&UpdateItems {
            header: header(),
            items: vec![Any::from_msg(&f).unwrap()],
        })
        .await;
    println!(
        "PROBE B other-lib update in commit: {:?}",
        r.as_ref()
            .map(|r| r.updated_items.iter().map(|u| u.status.clone()).collect::<Vec<_>>())
    );
    let e = board
        .raw_call_any(&EndCommit {
            id: commit.id,
            action: CommitAction::CmaCommit as i32,
            message: "probe".into(),
            header: header(),
        })
        .await;
    println!("PROBE B commit {:?}", e.is_ok());
    describe("B after", &find(&footprints(&board, &header).await));

    // C. On the back: flip, then flip to the front, update, and flip back, all in one commit.
    let flip = |ids: Vec<Kiid>| FlipItems {
        header: header(),
        items: ids,
        direction: BoardFlipDirection::BfdTopBottom as i32,
    };
    let r: Result<FlipItemsResponse, _> = board.raw_call(&flip(vec![id.clone().unwrap()])).await;
    println!("PROBE C flip {:?}", r.is_ok());
    describe("C on back", &find(&footprints(&board, &header).await));
    let commit: BeginCommitResponse = board.raw_call(&BeginCommit { header: header() }).await.unwrap();
    let _: Result<FlipItemsResponse, _> = board.raw_call(&flip(vec![id.clone().unwrap()])).await;
    let front = find(&footprints(&board, &header).await);
    describe("C flipped to front", &front);
    let mut f = front.clone();
    let mut def = placed(lib.clone(), front.position.unwrap(), front.definition.as_ref().unwrap());
    def.id = lib.id.clone();
    f.definition = Some(def);
    let r: Result<UpdateItemsResponse, _> = board
        .raw_call(&UpdateItems {
            header: header(),
            items: vec![Any::from_msg(&f).unwrap()],
        })
        .await;
    println!(
        "PROBE C update {:?}",
        r.as_ref()
            .map(|r| r.updated_items.iter().map(|u| u.status.clone()).collect::<Vec<_>>())
    );
    let r: Result<FlipItemsResponse, _> = board.raw_call(&flip(vec![id.clone().unwrap()])).await;
    println!("PROBE C flip back {:?}", r.is_ok());
    let e = board
        .raw_call_any(&EndCommit {
            id: commit.id,
            action: CommitAction::CmaCommit as i32,
            message: "probe".into(),
            header: header(),
        })
        .await;
    println!("PROBE C commit {:?}", e.is_ok());
    describe("C after", &find(&footprints(&board, &header).await));

    // E. Back side, other orders. Each starts with R3 put on the back outside a commit.
    for variant in ["no-commit", "commit-reread", "flip-then-update-on-back"] {
        let now = find(&footprints(&board, &header).await);
        if now.layer == 3 {
            let _: Result<FlipItemsResponse, _> = board.raw_call(&flip(vec![id.clone().unwrap()])).await;
        }
        let start = find(&footprints(&board, &header).await);
        println!("PROBE E {variant} start layer {}", start.layer);
        let commit: Option<BeginCommitResponse> = if variant == "no-commit" {
            None
        } else {
            Some(board.raw_call(&BeginCommit { header: header() }).await.unwrap())
        };
        if variant == "flip-then-update-on-back" {
            // Update while on the back with the front definition, then flip twice? No: send the
            // front-side library copy with the instance's layer set to front, then flip to the back.
            let mut f = start.clone();
            let mut def = placed(lib.clone(), start.position.unwrap(), start.definition.as_ref().unwrap());
            def.id = lib.id.clone();
            f.definition = Some(def);
            f.layer = 3;
            let r: Result<UpdateItemsResponse, _> = board
                .raw_call(&UpdateItems {
                    header: header(),
                    items: vec![Any::from_msg(&f).unwrap()],
                })
                .await;
            println!("PROBE E {variant} update {:?}", r.map(|r| r.updated_items.len()));
            describe(
                &format!("E {variant} after update"),
                &find(&footprints(&board, &header).await),
            );
            let _: Result<FlipItemsResponse, _> = board.raw_call(&flip(vec![id.clone().unwrap()])).await;
        } else {
            let _: Result<FlipItemsResponse, _> = board.raw_call(&flip(vec![id.clone().unwrap()])).await;
            let front = find(&footprints(&board, &header).await);
            let mut f = front.clone();
            let mut def = placed(lib.clone(), front.position.unwrap(), front.definition.as_ref().unwrap());
            def.id = lib.id.clone();
            f.definition = Some(def);
            let r: Result<UpdateItemsResponse, _> = board
                .raw_call(&UpdateItems {
                    header: header(),
                    items: vec![Any::from_msg(&f).unwrap()],
                })
                .await;
            println!("PROBE E {variant} update {:?}", r.map(|r| r.updated_items.len()));
            let mid = find(&footprints(&board, &header).await);
            println!("PROBE E {variant} after update layer {}", mid.layer);
            let r: Result<FlipItemsResponse, _> = board.raw_call(&flip(vec![id.clone().unwrap()])).await;
            println!(
                "PROBE E {variant} flip back {:?}",
                r.map(|r| r.flipped_items.iter().map(|f| f.status.clone()).collect::<Vec<_>>())
            );
            let mid = find(&footprints(&board, &header).await);
            println!("PROBE E {variant} after flip back layer {}", mid.layer);
        }
        if let Some(c) = commit {
            let _ = board
                .raw_call_any(&EndCommit {
                    id: c.id,
                    action: CommitAction::CmaCommit as i32,
                    message: "probe".into(),
                    header: header(),
                })
                .await;
        }
        describe(&format!("E {variant} end"), &find(&footprints(&board, &header).await));
    }

    // D. The 2-pad footprint given a 3-pad definition (SOT-23): extra pad, no net.
    if let Some(sot) = library(&board, &document, "Package_TO_SOT_SMD", "SOT-23").await {
        let current = find(&footprints(&board, &header).await);
        let mut f = current.clone();
        let mut def = placed(
            sot.clone(),
            current.position.unwrap(),
            current.definition.as_ref().unwrap(),
        );
        def.id = sot.id.clone();
        f.definition = Some(def);
        let r: Result<UpdateItemsResponse, _> = board
            .raw_call(&UpdateItems {
                header: header(),
                items: vec![Any::from_msg(&f).unwrap()],
            })
            .await;
        println!(
            "PROBE D 3-pad update {:?}",
            r.as_ref()
                .map(|r| r.updated_items.iter().map(|u| u.status.clone()).collect::<Vec<_>>())
        );
        describe("D after", &find(&footprints(&board, &header).await));
    }
}
