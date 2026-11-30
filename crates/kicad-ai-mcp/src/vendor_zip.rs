// SPDX-License-Identifier: GPL-3.0-or-later
//! A part's download from a vendor site (SnapMagic/SnapEDA, Ultra Librarian, Component Search
//! Engine, a manufacturer), as the user saved it: a zip holding symbols, footprints, and 3D
//! models for several CAD tools. The KiCad ones are picked out (Phase 20.0a). The zip is read in
//! memory: nothing is extracted by the names it holds, and only a 3D model is written, under a
//! name of our own, to a folder of this server's.

use std::io::Read;
use std::path::{Path, PathBuf};

use kicad_domain::{ErrorCode, ToolError};
use serde::Serialize;

/// Text files larger than this are not libraries.
const MOST_TEXT: u64 = 20 * 1024 * 1024;
/// Nor are models larger than this.
const MOST_MODEL: u64 = 100 * 1024 * 1024;
const MOST_ENTRIES: usize = 5000;

/// What was taken from the zip.
#[derive(Debug, Default, Serialize)]
pub struct ZipPick {
    pub zip: String,
    pub symbol: Option<String>,
    pub footprint: Option<String>,
    pub model: Option<String>,
    /// KiCad files there were several of, and the one not taken.
    pub not_taken: Vec<String>,
    #[serde(skip)]
    pub symbol_text: Option<String>,
    #[serde(skip)]
    pub footprint_text: Option<String>,
    #[serde(skip)]
    pub model_path: Option<PathBuf>,
}

/// Which entries to take when the zip has several (a part of the entry's path, e.g. its file name).
#[derive(Debug, Default, Clone)]
pub struct ZipChoice {
    pub symbol: Option<String>,
    pub footprint: Option<String>,
    pub model: Option<String>,
}

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, m)
}

fn ext(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Prefers entries under a folder named for KiCad, then a match of `wanted`, then the newest
/// format; refuses a choice that is still open.
fn choose<'a>(
    what: &str,
    mut found: Vec<&'a str>,
    wanted: Option<&str>,
    not_taken: &mut Vec<String>,
) -> Result<Option<&'a str>, ToolError> {
    if let Some(w) = wanted {
        let w = w.to_ascii_lowercase();
        found.retain(|n| n.to_ascii_lowercase().contains(&w));
        if found.is_empty() {
            return Err(bad(format!("the zip has no {what} matching '{w}'")));
        }
    }
    if found.len() > 1 {
        let kicad: Vec<&str> = found
            .iter()
            .copied()
            .filter(|n| n.to_ascii_lowercase().contains("kicad"))
            .collect();
        if !kicad.is_empty() {
            found = kicad;
        }
    }
    match found.len() {
        0 => Ok(None),
        1 => Ok(Some(found[0])),
        _ => {
            // The same file in several formats or folders: the one with the shortest path when
            // their names agree, else ask.
            let stems: std::collections::BTreeSet<String> = found
                .iter()
                .map(|n| {
                    Path::new(n)
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_ascii_lowercase()
                })
                .collect();
            if stems.len() == 1 {
                found.sort_by_key(|n| n.len());
                not_taken.extend(found[1..].iter().map(|n| n.to_string()));
                return Ok(Some(found[0]));
            }
            Err(bad(format!(
                "the zip has {} {what}s: {}; name the one to take with zip_{what} (part of its name)",
                found.len(),
                found.join(", ")
            )))
        }
    }
}

