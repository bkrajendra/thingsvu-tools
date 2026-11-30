// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 17.0 probe: hierarchical schematics over the API. On copies of KiCad's
//! `complex_hierarchy` and `multichannel` demos in a headless KiCad: the sheet tree, items on each
//! sheet by path, per-instance references, the netlist's names, and creating sheet symbols (for an
//! existing file and a new one), sheet pins, global and hierarchical labels, then saving.
//! Skipped unless `KICAD_LIVE=1`.

use std::path::{Path, PathBuf};

use kicad_ipc::proto::kiapi::common::commands::{
    BeginCommit, BeginCommitResponse, CommitAction, CreateItems, CreateItemsResponse, EndCommit, GetItems,
    GetItemsResponse, SaveDocument,
};
use kicad_ipc::proto::kiapi::common::types::{
    document_specifier, DocumentSpecifier, ItemHeader, KiCadObjectType, SheetPath, Text, Vector2,
};
use kicad_ipc::proto::kiapi::schematic::commands::{
    GetSchematicHierarchy, GetSchematicNetlist, SchematicHierarchyResponse, SchematicNetlistResponse,
};
use kicad_ipc::proto::kiapi::schematic::types::{
    GlobalLabel, HierarchicalLabel, SchematicField, SchematicLabelShape, SchematicSymbolInstance, SheetInstance,
    SheetPin, SheetSide, SheetSymbol,
};
use kicad_session::{OpenTarget, Session, SessionConfig};
use prost::Name;
use prost_types::Any;

