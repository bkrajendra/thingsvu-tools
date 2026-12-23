// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 26.0 probe: creating a board, changing a pour's settings and outline and a footprint's 3D
//! models with `UpdateItems`, the minimum spoke count, refilling before a save, and a copper layer's
//! type written in the file between a save and a revert. Skipped unless `KICAD_LIVE=1`; set
//! THINGSVU_LIVE_BOARD to a `.kicad_pcb` with pours and 3D models (its folder is copied).

use std::path::{Path, PathBuf};

use kicad_ipc::proto::kiapi::board::commands::{
    BoardDesignRulesResponse, BoardEnabledLayersResponse, GetBoardDesignRules, GetBoardEnabledLayers, RefillZones,
    SetBoardDesignRules, SetBoardEnabledLayers,
};
use kicad_ipc::proto::kiapi::board::types::{zone, Footprint3DModel, FootprintInstance, Zone};
use kicad_ipc::proto::kiapi::common::commands::{
    GetDocumentModifiedState, GetDocumentModifiedStateResponse, GetItems, GetItemsResponse, RevertDocument,
    UpdateItems, UpdateItemsResponse,
};
use kicad_ipc::proto::kiapi::common::types::{
    poly_line_node, Angle, Distance, DocumentSpecifier, ItemHeader, KiCadObjectType, Vector3D,
};
use kicad_session::{BoardSession, SessionConfig};
use prost::Name;
use prost_types::Any;

fn say(name: &str, text: impl std::fmt::Display) {
    println!(
        "PROBE26 {name}: {}",
        text.to_string().chars().take(1500).collect::<String>()
    );
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy(&e.path(), &target);
        } else if e.path().extension().is_none_or(|x| x != "lck") {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

fn listing(dir: &Path) -> String {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| format!("{} ({})", e.file_name().display(), e.metadata().map_or(0, |m| m.len())))
        .collect();
    names.sort();
    names.join(", ")
}

/// The lines that are only in one of two files, by content.
fn difference(a: &str, b: &str) -> String {
    let count = |t: &str| {
        let mut m = std::collections::BTreeMap::<String, i64>::new();
        for l in t.lines() {
            *m.entry(l.trim().to_owned()).or_default() += 1;
        }
        m
    };
    let (ca, cb) = (count(a), count(b));
    let mut out = Vec::new();
    for l in ca.keys().chain(cb.keys()).collect::<std::collections::BTreeSet<_>>() {
        let d = cb.get(l).unwrap_or(&0) - ca.get(l).unwrap_or(&0);
        if d != 0 {
            out.push(format!("{d:+} {l}"));
        }
    }
    format!("{} line(s) differ: {}", out.len(), out.join(" | "))
}

struct Live {
    board: BoardSession,
    doc: DocumentSpecifier,
}

impl Live {
    fn header(&self) -> Option<ItemHeader> {
        Some(ItemHeader {
            document: Some(self.doc.clone()),
            ..Default::default()
        })
    }

    async fn items<T: prost::Message + Name + Default>(&self, kind: KiCadObjectType) -> Vec<T> {
        let r: GetItemsResponse = self
            .board
            .raw_call(&GetItems {
                header: self.header(),
                types: vec![kind as i32],
            })
            .await
            .unwrap();
        r.items
            .iter()
            .filter(|a| a.type_url == T::type_url())
            .filter_map(|a| a.to_msg().ok())
            .collect()
    }

    async fn update<T: prost::Message + Name>(&self, name: &str, item: &T) {
        let r: Result<UpdateItemsResponse, _> = self
            .board
            .raw_call(&UpdateItems {
                header: self.header(),
                items: vec![Any::from_msg(item).unwrap()],
            })
            .await;
        say(
            name,
            match r {
                Ok(r) => format!("{:?}", r.updated_items.iter().map(|u| &u.status).collect::<Vec<_>>()),
                Err(e) => format!("ERR {e:?}"),
            },
        );
    }

