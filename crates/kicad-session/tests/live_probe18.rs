// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 18.0 probe: how does a headless KiCad that is already running learn of a project symbol
//! library? (a) the table file written on disk; (b) `AddLibraryTableEntry` over the API;
//! (c) `ReloadLibrary` after a library file it knows gains a symbol. Skipped unless `KICAD_LIVE=1`.

use kicad_ipc::proto::kiapi::common::commands::{AddLibraryTableEntry, PlaceFromLibraryResponse, ReloadLibrary};
use kicad_ipc::proto::kiapi::common::types::{
    ItemHeader, LibraryIdentifier, LibraryTableEntry, LibraryTableScope, LibraryType, Vector2,
};
use kicad_ipc::proto::kiapi::schematic::commands::PlaceSymbolFromLibrary;
use kicad_session::{OpenTarget, Session, SessionConfig};

fn sym(names: &[&str]) -> String {
    let mut s = String::from("(kicad_symbol_lib (version 20211014) (generator probe)\n");
    for n in names {
        s.push_str(&format!(
            "  (symbol \"{n}\" (in_bom yes) (on_board yes)
    (property \"Reference\" \"U\" (at 0 5 0) (effects (font (size 1.27 1.27))))
    (property \"Value\" \"{n}\" (at 0 -5 0) (effects (font (size 1.27 1.27))))
    (rectangle (start -5.08 2.54) (end 5.08 -2.54) (stroke (width 0.254) (type default)) (fill (type background)))
    (pin input line (at -7.62 0 0) (length 2.54) (name \"IN\" (effects (font (size 1.27 1.27)))) (number \"1\" (effects (font (size 1.27 1.27)))))
  )
"
        ));
    }
    s.push_str(")\n");
    s
}

async fn place(session: &Session, lib: &str, name: &str, label: &str, wait_s: u64) -> bool {
    let started = std::time::Instant::now();
    loop {
        let r: Result<PlaceFromLibraryResponse, _> = session
            .raw_call(&PlaceSymbolFromLibrary {
                header: Some(ItemHeader {
                    document: Some(session.document_specifier().clone()),
                    ..Default::default()
                }),
                lib_id: Some(LibraryIdentifier {
                    library_nickname: lib.into(),
                    entry_name: name.into(),
                }),
                position: Some(Vector2 {
                    x_nm: 50_800_000,
                    y_nm: 50_800_000,
                }),
                ..Default::default()
            })
            .await;
        match r {
            Ok(_) => {
                println!("PROBE18 {label}: placed after {:?}", started.elapsed());
                return true;
            }
            Err(_) if started.elapsed() < std::time::Duration::from_secs(wait_s) => {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await
            }
            Err(e) => {
                println!("PROBE18 {label}: not found after {:?}: {e:?}", started.elapsed());
                return false;
            }
        }
    }
}

#[tokio::test]
async fn a_project_library_added_while_running() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let dir = std::env::temp_dir().join(format!("thingsvu-probe18-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("libraries")).unwrap();
    let path = dir.join("p.kicad_sch");
    let session = Session::open_headless(&SessionConfig::default(), &installs, OpenTarget::New(path.clone()))
        .await
        .unwrap();
    session.save().await.unwrap();

    // (a) The table written on disk.
    std::fs::write(dir.join("libraries/a.kicad_sym"), sym(&["PART_A"])).unwrap();
    std::fs::write(
        dir.join("sym-lib-table"),
        "(sym_lib_table\n  (version 7)\n  (lib (name \"liba\")(type \"KiCad\")(uri \"${KIPRJMOD}/libraries/a.kicad_sym\")(options \"\")(descr \"\"))\n)\n",
    )
    .unwrap();
    place(&session, "liba", "PART_A", "(a) table on disk", 12).await;
    let r = session
        .raw_client()
        .await
        .call_any(&ReloadLibrary {
            r#type: LibraryType::LtSymbol as i32,
            scope: LibraryTableScope::LtsProject as i32,
            nickname: vec![],
        })
        .await;
    println!(
        "PROBE18 (a) ReloadLibrary project: {:?}",
        r.map(|a| a.map(|a| a.type_url))
    );
    place(&session, "liba", "PART_A", "(a) after ReloadLibrary", 20).await;

    // (b) The entry added over the API.
    std::fs::write(dir.join("libraries/b.kicad_sym"), sym(&["PART_B"])).unwrap();
    let r = session
        .raw_client()
        .await
        .call_any(&AddLibraryTableEntry {
            entry: Some(LibraryTableEntry {
                nickname: "libb".into(),
                uri: "${KIPRJMOD}/libraries/b.kicad_sym".into(),
                r#type: LibraryType::LtSymbol as i32,
                scope: LibraryTableScope::LtsProject as i32,
                description: "probe".into(),
                ..Default::default()
            }),
            scope: LibraryTableScope::LtsProject as i32,
        })
        .await;
    println!("PROBE18 (b) AddLibraryTableEntry: {:?}", r.map(|a| a.map(|a| a.value)));
    place(&session, "libb", "PART_B", "(b) entry added over the API", 20).await;
    println!(
        "PROBE18 (b) table on disk now: {}",
        std::fs::read_to_string(dir.join("sym-lib-table"))
            .unwrap_or_default()
            .replace('\n', " ")
    );

    // (c) A known library gains a symbol, then ReloadLibrary by nickname.
    std::fs::write(dir.join("libraries/b.kicad_sym"), sym(&["PART_B", "PART_C"])).unwrap();
    place(&session, "libb", "PART_C", "(c) new symbol, no reload", 6).await;
    let r = session
        .raw_client()
        .await
        .call_any(&ReloadLibrary {
            r#type: LibraryType::LtSymbol as i32,
            scope: LibraryTableScope::LtsProject as i32,
            nickname: vec!["libb".into()],
        })
        .await;
    println!("PROBE18 (c) ReloadLibrary libb: {:?}", r.map(|a| a.map(|a| a.type_url)));
    place(&session, "libb", "PART_C", "(c) after ReloadLibrary", 20).await;
}