fn copy_demo(name: &str, tag: &str) -> Option<PathBuf> {
    let source = Path::new(r"D:\Program Files\KiCad\10.99\share\kicad\demos").join(name);
    if !source.is_dir() {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-probe17-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&source, &dir);
    Some(dir)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

fn walk(s: &SheetInstance, depth: usize, out: &mut Vec<(SheetPath, String)>) {
    let path = s.path.clone().unwrap_or_default();
    println!(
        "PROBE tree {}{} name={:?} file={:?} page={:?} path={:?} ids={}",
        "  ".repeat(depth),
        path.path_human_readable,
        s.name,
        s.filename,
        s.page_number,
        path.path_human_readable,
        path.path.len()
    );
    out.push((path, s.filename.clone()));
    for c in &s.children {
        walk(c, depth + 1, out);
    }
}

fn on_sheet(doc: &DocumentSpecifier, path: &SheetPath) -> DocumentSpecifier {
    DocumentSpecifier {
        r#type: doc.r#type,
        identifier: Some(document_specifier::Identifier::SheetPath(path.clone())),
        ..doc.clone()
    }
}

async fn items(
    session: &Session,
    doc: &DocumentSpecifier,
    types: &[KiCadObjectType],
) -> Result<GetItemsResponse, String> {
    session
        .raw_call(&GetItems {
            header: Some(ItemHeader {
                document: Some(doc.clone()),
                ..Default::default()
            }),
            types: types.iter().map(|t| *t as i32).collect(),
        })
        .await
        .map_err(|e| format!("{e:?}"))
}

async fn tree(session: &Session, doc: &DocumentSpecifier) -> Vec<(SheetPath, String)> {
    let h: Result<SchematicHierarchyResponse, _> = session
        .raw_call(&GetSchematicHierarchy {
            document: Some(doc.clone()),
        })
        .await;
    let mut sheets = Vec::new();
    match h {
        Ok(h) => {
            for s in &h.top_level_sheets {
                walk(s, 0, &mut sheets);
            }
        }
        Err(e) => println!("PROBE GetSchematicHierarchy ERR {e:?}"),
    }
    sheets
}

async fn read_each_sheet(session: &Session, doc: &DocumentSpecifier, sheets: &[(SheetPath, String)]) {
    for (path, file) in sheets {
        let d = on_sheet(doc, path);
        match items(
            session,
            &d,
            &[
                KiCadObjectType::KotSchSymbol,
                KiCadObjectType::KotSchSheet,
                KiCadObjectType::KotSchHierLabel,
                KiCadObjectType::KotSchGlobalLabel,
                KiCadObjectType::KotSchLabel,
            ],
        )
        .await
        {
            Ok(r) => {
                let mut refs = Vec::new();
                let mut paths = std::collections::BTreeSet::new();
                let (mut sheets_n, mut hier, mut global, mut local) = (0, Vec::new(), Vec::new(), 0);
                for any in &r.items {
                    if any.type_url == SchematicSymbolInstance::type_url() {
                        let s: SchematicSymbolInstance = any.to_msg().unwrap();
                        refs.push(
                            s.reference_field
                                .as_ref()
                                .and_then(|f| f.text.as_ref())
                                .map(|t| t.text.clone())
                                .unwrap_or_default(),
                        );
                        paths.insert(s.path.map(|p| p.path_human_readable).unwrap_or_default());
                    } else if any.type_url == SheetSymbol::type_url() {
                        let s: SheetSymbol = any.to_msg().unwrap();
                        sheets_n += 1;
                        println!(
                            "PROBE   sheet symbol name={:?} file={:?} pins={:?} page={:?} path={:?}",
                            s.name_field.and_then(|f| f.text).map(|t| t.text),
                            s.filename_field.and_then(|f| f.text).map(|t| t.text),
                            s.pins
                                .iter()
                                .map(|p| p.text.as_ref().map(|t| t.text.clone()).unwrap_or_default())
                                .collect::<Vec<_>>(),
                            s.page_number,
                            s.path.map(|p| p.path_human_readable)
                        );
                    } else if any.type_url == HierarchicalLabel::type_url() {
                        let l: HierarchicalLabel = any.to_msg().unwrap();
                        hier.push(l.text.map(|t| t.text).unwrap_or_default());
                    } else if any.type_url == GlobalLabel::type_url() {
                        let l: GlobalLabel = any.to_msg().unwrap();
                        global.push(l.text.map(|t| t.text).unwrap_or_default());
                    } else {
                        local += 1;
                    }
                }
                refs.sort();
                println!(
                    "PROBE sheet {} ({file}): {} symbols, refs {:?}, symbol paths {:?}, {} sheet symbols, hier {:?}, global {:?}, local {}",
                    path.path_human_readable,
                    refs.len(),
                    refs.iter().filter(|r| !r.starts_with('#')).take(12).collect::<Vec<_>>(),
                    paths,
                    sheets_n,
                    hier,
                    global,
                    local
                );
            }
            Err(e) => println!("PROBE sheet {} GetItems ERR {e}", path.path_human_readable),
        }
    }
}

async fn netlist(session: &Session, doc: &DocumentSpecifier) {
    let r: Result<SchematicNetlistResponse, _> = session
        .raw_call(&GetSchematicNetlist {
            document: Some(doc.clone()),
            types: vec![],
        })
        .await;
    match r {
        Ok(n) => {
            println!("PROBE netlist: {} nets", n.nets.len());
            for net in n.nets.iter().take(400) {
                let sheets: Vec<_> = net
                    .sheets
                    .iter()
                    .map(|s| {
                        format!(
                            "{}:{}",
                            s.path
                                .as_ref()
                                .map(|p| p.path_human_readable.clone())
                                .unwrap_or_default(),
                            s.items.len()
                        )
                    })
                    .collect();
                if sheets.len() > 1 || !net.name.starts_with("Net-") {
                    println!("PROBE   net {:?} sheets {:?}", net.name, sheets);
                }
            }
        }
        Err(e) => println!("PROBE GetSchematicNetlist ERR {e:?}"),
    }
}

fn text(s: &str, x: i64, y: i64) -> Option<Text> {
    Some(Text {
        position: Some(Vector2 { x_nm: x, y_nm: y }),
        text: s.into(),
        ..Default::default()
    })
}

fn field(name: &str, value: &str, x: i64, y: i64) -> Option<SchematicField> {
    Some(SchematicField {
        name: name.into(),
        text: text(value, x, y),
        visible: true,
        ..Default::default()
    })
}

#[tokio::test]
async fn hierarchy_over_the_api() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    for (demo, root) in [
        ("complex_hierarchy", "complex_hierarchy.kicad_sch"),
        ("multichannel", "multichannel_mixer.kicad_sch"),
    ] {
        let Some(dir) = copy_demo(demo, demo) else {
            println!("PROBE {demo} not installed");
            continue;
        };
        println!("PROBE ===== {demo}");
        let session = Session::open_headless(
            &SessionConfig::default(),
            &installs,
            OpenTarget::Existing(dir.join(root)),
        )
        .await
        .unwrap();
        let doc = session.document_specifier().clone();
        println!("PROBE document {doc:?}");
        let sheets = tree(&session, &doc).await;
        read_each_sheet(&session, &doc, &sheets).await;
        netlist(&session, &doc).await;
        // Without a sheet path in the request: what does GetItems return?
        let all = items(&session, &doc, &[KiCadObjectType::KotSchSymbol]).await;
        println!(
            "PROBE GetItems with the session's document: {:?} symbols",
            all.map(|r| r.items.len())
        );

        if demo == "complex_hierarchy" {
            let header = || {
                Some(ItemHeader {
                    document: Some(doc.clone()),
                    ..Default::default()
                })
            };
            let commit: Result<BeginCommitResponse, _> = session.raw_call(&BeginCommit { header: header() }).await;
            println!("PROBE BeginCommit {:?}", commit.as_ref().map(|c| c.id.clone()));
            let mm = 1_000_000i64;
            let sheet = |name: &str, file: &str, x: i64, pins: Vec<SheetPin>| SheetSymbol {
                position: Some(Vector2 {
                    x_nm: x * mm,
                    y_nm: 200 * mm,
                }),
                size: Some(Vector2 {
                    x_nm: 30 * mm,
                    y_nm: 20 * mm,
                }),
                name_field: field("Sheetname", name, x * mm, 199 * mm),
                filename_field: field("Sheetfile", file, x * mm, 221 * mm),
                pins,
                ..Default::default()
            };
            let pin = |name: &str, x: i64, y: i64| SheetPin {
                position: Some(Vector2 {
                    x_nm: x * mm,
                    y_nm: y * mm,
                }),
                text: text(name, x * mm, y * mm),
                side: SheetSide::ShsLeft as i32,
                shape: SchematicLabelShape::SlshInput as i32,
                ..Default::default()
            };
            let items_to_create = vec![
                Any::from_msg(&sheet(
                    "probe_again",
                    "ampli_ht.kicad_sch",
                    40,
                    vec![pin("PROBE_IN", 40, 205)],
                ))
                .unwrap(),
                Any::from_msg(&sheet(
                    "probe_new",
                    "probe_new.kicad_sch",
                    100,
                    vec![pin("NEW_IN", 100, 205)],
                ))
                .unwrap(),
                Any::from_msg(&GlobalLabel {
                    position: Some(Vector2 {
                        x_nm: 40 * mm,
                        y_nm: 240 * mm,
                    }),
                    text: text("PROBE_GLOBAL", 40 * mm, 240 * mm),
                    shape: SchematicLabelShape::SlshBidi as i32,
                    ..Default::default()
                })
                .unwrap(),
                Any::from_msg(&HierarchicalLabel {
                    position: Some(Vector2 {
                        x_nm: 60 * mm,
                        y_nm: 240 * mm,
                    }),
                    text: text("PROBE_HIER", 60 * mm, 240 * mm),
                    shape: SchematicLabelShape::SlshOutput as i32,
                    ..Default::default()
                })
                .unwrap(),
            ];
            let r: Result<CreateItemsResponse, _> = session
                .raw_call(&CreateItems {
                    header: header(),
                    items: items_to_create,
                    container: None,
                })
                .await;
            match &r {
                Ok(r) => {
                    for c in &r.created_items {
                        println!(
                            "PROBE create status {:?} type {:?}",
                            c.status,
                            c.item.as_ref().map(|i| i.type_url.clone())
                        );
                        if let Some(i) = &c.item {
                            if i.type_url == SheetSymbol::type_url() {
                                let s: SheetSymbol = i.to_msg().unwrap();
                                println!("PROBE   created sheet {s:?}");
                            }
                        }
                    }
                }
                Err(e) => println!("PROBE CreateItems ERR {e:?}"),
            }
            if let Ok(c) = commit {
                let r = session
                    .raw_client()
                    .await
                    .call_any(&EndCommit {
                        id: c.id,
                        action: CommitAction::CmaCommit as i32,
                        header: header(),
                        message: "probe".into(),
                    })
                    .await;
                println!("PROBE EndCommit {:?}", r.map(|_| ()));
            }
            println!("PROBE ----- after create");
            let sheets = tree(&session, &doc).await;
            read_each_sheet(&session, &doc, &sheets).await;
            let r = session
                .raw_client()
                .await
                .call_any(&SaveDocument {
                    document: Some(doc.clone()),
                })
                .await;
            println!("PROBE SaveDocument {:?}", r.map(|_| ()));
            for f in std::fs::read_dir(&dir).unwrap() {
                let f = f.unwrap();
                println!("PROBE file {:?} {} bytes", f.file_name(), f.metadata().unwrap().len());
            }
            let root_text = std::fs::read_to_string(dir.join(root)).unwrap();
            for needle in [
                "probe_again",
                "probe_new",
                "PROBE_GLOBAL",
                "PROBE_HIER",
                "PROBE_IN",
                "(version",
            ] {
                println!(
                    "PROBE root file has {needle}: {}",
                    root_text.lines().find(|l| l.contains(needle)).unwrap_or("-")
                );
            }
            if let Ok(t) = std::fs::read_to_string(dir.join("probe_new.kicad_sch")) {
                println!(
                    "PROBE new sheet file:\n{}",
                    t.lines().take(20).collect::<Vec<_>>().join("\n")
                );
            }
        }
        drop(session);
    }
}

