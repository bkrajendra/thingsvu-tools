// SPDX-License-Identifier: GPL-3.0-or-later
//! A hierarchical schematic read from its files (Phase 17.1): the root, every sheet file its sheet
//! symbols name (relative to the file that names them), and the tree of instances.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kicad_domain::hierarchy::{SheetInstance, SheetTree};
use kicad_domain::SchematicDesign;

use crate::sch::{DocError, Document};

/// The deepest hierarchy read; deeper is taken to be a loop KiCad would refuse too.
const MAX_DEPTH: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("{path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path}: {source}")]
    Doc { path: PathBuf, source: DocError },
    #[error("sheet '{sheet}' uses {file}, which is not there ({path})")]
    Missing { sheet: String, file: String, path: PathBuf },
    #[error("sheet '{sheet}' uses {file}, which contains itself: the hierarchy loops")]
    Loop { sheet: String, file: String },
}

/// Every sheet file of a project, parsed once each, and the tree of instances over them.
pub struct ProjectSheets {
    pub tree: SheetTree,
    /// Each file by the name the tree gives it (`SheetInstance::file`), with its full path.
    pub files: BTreeMap<String, (PathBuf, Document)>,
}

impl ProjectSheets {
    /// The design of one instance: its file's items, with references for that instance.
    pub fn design(&self, instance: &SheetInstance) -> Option<SchematicDesign> {
        let (_, doc) = self.files.get(&instance.file)?;
        Some(if instance.is_root() {
            doc.design()
        } else {
            doc.design_for_instance(&instance.uuid_path())
        })
    }

    /// Designs of every instance, by path.
    pub fn designs(&self) -> BTreeMap<String, SchematicDesign> {
        self.tree
            .instances()
            .into_iter()
            .filter_map(|i| Some((i.path.clone(), self.design(i)?)))
            .collect()
    }
}

/// Reads `root` and every sheet below it.
pub fn load(root: &Path) -> Result<ProjectSheets, LoadError> {
    let mut files = BTreeMap::new();
    let doc = read(root)?;
    let name = root
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let page = doc
        .root()
        .child("sheet_instances")
        .and_then(|s| s.children("path").find(|p| p.arg_text(0) == Some("/")))
        .and_then(|p| p.child_text("page"))
        .unwrap_or("1")
        .to_owned();
    let mut top = SheetInstance {
        path: "/".into(),
        ids: vec![doc.uuid().to_owned()],
        name,
        file: file.clone(),
        page,
        children: vec![],
    };
    let dir = root.parent().unwrap_or(Path::new(".")).to_owned();
    files.insert(file.clone(), (root.to_owned(), doc));
    children(&mut top, &dir, &mut files, &mut vec![file.to_ascii_lowercase()])?;
    Ok(ProjectSheets {
        tree: SheetTree { root: top },
        files,
    })
}

fn read(path: &Path) -> Result<Document, LoadError> {
    let text = std::fs::read_to_string(path).map_err(|source| LoadError::Read {
        path: path.to_owned(),
        source,
    })?;
    Document::parse(text).map_err(|source| LoadError::Doc {
        path: path.to_owned(),
        source,
    })
}