/// Reads a vendor zip. `model_dir` is where a model is written.
pub fn read_vendor_zip(
    path: &Path,
    choice: &ZipChoice,
    model_dir: &Path,
    model_stem: &str,
) -> Result<ZipPick, ToolError> {
    let file = std::fs::File::open(path).map_err(|e| bad(format!("cannot open {}: {e}", path.display())))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| bad(format!("{} is not a zip: {e}", path.display())))?;
    if zip.len() > MOST_ENTRIES {
        return Err(bad(format!(
            "{} has {} entries; a part's zip has a few",
            path.display(),
            zip.len()
        )));
    }
    let names: Vec<String> = (0..zip.len())
        .filter_map(|i| {
            zip.by_index(i)
                .ok()
                .filter(|f| f.is_file())
                .map(|f| f.name().replace('\\', "/"))
        })
        .collect();
    let of = |exts: &[&str]| -> Vec<&str> {
        names
            .iter()
            .map(String::as_str)
            .filter(|n| exts.contains(&ext(n).as_str()))
            .collect()
    };
    let mut pick = ZipPick {
        zip: path.display().to_string(),
        ..Default::default()
    };
    let read_text = |zip: &mut zip::ZipArchive<std::fs::File>, name: &str| -> Result<String, ToolError> {
        let f = zip.by_name(name).map_err(|e| bad(format!("{name}: {e}")))?;
        if f.size() > MOST_TEXT {
            return Err(bad(format!("{name} is too large for a library file")));
        }
        let mut text = String::new();
        f.take(MOST_TEXT)
            .read_to_string(&mut text)
            .map_err(|e| bad(format!("{name} is not text: {e}")))?;
        Ok(text.replace("\r\n", "\n"))
    };
    // Symbols: the s-expression library first, else the legacy one (KiCad upgrades both).
    let mut symbols = of(&["kicad_sym"]);
    if symbols.is_empty() {
        symbols = of(&["lib"]);
    }
    if let Some(name) = choose("symbol", symbols, choice.symbol.as_deref(), &mut pick.not_taken)? {
        let text = read_text(&mut zip, name)?;
        if !(text.trim_start().starts_with("(kicad_symbol_lib") || text.starts_with("EESchema-LIBRARY")) {
            return Err(bad(format!("{name} is not a KiCad symbol library")));
        }
        pick.symbol = Some(name.to_owned());
        pick.symbol_text = Some(text);
    }
    let footprints = of(&["kicad_mod"]);
    let legacy = of(&["mod"]);
    if let Some(name) = choose(
        "footprint",
        footprints,
        choice.footprint.as_deref(),
        &mut pick.not_taken,
    )? {
        let text = read_text(&mut zip, name)?;
        let head = text.trim_start();
        if !(head.starts_with("(footprint") || head.starts_with("(module")) {
            return Err(bad(format!("{name} is not a KiCad footprint")));
        }
        pick.footprint = Some(name.to_owned());
        pick.footprint_text = Some(text);
    } else if !legacy.is_empty() {
        pick.not_taken.extend(legacy.iter().map(|n| {
            format!("{n} (a KiCad 4 footprint library; open it in KiCad's footprint editor and save the footprint as .kicad_mod)")
        }));
    }
    let mut models = of(&["step", "stp"]);
    if models.is_empty() {
        models = of(&["wrl"]);
    }
    if let Some(name) = choose("model", models, choice.model.as_deref(), &mut pick.not_taken)? {
        let mut f = zip.by_name(name).map_err(|e| bad(format!("{name}: {e}")))?;
        if f.size() > MOST_MODEL {
            return Err(bad(format!("{name} is larger than 100 MB")));
        }
        let mut bytes = Vec::new();
        (&mut f)
            .take(MOST_MODEL)
            .read_to_end(&mut bytes)
            .map_err(|e| bad(format!("{name}: {e}")))?;
        std::fs::create_dir_all(model_dir).map_err(|e| bad(format!("cannot create {}: {e}", model_dir.display())))?;
        // A name of our own: the zip's names are not trusted as paths.
        let safe: String = model_stem
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let out = model_dir.join(format!("{safe}.{}", ext(name)));
        std::fs::write(&out, bytes).map_err(|e| bad(format!("cannot write {}: {e}", out.display())))?;
        pick.model = Some(name.to_owned());
        pick.model_path = Some(out);
    }
    if pick.symbol.is_none() && pick.footprint.is_none() {
        return Err(bad(format!(
            "{} has no KiCad symbol (.kicad_sym, .lib) or footprint (.kicad_mod); download the KiCad format from the vendor",
            path.display()
        )));
    }
    Ok(pick)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_zip(dir: &Path, entries: &[(&str, &str)]) -> PathBuf {
        let p = dir.join("part.zip");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
        for (name, text) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        p
    }

    #[test]
    fn picks_the_kicad_files() {
        let dir = std::env::temp_dir().join(format!("thingsvu-zip-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let z = make_zip(
            &dir,
            &[
                ("LM1117/KiCad/LM1117.kicad_sym", "(kicad_symbol_lib (version 20211014))"),
                ("LM1117/KiCad/SOT223.kicad_mod", "(footprint \"SOT223\")"),
                ("LM1117/Altium/LM1117.SchLib", "binary"),
                ("LM1117/3D/LM1117.stp", "ISO-10303-21;"),
                ("../../evil.kicad_mod.txt", "x"),
            ],
        );
        let pick = read_vendor_zip(&z, &ZipChoice::default(), &dir.join("models"), "LM1117/../x").unwrap();
        assert_eq!(pick.symbol.as_deref(), Some("LM1117/KiCad/LM1117.kicad_sym"));
        assert_eq!(pick.footprint.as_deref(), Some("LM1117/KiCad/SOT223.kicad_mod"));
        let model = pick.model_path.unwrap();
        assert_eq!(model, dir.join("models").join("LM1117____x.stp"));
        assert!(model.is_file());
        // Two different footprints: refused unless one is named.
        let z = make_zip(
            &dir,
            &[
                ("a/SOT223.kicad_mod", "(footprint \"SOT223\")"),
                ("a/TO252.kicad_mod", "(footprint \"TO252\")"),
            ],
        );
        assert!(read_vendor_zip(&z, &ZipChoice::default(), &dir, "x").is_err());
        let pick = read_vendor_zip(
            &z,
            &ZipChoice {
                footprint: Some("to252".into()),
                ..Default::default()
            },
            &dir,
            "x",
        )
        .unwrap();
        assert_eq!(pick.footprint.as_deref(), Some("a/TO252.kicad_mod"));
        // No KiCad files at all.
        let z = make_zip(&dir, &[("a/x.SchLib", "b")]);
        assert!(read_vendor_zip(&z, &ZipChoice::default(), &dir, "x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