/// Part 3: which saves fail? The demo saved untouched, after a label on the root, and after a
/// label on a shared sub-sheet; and the same for a plain one-sheet project.
#[tokio::test]
async fn which_saves_fail() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    for demo in ["complex_hierarchy", "multichannel"] {
        let Some(dir) = copy_demo(demo, &format!("save-{demo}")) else {
            return;
        };
        let root = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| {
                p.extension().is_some_and(|e| e == "kicad_sch")
                    && p.file_stem().unwrap().to_string_lossy()
                        == std::fs::read_dir(&dir)
                            .unwrap()
                            .filter_map(|e| e.ok().map(|e| e.path()))
                            .find(|q| q.extension().is_some_and(|e| e == "kicad_pro"))
                            .unwrap()
                            .file_stem()
                            .unwrap()
                            .to_string_lossy()
            })
            .unwrap();
        let session = Session::open_headless(&SessionConfig::default(), &installs, OpenTarget::Existing(root.clone()))
            .await
            .unwrap();
        let doc = session.document_specifier().clone();
        let save = |label: &'static str| {
            let doc = doc.clone();
            let session = &session;
            async move {
                let r = session
                    .raw_client()
                    .await
                    .call_any(&SaveDocument { document: Some(doc) })
                    .await;
                println!("PROBE3 {demo} save {label}: {:?}", r.map(|_| ()));
            }
        };
        save("untouched").await;
        let sheets = tree(&session, &doc).await;
        let mm = 1_000_000i64;
        if let Some((path, _)) = sheets.first() {
            let d = on_sheet(&doc, path);
            let r: Result<CreateItemsResponse, _> = session
                .raw_call(&CreateItems {
                    header: Some(ItemHeader {
                        document: Some(d),
                        ..Default::default()
                    }),
                    items: vec![Any::from_msg(&GlobalLabel {
                        position: Some(Vector2 {
                            x_nm: 20 * mm,
                            y_nm: 20 * mm,
                        }),
                        text: text("PROBE3", 20 * mm, 20 * mm),
                        shape: SchematicLabelShape::SlshBidi as i32,
                        ..Default::default()
                    })
                    .unwrap()],
                    container: None,
                })
                .await;
            println!(
                "PROBE3 label on {}: {:?}",
                path.path_human_readable,
                r.map(|r| r.created_items.len())
            );
            save("after label").await;
        }
        drop(session);
    }
}