    async fn modified(&self) -> i32 {
        let r: Result<GetDocumentModifiedStateResponse, _> = self
            .board
            .raw_call(&GetDocumentModifiedState {
                document: Some(self.doc.clone()),
            })
            .await;
        r.map_or(-1, |r| r.state)
    }

    async fn refill(&self, name: &str) {
        let started = std::time::Instant::now();
        let r = self
            .board
            .raw_call_any(&RefillZones {
                board: Some(self.doc.clone()),
                zones: vec![],
            })
            .await;
        say(name, format!("{:?} in {:.1?}", r.map(|_| ()), started.elapsed()));
    }
}

fn models(f: &FootprintInstance) -> Vec<Footprint3DModel> {
    f.definition
        .iter()
        .flat_map(|d| &d.items)
        .filter(|a| a.type_url == Footprint3DModel::type_url())
        .filter_map(|a| a.to_msg().ok())
        .collect()
}

fn others(f: &FootprintInstance) -> Vec<Any> {
    f.definition
        .iter()
        .flat_map(|d| &d.items)
        .filter(|a| a.type_url != Footprint3DModel::type_url())
        .cloned()
        .collect()
}

/// A zone without its fill, to compare settings.
fn bare(z: &Zone) -> Zone {
    Zone {
        filled: false,
        filled_polygons: vec![],
        ..z.clone()
    }
}

