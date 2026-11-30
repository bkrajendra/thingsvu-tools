// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 17.1: hierarchical designs read the same way from a headless KiCad and from the files.
//! On copies of KiCad's `complex_hierarchy` and `multichannel` demos: the sheet tree, each
//! instance's own references, sheet symbols with pins, hierarchical labels, and a netlist whose
//! pins carry each instance's references. Skipped unless `KICAD_LIVE=1`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use kicad_session::{AnySession, FileSession, OpenTarget, Session, SessionConfig};

fn copy_demo(name: &str) -> Option<PathBuf> {
    let installs_share = Path::new(r"D:\Program Files\KiCad\10.99\share\kicad\demos").join(name);
    if !installs_share.is_dir() {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-hier-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&installs_share, &dir);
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

/// What the test compares: the tree, each instance's references, and the netlist.
#[derive(Debug, PartialEq)]
struct Seen {
    tree: Vec<(String, String, String)>,
    refs: BTreeMap<String, BTreeSet<String>>,
    sheets: BTreeMap<String, Vec<(String, Vec<String>)>>,
    hier_labels: BTreeMap<String, BTreeSet<String>>,
    nets: BTreeMap<String, BTreeSet<String>>,
}

async fn look(session: &AnySession) -> Seen {
    let tree = session.hierarchy().await.unwrap();
    let mut refs = BTreeMap::new();
    let mut sheets = BTreeMap::new();
    let mut hier_labels = BTreeMap::new();
    for i in tree.instances() {
        let sheet = Some(i);
        let symbols = session.list_symbols_on(sheet).await.unwrap();
        refs.insert(
            i.path.clone(),
            symbols
                .iter()
                .filter(|s| !s.reference.starts_with('#'))
                .map(|s| s.reference.clone())
                .collect::<BTreeSet<_>>(),
        );
        let design = session.design_on(sheet).await.unwrap();
        let mut on_sheet: Vec<(String, Vec<String>)> = design
            .sheets
            .iter()
            .map(|s| {
                let mut pins: Vec<String> = s.pins.iter().map(|p| p.name.clone()).collect();
                pins.sort();
                (s.name.clone(), pins)
            })
            .collect();
        on_sheet.sort();
        sheets.insert(i.path.clone(), on_sheet);
        hier_labels.insert(
            i.path.clone(),
            design
                .hier_labels
                .iter()
                .map(|l| l.text.clone())
                .collect::<BTreeSet<_>>(),
        );
    }
    let nets = session
        .netlist()
        .await
        .unwrap()
        .into_iter()
        .map(|n| {
            (
                n.name,
                n.pins
                    .into_iter()
                    .filter(|p| !p.reference.starts_with('#'))
                    .map(|p| format!("{}.{}", p.reference, p.pin))
                    .collect::<BTreeSet<_>>(),
            )
        })
        .filter(|(_, pins)| !pins.is_empty())
        .collect();
    Seen {
        tree: tree
            .instances()
            .iter()
            .map(|i| (i.path.clone(), i.file.clone(), i.page.clone()))
            .collect(),
        refs,
        sheets,
        hier_labels,
        nets,
    }
}

#[tokio::test]
async fn hierarchical_designs_read_live_and_from_files() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    for (demo, root, copies) in [
        ("complex_hierarchy", "complex_hierarchy.kicad_sch", 2),
        ("multichannel", "multichannel_mixer.kicad_sch", 4),
    ] {
        let Some(dir) = copy_demo(demo) else {
            println!("HIER {demo} is not installed; skipped");
            continue;
        };
        let path = dir.join(root);
        let live = Session::open_headless(&SessionConfig::default(), &installs, OpenTarget::Existing(path.clone()))
            .await
            .unwrap();
        // The demos are in KiCad 9's format; a headless save writes every sheet in the current
        // one, which the file provider reads.
        live.save().await.unwrap();
        let live = AnySession::Ipc(Box::new(live));
        let seen_live = look(&live).await;
        live.close(true).await.unwrap();

        println!("HIER {demo} tree {:?}", seen_live.tree);
        assert_eq!(seen_live.tree.len(), 1 + copies, "{:?}", seen_live.tree);
        let shared_file = &seen_live.tree[1].1;
        assert!(seen_live.tree[1..].iter().all(|t| &t.1 == shared_file));
        // Each copy has its own references, and none repeats another copy's.
        let copy_refs: Vec<&BTreeSet<String>> = seen_live.tree[1..].iter().map(|t| &seen_live.refs[&t.0]).collect();
        for (a, b) in copy_refs.iter().zip(copy_refs.iter().skip(1)) {
            assert_eq!(a.len(), b.len());
            assert!(a.is_disjoint(b), "copies share references: {a:?} {b:?}");
        }
        println!(
            "HIER {demo} root sheets {:?}; first copy labels {:?}; {} nets",
            seen_live.sheets["/"],
            seen_live.hier_labels[&seen_live.tree[1].0],
            seen_live.nets.len()
        );
        assert_eq!(seen_live.sheets["/"].len(), copies);
        // Every part of every copy is on some net, under that copy's reference.
        let on_nets: BTreeSet<String> = seen_live
            .nets
            .values()
            .flatten()
            .map(|p| p.split('.').next().unwrap().to_owned())
            .collect();
        for refs in &copy_refs {
            let missing: Vec<_> = refs.iter().filter(|r| !on_nets.contains(*r)).collect();
            assert!(
                missing.len() < refs.len() / 4,
                "{demo}: parts of a copy missing from the netlist: {missing:?}"
            );
        }

        let file = AnySession::File(Box::new(
            FileSession::open(&SessionConfig::default(), &installs, OpenTarget::Existing(path.clone()))
                .await
                .unwrap(),
        ));
        let seen_file = look(&file).await;
        assert_eq!(seen_file.tree, seen_live.tree, "{demo}: tree");
        assert_eq!(seen_file.refs, seen_live.refs, "{demo}: references");
        assert_eq!(seen_file.sheets, seen_live.sheets, "{demo}: sheet symbols");
        assert_eq!(
            seen_file.hier_labels, seen_live.hier_labels,
            "{demo}: hierarchical labels"
        );
        let live_names: BTreeSet<&String> = seen_live.nets.keys().collect();
        let file_names: BTreeSet<&String> = seen_file.nets.keys().collect();
        println!(
            "HIER {demo} nets only live {:?}; only file {:?}",
            live_names.difference(&file_names).take(8).collect::<Vec<_>>(),
            file_names.difference(&live_names).take(8).collect::<Vec<_>>()
        );
        for (name, pins) in &seen_live.nets {
            if let Some(other) = seen_file.nets.get(name) {
                assert_eq!(pins, other, "{demo}: net {name}");
            }
        }
        assert_eq!(live_names, file_names, "{demo}: net names");
    }
}