/// Part 4: a new sheet symbol, then save and reload. (a) a new file written first; (b) a second
/// instance of an existing file. After the reload: items inside, a symbol placed in a shared
/// sheet (waiting for the libraries), references per instance, and the CLI netlist.
#[tokio::test]
async fn new_sheet_then_reload() {
    use kicad_ipc::proto::kiapi::common::commands::PlaceFromLibraryResponse;
    use kicad_ipc::proto::kiapi::common::types::LibraryIdentifier;
    use kicad_ipc::proto::kiapi::schematic::commands::PlaceSymbolFromLibrary;
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let mm = 1_000_000i64;
    for (case, name, file) in [
        ("a", "probe_new", "probe_new.kicad_sch"),
        ("b", "probe_again", "ampli_ht.kicad_sch"),
    ] {
        let Some(dir) = copy_demo("complex_hierarchy", &format!("reload-{case}")) else {
            return;
        };
        let root = dir.join("complex_hierarchy.kicad_sch");
        if case == "a" {
            std::fs::write(dir.join(file), kicad_sexpr::empty_schematic(20261015, "10.99")).unwrap();
        }
        let session = Session::open_headless(&SessionConfig::default(), &installs, OpenTarget::Existing(root.clone()))
            .await
            .unwrap();
        let doc = session.document_specifier().clone();
        let hdr = |d: &DocumentSpecifier| {
            Some(ItemHeader {
                document: Some(d.clone()),
                ..Default::default()
            })
        };
        let r: Result<CreateItemsResponse, _> = session
            .raw_call(&CreateItems {
                header: hdr(&doc),
                items: vec![Any::from_msg(&SheetSymbol {
                    position: Some(Vector2 {
                        x_nm: 100 * mm,
                        y_nm: 200 * mm,
                    }),
                    size: Some(Vector2 {
                        x_nm: 30 * mm,
                        y_nm: 20 * mm,
                    }),
                    name_field: field("Sheetname", name, 100 * mm, 199 * mm),
                    filename_field: field("Sheetfile", file, 100 * mm, 221 * mm),
                    ..Default::default()
                })
                .unwrap()],
                container: None,
            })
            .await;
        println!("PROBE4{case} create: {:?}", r.map(|r| r.created_items.len()));
        let r = session
            .raw_client()
            .await
            .call_any(&SaveDocument {
                document: Some(doc.clone()),
            })
            .await;
        println!("PROBE4{case} save after create: {:?}", r.map(|_| ()));
        let on_disk = std::fs::read_to_string(&root).unwrap();
        println!(
            "PROBE4{case} root on disk has the sheet: {}",
            on_disk.contains(&format!("\"{name}\""))
        );
        let reload = session.reload(true).await;
        println!("PROBE4{case} reload: {:?}", reload.map(|r| r.counts_after));
        let sheets = tree(&session, &doc).await;
        read_each_sheet(&session, &doc, &sheets).await;
        let path_of = |n: &str| {
            sheets
                .iter()
                .find(|(p, _)| p.path_human_readable == n)
                .map(|(p, _)| p.clone())
        };
        let target = if case == "a" {
            "/probe_new/"
        } else {
            "/ampli_ht_vertical/"
        };
        let d = on_sheet(&doc, &path_of(target).unwrap());
        let r: Result<CreateItemsResponse, _> = session
            .raw_call(&CreateItems {
                header: hdr(&d),
                items: vec![Any::from_msg(&HierarchicalLabel {
                    position: Some(Vector2 {
                        x_nm: 50 * mm,
                        y_nm: 50 * mm,
                    }),
                    text: text("NEW_IN", 50 * mm, 50 * mm),
                    shape: SchematicLabelShape::SlshInput as i32,
                    ..Default::default()
                })
                .unwrap()],
                container: None,
            })
            .await;
        println!("PROBE4{case} label on {target}: {:?}", r.map(|r| r.created_items.len()));
        let started = std::time::Instant::now();
        loop {
            let r: Result<PlaceFromLibraryResponse, _> = session
                .raw_call(&PlaceSymbolFromLibrary {
                    header: hdr(&d),
                    lib_id: Some(LibraryIdentifier {
                        library_nickname: "Device".into(),
                        entry_name: "R".into(),
                    }),
                    position: Some(Vector2 {
                        x_nm: 80 * mm,
                        y_nm: 50 * mm,
                    }),
                    reference: Some("R950".into()),
                    ..Default::default()
                })
                .await;
            match r {
                Ok(r) => {
                    let s: SchematicSymbolInstance = r.item.unwrap().to_msg().unwrap();
                    println!(
                        "PROBE4{case} placed on {target} after {:?}: ref {:?} path {:?}",
                        started.elapsed(),
                        s.reference_field.and_then(|f| f.text).map(|t| t.text),
                        s.path.map(|p| p.path_human_readable)
                    );
                    break;
                }
                Err(e) if started.elapsed() < std::time::Duration::from_secs(120) => {
                    let _ = e;
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
                Err(e) => {
                    println!("PROBE4{case} place ERR {e:?}");
                    break;
                }
            }
        }
        let sheets = tree(&session, &doc).await;
        read_each_sheet(&session, &doc, &sheets).await;
        let r = session
            .raw_client()
            .await
            .call_any(&SaveDocument {
                document: Some(doc.clone()),
            })
            .await;
        println!("PROBE4{case} save after edits: {:?}", r.map(|_| ()));
        let child = std::fs::read_to_string(dir.join(file)).unwrap();
        println!(
            "PROBE4{case} child file: hier label {}, R950 {}",
            child.contains("hierarchical_label \"NEW_IN\""),
            child.contains("\"R950\"")
        );
        if let Some(i) = child.find("(reference \"R950\")") {
            let start = child[..i].rfind("(instances").unwrap_or(i);
            println!(
                "PROBE4{case} R950 instances:\n{}",
                &child[start..(i + 600).min(child.len())]
            );
        }
        drop(session);
        let cli = installs
            .iter()
            .find(|i| i.cli.to_string_lossy().contains("10.99"))
            .or(installs.first())
            .unwrap();
        match kicad_cli_runner::netlist::export_netlist(
            cli,
            &root,
            &dir.join("out.net"),
            std::time::Duration::from_secs(120),
        )
        .await
        {
            Ok(_) => {
                let t = std::fs::read_to_string(dir.join("out.net")).unwrap();
                println!(
                    "PROBE4{case} cli: refs {:?} nets {:?}",
                    t.lines()
                        .filter(|l| l.contains("(comp (ref \"R9"))
                        .map(str::trim)
                        .collect::<Vec<_>>(),
                    t.lines()
                        .filter(|l| l.contains("(net (code") && (l.contains("NEW") || l.contains("probe")))
                        .map(str::trim)
                        .collect::<Vec<_>>()
                );
            }
            Err(e) => println!("PROBE4{case} cli netlist ERR {e:?}"),
        }
    }
}

/// Part 5: references per instance. A symbol placed in a shared sheet, saved and reloaded: is it
/// listed on every instance, and can each instance's reference be set by an update on that
/// instance's path without changing the others?
#[tokio::test]
async fn references_per_instance() {
    use kicad_ipc::proto::kiapi::common::commands::{PlaceFromLibraryResponse, UpdateItems, UpdateItemsResponse};
    use kicad_ipc::proto::kiapi::common::types::LibraryIdentifier;
    use kicad_ipc::proto::kiapi::schematic::commands::PlaceSymbolFromLibrary;
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let mm = 1_000_000i64;
    let Some(dir) = copy_demo("complex_hierarchy", "refs") else {
        return;
    };
    let root = dir.join("complex_hierarchy.kicad_sch");
    let session = Session::open_headless(&SessionConfig::default(), &installs, OpenTarget::Existing(root.clone()))
        .await
        .unwrap();
    let doc = session.document_specifier().clone();
    let hdr = |d: &DocumentSpecifier| {
        Some(ItemHeader {
            document: Some(d.clone()),
            ..Default::default()
        })
    };
    let sheets = tree(&session, &doc).await;
    let path_of = |n: &str| {
        sheets
            .iter()
            .find(|(p, _)| p.path_human_readable == n)
            .map(|(p, _)| p.clone())
    };
    let vertical = on_sheet(&doc, &path_of("/ampli_ht_vertical/").unwrap());
    let horizontal = on_sheet(&doc, &path_of("/ampli_ht_horizontal/").unwrap());
    let started = std::time::Instant::now();
    let placed = loop {
        let r: Result<PlaceFromLibraryResponse, _> = session
            .raw_call(&PlaceSymbolFromLibrary {
                header: hdr(&vertical),
                lib_id: Some(LibraryIdentifier {
                    library_nickname: "Device".into(),
                    entry_name: "R".into(),
                }),
                position: Some(Vector2 {
                    x_nm: 80 * mm,
                    y_nm: 50 * mm,
                }),
                reference: Some("R250".into()),
                ..Default::default()
            })
            .await;
        match r {
            Ok(r) => break r.item.unwrap().to_msg::<SchematicSymbolInstance>().unwrap(),
            Err(_) if started.elapsed() < std::time::Duration::from_secs(120) => {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await
            }
            Err(e) => panic!("{e:?}"),
        }
    };
    let id = placed.id.clone().unwrap().value;
    println!("PROBE5 placed {id}");
    let find = |r: &GetItemsResponse| {
        r.items
            .iter()
            .filter(|a| a.type_url == SchematicSymbolInstance::type_url())
            .map(|a| a.to_msg::<SchematicSymbolInstance>().unwrap())
            .find(|s| s.id.as_ref().map(|i| i.value.as_str()) == Some(id.as_str()))
    };
    let refs = |s: &Option<SchematicSymbolInstance>| {
        s.as_ref().map(|s| {
            s.reference_field
                .as_ref()
                .and_then(|f| f.text.as_ref())
                .map(|t| t.text.clone())
        })
    };
    let h = items(&session, &horizontal, &[KiCadObjectType::KotSchSymbol])
        .await
        .unwrap();
    println!("PROBE5 before save: on horizontal {:?}", refs(&find(&h)));
    let _ = session
        .raw_client()
        .await
        .call_any(&SaveDocument {
            document: Some(doc.clone()),
        })
        .await;
    let reload = session.reload(true).await;
    println!("PROBE5 reload {:?}", reload.map(|r| r.counts_after));
    let v = items(&session, &vertical, &[KiCadObjectType::KotSchSymbol])
        .await
        .unwrap();
    let h = items(&session, &horizontal, &[KiCadObjectType::KotSchSymbol])
        .await
        .unwrap();
    println!(
        "PROBE5 after reload: vertical {:?} horizontal {:?}",
        refs(&find(&v)),
        refs(&find(&h))
    );
    if let Some(mut s) = find(&h) {
        if let Some(t) = s.reference_field.as_mut().and_then(|f| f.text.as_mut()) {
            t.text = "R350".into();
        }
        let r: Result<UpdateItemsResponse, _> = session
            .raw_call(&UpdateItems {
                header: hdr(&horizontal),
                items: vec![Any::from_msg(&s).unwrap()],
            })
            .await;
        println!(
            "PROBE5 update on horizontal: {:?}",
            r.map(|r| r.updated_items.iter().map(|u| u.status.clone()).collect::<Vec<_>>())
        );
    }
    let v = items(&session, &vertical, &[KiCadObjectType::KotSchSymbol])
        .await
        .unwrap();
    let h = items(&session, &horizontal, &[KiCadObjectType::KotSchSymbol])
        .await
        .unwrap();
    println!(
        "PROBE5 after update: vertical {:?} horizontal {:?}",
        refs(&find(&v)),
        refs(&find(&h))
    );
    let r = session
        .raw_client()
        .await
        .call_any(&SaveDocument {
            document: Some(doc.clone()),
        })
        .await;
    println!("PROBE5 save {:?}", r.map(|_| ()));
    drop(session);
    let cli = installs
        .iter()
        .find(|i| i.cli.to_string_lossy().contains("10.99"))
        .or(installs.first())
        .unwrap();
    if kicad_cli_runner::netlist::export_netlist(cli, &root, &dir.join("out.net"), std::time::Duration::from_secs(120))
        .await
        .is_ok()
    {
        let t = std::fs::read_to_string(dir.join("out.net")).unwrap();
        println!(
            "PROBE5 cli refs: {:?}",
            t.lines()
                .filter(|l| l.contains("(ref \"R250\")") || l.contains("(ref \"R350\")"))
                .count()
        );
        let n = t.matches("(comp").count();
        println!(
            "PROBE5 cli comps {n}; R250 {} R350 {}",
            t.matches("(ref \"R250\")").count(),
            t.matches("(ref \"R350\")").count()
        );
    }
}

/// Part 2: a new sub-sheet whose file is written first; items and a symbol placed on a sub-sheet
/// by path (a shared file and a new one); a pin added to an existing sheet symbol; the netlist's
/// sheet paths; save; and the CLI netlist names for the result.
#[tokio::test]
async fn editing_inside_sub_sheets() {
    use kicad_ipc::proto::kiapi::common::commands::{PlaceFromLibraryResponse, UpdateItems, UpdateItemsResponse};
    use kicad_ipc::proto::kiapi::common::types::LibraryIdentifier;
    use kicad_ipc::proto::kiapi::schematic::commands::PlaceSymbolFromLibrary;
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let Some(dir) = copy_demo("complex_hierarchy", "edit") else {
        return;
    };
    let root = dir.join("complex_hierarchy.kicad_sch");
    std::fs::write(
        dir.join("probe_new.kicad_sch"),
        kicad_sexpr::empty_schematic(20261015, "10.99"),
    )
    .unwrap();
    let session = Session::open_headless(&SessionConfig::default(), &installs, OpenTarget::Existing(root.clone()))
        .await
        .unwrap();
    let doc = session.document_specifier().clone();
    let mm = 1_000_000i64;
    let hdr = |d: &DocumentSpecifier| {
        Some(ItemHeader {
            document: Some(d.clone()),
            ..Default::default()
        })
    };
    let pin = |name: &str, x: i64, y: i64| SheetPin {
        position: Some(Vector2 {
            x_nm: x * mm,
            y_nm: y * mm,
        }),
        text: text(name, x * mm, y * mm),
        side: SheetSide::ShsLeft as i32,
        shape: SchematicLabelShape::SlshInput as i32,
        ..Default::default()
    };
    let r: Result<CreateItemsResponse, _> = session
        .raw_call(&CreateItems {
            header: hdr(&doc),
            items: vec![Any::from_msg(&SheetSymbol {
                position: Some(Vector2 {
                    x_nm: 100 * mm,
                    y_nm: 200 * mm,
                }),
                size: Some(Vector2 {
                    x_nm: 30 * mm,
                    y_nm: 20 * mm,
                }),
                name_field: field("Sheetname", "probe_new", 100 * mm, 199 * mm),
                filename_field: field("Sheetfile", "probe_new.kicad_sch", 100 * mm, 221 * mm),
                pins: vec![pin("NEW_IN", 100, 205)],
                ..Default::default()
            })
            .unwrap()],
            container: None,
        })
        .await;
    println!(
        "PROBE2 create new sheet (file written first): {:?}",
        r.as_ref()
            .map(|r| r.created_items.iter().map(|c| c.status.clone()).collect::<Vec<_>>())
    );
    let sheets = tree(&session, &doc).await;
    let path_of = |name: &str| {
        sheets
            .iter()
            .find(|(p, _)| p.path_human_readable == name)
            .map(|(p, _)| p.clone())
    };

    let new_doc = on_sheet(&doc, &path_of("/probe_new/").unwrap());
    let r: Result<CreateItemsResponse, _> = session
        .raw_call(&CreateItems {
            header: hdr(&new_doc),
            items: vec![
                Any::from_msg(&HierarchicalLabel {
                    position: Some(Vector2 {
                        x_nm: 50 * mm,
                        y_nm: 50 * mm,
                    }),
                    text: text("NEW_IN", 50 * mm, 50 * mm),
                    shape: SchematicLabelShape::SlshInput as i32,
                    ..Default::default()
                })
                .unwrap(),
                Any::from_msg(&GlobalLabel {
                    position: Some(Vector2 {
                        x_nm: 50 * mm,
                        y_nm: 70 * mm,
                    }),
                    text: text("PROBE_GLOBAL", 50 * mm, 70 * mm),
                    shape: SchematicLabelShape::SlshBidi as i32,
                    ..Default::default()
                })
                .unwrap(),
            ],
            container: None,
        })
        .await;
    println!(
        "PROBE2 labels on /probe_new/: {:?}",
        r.as_ref()
            .map(|r| r.created_items.iter().map(|c| c.status.clone()).collect::<Vec<_>>())
    );
    for (sheet, reference) in [("/probe_new/", "R900"), ("/ampli_ht_vertical/", "R950")] {
        let d = on_sheet(&doc, &path_of(sheet).unwrap());
        let r: Result<PlaceFromLibraryResponse, _> = session
            .raw_call(&PlaceSymbolFromLibrary {
                header: hdr(&d),
                lib_id: Some(LibraryIdentifier {
                    library_nickname: "Device".into(),
                    entry_name: "R".into(),
                }),
                position: Some(Vector2 {
                    x_nm: 80 * mm,
                    y_nm: 50 * mm,
                }),
                reference: Some(reference.into()),
                ..Default::default()
            })
            .await;
        match r {
            Ok(r) => {
                let s: SchematicSymbolInstance = r.item.unwrap().to_msg().unwrap();
                println!(
                    "PROBE2 placed on {sheet}: ref {:?} path {:?}",
                    s.reference_field.and_then(|f| f.text).map(|t| t.text),
                    s.path.map(|p| p.path_human_readable)
                );
            }
            Err(e) => println!("PROBE2 place on {sheet} ERR {e:?}"),
        }
    }
    let root_items = items(&session, &doc, &[KiCadObjectType::KotSchSheet]).await.unwrap();
    for any in &root_items.items {
        let mut s: SheetSymbol = any.to_msg().unwrap();
        if s.name_field
            .as_ref()
            .and_then(|f| f.text.as_ref())
            .map(|t| t.text.as_str())
            == Some("ampli_ht_vertical")
        {
            let at = s.position.unwrap();
            s.pins.push(SheetPin {
                position: Some(Vector2 {
                    x_nm: at.x_nm,
                    y_nm: at.y_nm + 5 * mm,
                }),
                text: text("ADDED_PIN", at.x_nm, at.y_nm + 5 * mm),
                side: SheetSide::ShsLeft as i32,
                shape: SchematicLabelShape::SlshInput as i32,
                ..Default::default()
            });
            let r: Result<UpdateItemsResponse, _> = session
                .raw_call(&UpdateItems {
                    header: hdr(&doc),
                    items: vec![Any::from_msg(&s).unwrap()],
                })
                .await;
            println!(
                "PROBE2 add pin by UpdateItems: {:?}",
                r.map(|r| r.updated_items.iter().map(|u| u.status.clone()).collect::<Vec<_>>())
            );
        }
    }
    let sheets = tree(&session, &doc).await;
    read_each_sheet(&session, &doc, &sheets).await;
    let r: Result<SchematicNetlistResponse, _> = session
        .raw_call(&GetSchematicNetlist {
            document: Some(doc.clone()),
            types: vec![],
        })
        .await;
    if let Ok(n) = r {
        for net in n
            .nets
            .iter()
            .filter(|n| n.name.contains("PIEZO_IN") || n.name.contains("PROBE") || n.name.contains("NEW"))
        {
            println!(
                "PROBE2 net {:?} sheet path lengths {:?}",
                net.name,
                net.sheets
                    .iter()
                    .map(|s| s.path.as_ref().map(|p| p.path.len()))
                    .collect::<Vec<_>>()
            );
        }
    }
    let r = session
        .raw_client()
        .await
        .call_any(&SaveDocument {
            document: Some(doc.clone()),
        })
        .await;
    println!("PROBE2 SaveDocument {:?}", r.map(|_| ()));
    let new_text = std::fs::read_to_string(dir.join("probe_new.kicad_sch")).unwrap();
    println!(
        "PROBE2 probe_new file: {} bytes, has R900 {}, hier {}, global {}",
        new_text.len(),
        new_text.contains("R900"),
        new_text.contains("hierarchical_label \"NEW_IN\""),
        new_text.contains("global_label \"PROBE_GLOBAL\"")
    );
    let amp = std::fs::read_to_string(dir.join("ampli_ht.kicad_sch")).unwrap();
    if let Some(i) = amp.find("\"R950\"") {
        let start = amp[..i].rfind("(instances").unwrap_or(i);
        println!(
            "PROBE2 ampli_ht R950 instances:\n{}",
            &amp[start..(i + 400).min(amp.len())]
        );
    }
    drop(session);
    let cli = installs
        .iter()
        .find(|i| i.cli.to_string_lossy().contains("10.99"))
        .or(installs.first())
        .unwrap();
    match kicad_cli_runner::netlist::export_netlist(
        cli,
        &root,
        &dir.join("out.net"),
        std::time::Duration::from_secs(120),
    )
    .await
    {
        Ok(_) => {
            let t = std::fs::read_to_string(dir.join("out.net")).unwrap();
            for l in t.lines().filter(|l| {
                l.contains("(net (code")
                    && (l.contains("PIEZO") || l.contains("NEW") || l.contains("PROBE") || l.contains("GND"))
            }) {
                println!("PROBE2 cli {}", l.trim());
            }
            println!(
                "PROBE2 cli R9xx refs: {:?}",
                t.lines()
                    .filter(|l| l.contains("(comp (ref \"R9"))
                    .map(str::trim)
                    .collect::<Vec<_>>()
            );
        }
        Err(e) => println!("PROBE2 cli netlist ERR {e:?}"),
    }
}

/// Part 6: does a copy of the document (as ERC takes) include the sub-sheets and their unsaved
/// changes?
#[tokio::test]
async fn save_copy_of_a_hierarchy() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let Some(dir) = copy_demo("multichannel", "copy") else {
        return;
    };
    let session = Session::open_headless(
        &SessionConfig::default(),
        &installs,
        OpenTarget::Existing(dir.join("multichannel_mixer.kicad_sch")),
    )
    .await
    .unwrap();
    let doc = session.document_specifier().clone();
    let sheets = tree(&session, &doc).await;
    let ch1 = on_sheet(&doc, &sheets[1].0);
    let mm = 1_000_000i64;
    let _: Result<CreateItemsResponse, _> = session
        .raw_call(&CreateItems {
            header: Some(ItemHeader {
                document: Some(ch1),
                ..Default::default()
            }),
            items: vec![Any::from_msg(&GlobalLabel {
                position: Some(Vector2 {
                    x_nm: 20 * mm,
                    y_nm: 20 * mm,
                }),
                text: text("UNSAVED_PROBE", 20 * mm, 20 * mm),
                ..Default::default()
            })
            .unwrap()],
            container: None,
        })
        .await;
    let out = std::env::temp_dir().join(format!("thingsvu-probe17-copyout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let copied = session.save_copy(&out).await;
    println!("PROBE6 save_copy {copied:?}");
    {
        use kicad_ipc::proto::kiapi::common::commands::{SaveCopyOfDocument, SaveOptions};
        let r = session
            .raw_client()
            .await
            .call_any(&SaveCopyOfDocument {
                document: Some(on_sheet(&doc, &sheets[1].0)),
                path: out.join("channel_strip.kicad_sch").display().to_string(),
                options: Some(SaveOptions {
                    overwrite: true,
                    include_project: false,
                }),
            })
            .await;
        println!("PROBE6 copy of CH1 by sheet path: {:?}", r.map(|_| ()));
    }
    for f in std::fs::read_dir(&out).unwrap() {
        let f = f.unwrap();
        let t = std::fs::read_to_string(f.path()).unwrap_or_default();
        println!(
            "PROBE6 file {:?} {} bytes, has UNSAVED_PROBE {}",
            f.file_name(),
            t.len(),
            t.contains("UNSAVED_PROBE")
        );
    }
}