fn children(
    parent: &mut SheetInstance,
    dir: &Path,
    files: &mut BTreeMap<String, (PathBuf, Document)>,
    ancestry: &mut Vec<String>,
) -> Result<(), LoadError> {
    let sheets = {
        let (_, doc) = &files[&parent.file];
        doc.sheet_symbols(Some(&parent.uuid_path()))
    };
    for sheet in sheets {
        let key = sheet.file.to_ascii_lowercase();
        if ancestry.contains(&key) || ancestry.len() >= MAX_DEPTH {
            return Err(LoadError::Loop {
                sheet: sheet.name,
                file: sheet.file,
            });
        }
        let path = dir.join(&sheet.file);
        if !files.contains_key(&sheet.file) {
            if !path.is_file() {
                return Err(LoadError::Missing {
                    sheet: sheet.name,
                    file: sheet.file,
                    path,
                });
            }
            let doc = read(&path)?;
            files.insert(sheet.file.clone(), (path.clone(), doc));
        }
        let mut ids = parent.ids.clone();
        ids.push(sheet.id.clone());
        let mut child = SheetInstance {
            path: format!("{}{}/", parent.path, sheet.name),
            ids,
            name: sheet.name.clone(),
            file: sheet.file.clone(),
            page: sheet.page.clone(),
            children: vec![],
        };
        let child_dir = path.parent().unwrap_or(dir).to_owned();
        ancestry.push(key);
        children(&mut child, &child_dir, files, ancestry)?;
        ancestry.pop();
        parent.children.push(child);
    }
    // KiCad lists sub-sheets by page number (a number where the page is one), then by name.
    parent.children.sort_by(|a, b| {
        let key = |s: &SheetInstance| {
            (
                s.page.trim().parse::<u64>().unwrap_or(u64::MAX),
                s.page.clone(),
                s.name.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = r#"(kicad_sch (version 20261015) (generator "eeschema") (uuid "r00t")
  (paper "A4") (lib_symbols)
  (global_label "SDA" (shape bidirectional) (at 10 10 0) (uuid "g1"))
  (sheet (at 50 50) (size 30 20) (uuid "s1")
    (property "Sheetname" "CH1" (at 50 49 0))
    (property "Sheetfile" "channel.kicad_sch" (at 50 71 0))
    (pin "IN" input (at 50 55 180) (uuid "p1"))
    (pin "OUT" output (at 80 55 0) (uuid "p2"))
    (instances (project "mixer" (path "/r00t" (page "2")))))
  (sheet (at 100 50) (size 30 20) (uuid "s2")
    (property "Sheetname" "CH2" (at 100 49 0))
    (property "Sheetfile" "channel.kicad_sch" (at 100 71 0))
    (instances (project "mixer" (path "/r00t" (page "3")))))
  (sheet_instances (path "/" (page "1"))))"#;

    const CHANNEL: &str = r#"(kicad_sch (version 20261015) (generator "eeschema") (uuid "c4a1")
  (paper "A4") (lib_symbols)
  (hierarchical_label "OUT" (shape output) (at 20 20 0) (uuid "h1"))
  (symbol (lib_id "Device:R") (at 30 30 0) (unit 1) (uuid "sym1")
    (property "Reference" "R1" (at 30 28 0))
    (property "Value" "10k" (at 30 32 0))
    (instances (project "mixer"
      (path "/r00t/s1" (reference "R11") (unit 1))
      (path "/r00t/s2" (reference "R21") (unit 1))))))"#;

    fn project(files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "thingsvu-sexpr-hier-{}-{}",
            std::process::id(),
            files.len() + files.iter().map(|f| f.1.len()).sum::<usize>()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        dir.join(files[0].0)
    }

    #[test]
    fn the_tree_and_each_instance_references() {
        let root = project(&[("mixer.kicad_sch", ROOT), ("channel.kicad_sch", CHANNEL)]);
        let p = load(&root).unwrap();
        let rows: Vec<(String, String, String)> = p
            .tree
            .instances()
            .iter()
            .map(|i| (i.path.clone(), i.uuid_path(), i.page.clone()))
            .collect();
        assert_eq!(
            rows,
            [
                ("/".into(), "/r00t".into(), "1".into()),
                ("/CH1/".into(), "/r00t/s1".into(), "2".into()),
                ("/CH2/".into(), "/r00t/s2".into(), "3".into()),
            ]
        );
        assert_eq!(p.files.len(), 2, "a shared file is read once");
        let designs = p.designs();
        assert_eq!(designs["/CH1/"].symbols[0].reference, "R11");
        assert_eq!(designs["/CH2/"].symbols[0].reference, "R21");
        assert_eq!(designs["/CH1/"].hier_labels[0].text, "OUT");
        let root_design = &designs["/"];
        assert_eq!(
            root_design.global_labels[0].shape,
            kicad_domain::schematic::LabelShape::Bidirectional
        );
        let ch1 = &root_design.sheets[0];
        assert_eq!(
            (ch1.name.as_str(), ch1.file.as_str(), ch1.page.as_str()),
            ("CH1", "channel.kicad_sch", "2")
        );
        assert_eq!(ch1.pins.len(), 2);
        assert_eq!(ch1.pins[0].side, kicad_domain::schematic::SheetSide::Left);
        assert_eq!(ch1.pins[1].side, kicad_domain::schematic::SheetSide::Right);
        let f = kicad_domain::hierarchy::port_findings(&p.tree, &designs);
        let codes: Vec<_> = f.iter().map(|f| (f.code, f.objects[0].clone())).collect();
        assert!(
            codes.contains(&("SHEET_PIN_UNMATCHED", "/CH1/IN".to_owned())),
            "{codes:?}"
        );
        assert!(
            codes.contains(&("HIER_LABEL_UNUSED", "/CH2/OUT".to_owned())),
            "{codes:?}"
        );
        assert!(codes.contains(&("GLOBAL_LABEL_SINGLE", "SDA".to_owned())), "{codes:?}");
    }

    #[test]
    fn missing_files_and_loops_are_refused() {
        let root = project(&[("lonely.kicad_sch", ROOT)]);
        assert!(matches!(load(&root), Err(LoadError::Missing { .. })));
        let looping = CHANNEL.replace(
            "(paper \"A4\")",
            "(paper \"A4\") (sheet (at 1 1) (size 5 5) (uuid \"s9\") (property \"Sheetname\" \"again\" (at 0 0 0)) (property \"Sheetfile\" \"channel.kicad_sch\" (at 0 0 0)))",
        );
        let root = project(&[("mixer.kicad_sch", ROOT), ("channel.kicad_sch", &looping)]);
        assert!(matches!(load(&root), Err(LoadError::Loop { .. })));
    }
}