#[tokio::test]
async fn creating_a_board() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let dir = std::env::temp_dir().join(format!("thingsvu-probe26-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pcb = dir.join("fresh.kicad_pcb");
    match BoardSession::create_headless(&SessionConfig::default(), &installs, &pcb).await {
        Err(e) => say("create", format!("ERR {e:?}")),
        Ok(board) => {
            say("create files", listing(&dir));
            let doc = board.document_specifier().await.unwrap();
            let live = Live { board, doc };
            say("create modified state", live.modified().await);
            let data = live.board.read().await;
            say(
                "create read",
                format!("{:?}", data.map(|b| (b.copper_layers.clone(), b.outline, b.counts()))),
            );
            let r: Result<BoardEnabledLayersResponse, _> = live
                .board
                .raw_call(&GetBoardEnabledLayers {
                    board: Some(live.doc.clone()),
                })
                .await;
            say("create layers", format!("{r:?}"));
            if let Ok(r) = r {
                let set: Result<BoardEnabledLayersResponse, _> = live
                    .board
                    .raw_call(&SetBoardEnabledLayers {
                        board: Some(live.doc.clone()),
                        copper_layer_count: 4,
                        layers: r.layers,
                    })
                    .await;
                say("create four layers", format!("{:?}", set.map(|s| s.copper_layer_count)));
            }
            say("create save", format!("{:?}", live.board.save().await));
            say("create file", std::fs::read_to_string(&pcb).unwrap_or_default());
            say(
                "create project",
                std::fs::read_to_string(pcb.with_extension("kicad_pro")).unwrap_or_else(|e| e.to_string()),
            );
            let _ = live.board.close(true).await;
        }
    }
    // Next to a schematic project that has no board yet.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/v11/regulator-board");
    std::fs::copy(root.join("regulator.kicad_sch"), dir.join("regulator.kicad_sch")).unwrap();
    std::fs::write(
        dir.join("regulator.kicad_pro"),
        "{ \"text_variables\": { \"KEEP\": \"me\" } }",
    )
    .unwrap();
    let r = BoardSession::create_headless(&SessionConfig::default(), &installs, &dir.join("regulator.kicad_pcb")).await;
    say(
        "create beside a schematic",
        format!("{:?}", r.as_ref().map(|_| ()).map_err(|e| &e.message)),
    );
    say("create beside a schematic files", listing(&dir));
    say(
        "create kept the project's own settings",
        std::fs::read_to_string(dir.join("regulator.kicad_pro")).is_ok_and(|t| t.contains("KEEP")),
    );
    if let Ok(b) = r {
        let _ = b.close(true).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn changing_pours_models_and_layer_types() {
    let source = std::env::var_os("THINGSVU_LIVE_BOARD").map(PathBuf::from);
    let (Ok("1"), Some(source)) = (std::env::var("KICAD_LIVE").as_deref(), source) else {
        eprintln!("skipped: set KICAD_LIVE=1 and THINGSVU_LIVE_BOARD");
        return;
    };
    let installs = kicad_cli_runner::discover(&[]).await;
    let dir = std::env::temp_dir().join(format!("thingsvu-probe26-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy(source.parent().unwrap(), &dir);
    let pcb = dir.join(source.file_name().unwrap());
    let text = || std::fs::read_to_string(&pcb).unwrap();
    let board = BoardSession::open_headless(&SessionConfig::default(), &installs, &pcb)
        .await
        .unwrap();
    let doc = board.document_specifier().await.unwrap();
    let live = Live { board, doc };
    say("modified after opening", live.modified().await);
    live.board.save().await.unwrap();
    let saved = text();

    // P1: does a refill alone mark the board changed, and does it reach the file?
    live.refill("refill").await;
    say("modified after the refill", live.modified().await);
    live.board.save().await.unwrap();
    say("refill and save", difference(&saved, &text()));
    let saved = text();

    // P2, P3: settings and outline of a pour.
    let zones: Vec<Zone> = live.items(KiCadObjectType::KotPcbZone).await;
    let first = zones
        .iter()
        .find(|z| matches!(z.settings, Some(zone::Settings::CopperSettings(_))))
        .cloned()
        .unwrap();
    say("zone before", format!("{:?}", bare(&first)));
    let mut changed = bare(&first);
    if let Some(zone::Settings::CopperSettings(c)) = changed.settings.as_mut() {
        c.clearance = Some(Distance { value_nm: 333_000 });
        let spokes = c
            .connection
            .get_or_insert_with(Default::default)
            .thermal_spokes
            .get_or_insert_with(Default::default);
        spokes.angle = Some(Angle { value_degrees: 45.0 });
    }
    live.update("zone update", &changed).await;
    let read = |zones: Vec<Zone>| zones.into_iter().find(|z| z.id == first.id);
    let after = read(live.items(KiCadObjectType::KotPcbZone).await);
    say("zone keeps its id", after.is_some());
    if let Some(z) = &after {
        say("zone as asked", bare(z) == changed);
        say("zone after", format!("{:?}", bare(z)));
        say(
            "zone filled after the update",
            format!("{} ({} fills)", z.filled, z.filled_polygons.len()),
        );
    }
    live.refill("refill after the zone update").await;
    live.board.save().await.unwrap();
    let t = text();
    say(
        "zone lines in the file",
        t.lines()
            .filter(|l| l.contains("thermal_bridge") || l.contains("connect_pads") || l.contains("(clearance 0.333"))
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(" "),
    );
    let mut moved = bare(&first);
    if let Some(node) = moved
        .outline
        .iter_mut()
        .flat_map(|o| &mut o.polygons)
        .filter_map(|p| p.outline.as_mut())
        .flat_map(|l| &mut l.nodes)
        .next()
    {
        if let Some(poly_line_node::Geometry::Point(v)) = node.geometry.as_mut() {
            v.x_nm += 1_000_000;
            v.y_nm += 1_000_000;
        }
    }
    live.update("zone outline update", &moved).await;
    let after = read(live.items(KiCadObjectType::KotPcbZone).await);
    say(
        "zone outline as asked, settings back",
        after.is_some_and(|z| bare(&z) == moved),
    );
    live.update("zone put back", &bare(&first)).await;
    live.refill("refill after putting it back").await;
    live.board.save().await.unwrap();
    say("file after putting the zone back", difference(&saved, &text()));

    // P3: the minimum spoke count.
    let r: Result<BoardDesignRulesResponse, _> = live
        .board
        .raw_call(&GetBoardDesignRules {
            board: Some(live.doc.clone()),
        })
        .await;
    if let Ok(r) = r {
        let mut rules = r.rules.unwrap_or_default();
        let c = rules.constraints.get_or_insert_with(Default::default);
        say("min spokes before", c.min_resolved_spokes);
        c.min_resolved_spokes = if c.min_resolved_spokes == 1 { 2 } else { 1 };
        let r: Result<BoardDesignRulesResponse, _> = live
            .board
            .raw_call(&SetBoardDesignRules {
                board: Some(live.doc.clone()),
                rules: Some(rules),
            })
            .await;
        say(
            "min spokes after",
            format!(
                "{:?}",
                r.map(|r| r.rules.and_then(|r| r.constraints).map(|c| c.min_resolved_spokes))
            ),
        );
        live.board.save().await.unwrap();
        let pro = std::fs::read_to_string(pcb.with_extension("kicad_pro")).unwrap_or_default();
        say(
            "min spokes in the project",
            pro.lines()
                .filter(|l| l.contains("spokes"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }

    // P4: 3D models.
    let saved = text();
    let all: Vec<FootprintInstance> = live.items(KiCadObjectType::KotPcbFootprint).await;
    say(
        "models read",
        format!(
            "{} of {} footprints have one",
            all.iter().filter(|f| !models(f).is_empty()).count(),
            all.len()
        ),
    );
    let one = all.iter().find(|f| !models(f).is_empty()).cloned().unwrap();
    say("model before", format!("{:?}", models(&one)));
    let mut f = one.clone();
    let mut wanted = models(&f);
    wanted[0].offset = Some(Vector3D {
        x_nm: 1.5,
        y_nm: -2.0,
        z_nm: 0.25,
    });
    wanted[0].rotation = Some(Vector3D {
        x_nm: 0.0,
        y_nm: 0.0,
        z_nm: 90.0,
    });
    wanted.push(Footprint3DModel {
        filename: "${KIPRJMOD}/probe26.step".into(),
        scale: Some(Vector3D {
            x_nm: 1.0,
            y_nm: 1.0,
            z_nm: 1.0,
        }),
        rotation: Some(Vector3D::default()),
        offset: Some(Vector3D::default()),
        visible: true,
        opacity: 1.0,
    });
    let mut items = others(&f);
    items.extend(wanted.iter().map(|m| Any::from_msg(m).unwrap()));
    f.definition.as_mut().unwrap().items = items;
    live.update("model update", &f).await;
    let back: Vec<FootprintInstance> = live.items(KiCadObjectType::KotPcbFootprint).await;
    let back = back.into_iter().find(|g| g.id == one.id).unwrap();
    say("model after", format!("{:?}", models(&back)));
    say("models as asked", models(&back) == wanted);
    say("other items kept", others(&back).len() == others(&one).len());
    live.board.save().await.unwrap();
    say("file after the model update", difference(&saved, &text()));
    live.update("model put back", &one).await;
    live.board.save().await.unwrap();
    say("file after putting the models back", difference(&saved, &text()));

    // P7: a layer's type, in the file.
    let saved = text();
    let layer = saved
        .lines()
        .find(|l| l.contains("\"In1.Cu\""))
        .unwrap_or_default()
        .to_owned();
    say("layer line", &layer);
    let edited = if layer.contains(" power") {
        layer.replace(" power", " signal")
    } else {
        layer.replace(" signal", " power")
    };
    std::fs::write(&pcb, saved.replacen(&layer, &edited, 1)).unwrap();
    let r = live
        .board
        .raw_call_any(&RevertDocument {
            document: Some(live.doc.clone()),
        })
        .await;
    say("layer revert", format!("{:?}", r.map(|_| ())));
    say("modified after the revert", live.modified().await);
    live.board.save().await.unwrap();
    say("file after the layer type and a save", difference(&saved, &text()));
    let _ = live.board.close(true).await;
    let _ = std::fs::remove_dir_all(&dir);
}
