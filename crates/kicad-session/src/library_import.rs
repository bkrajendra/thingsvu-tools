// SPDX-License-Identifier: GPL-3.0-or-later
//! Parts brought into a project library (Phase 18): each part's symbol and footprint text (from
//! the pcbparts MCP or anywhere else, in any KiCad format) is upgraded with `kicad-cli`, named,
//! given its fields, checked, and given a 3D model; applying writes the project library and its
//! tables, every file replaced in one step with the old one kept.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kicad_cli_runner::KicadInstall;
use kicad_domain::library_import::{check_part, library_name, FootprintFacts, ModelSource, SymbolFacts, LIBRARY};
use kicad_domain::{ErrorCode, Finding, Severity, ToolError};
use serde::Serialize;

use crate::footprints::FootprintLibraries;

/// One part to import.
#[derive(Debug, Clone, Default)]
pub struct PartRequest {
    pub mpn: String,
    pub symbol_text: Option<String>,
    pub symbol_path: Option<PathBuf>,
    /// Which symbol of the library text, when it has several.
    pub symbol_name: Option<String>,
    /// Electrical types to give pins, by pin number or name.
    pub pin_types: BTreeMap<String, String>,
    pub footprint_text: Option<String>,
    pub footprint_path: Option<PathBuf>,
    /// The footprint's name in the project library (default: its own name).
    pub footprint_name: Option<String>,
    /// A footprint already in a library (`Package_TO_SOT_SMD:SOT-23-5`) instead of an imported one.
    pub use_footprint: Option<String>,
    pub value: Option<String>,
    pub manufacturer: Option<String>,
    pub lcsc: Option<String>,
    pub datasheet: Option<String>,
    pub description: Option<String>,
    pub fields: BTreeMap<String, String>,
    /// A STEP or WRL file to copy in as the 3D model.
    pub model_path: Option<PathBuf>,
    /// Use the 3D model of this footprint from KiCad's libraries.
    pub model_from_footprint: Option<String>,
    /// The part's height, for a placeholder box (default: the symbol's `Height` field).
    pub height_mm: Option<f64>,
    /// Where the part came from (`zip:<file>`, `text`, `file:<name>`), written to the symbol's
    /// `thingsvu_source` field with its checks in `thingsvu_check` (Phase 22.5).
    pub source: Option<String>,
}

/// One part, ready to write.
#[derive(Debug, Clone, Serialize)]
pub struct PreparedPart {
    pub mpn: String,
    pub symbol_name: String,
    /// `thingsvu:NAME`, or the library footprint the part uses.
    pub footprint_id: String,
    #[serde(skip)]
    pub symbol_text: String,
    #[serde(skip)]
    pub footprint_text: Option<String>,
    pub symbol: SymbolFacts,
    pub footprint: Option<FootprintFacts>,
    pub model: ModelSource,
    /// The model file to write into `thingsvu.3dshapes`: its name and where its bytes come from.
    #[serde(skip)]
    pub model_file: Option<(String, ModelBytes)>,
    pub fields: BTreeMap<String, String>,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone)]
pub enum ModelBytes {
    Copy(PathBuf),
    Text(String),
}

/// An import, planned.
#[derive(Debug, Clone, Serialize)]
pub struct ImportPlan {
    pub project_dir: PathBuf,
    pub replace: bool,
    pub parts: Vec<PreparedPart>,
    /// The files the apply writes, relative to the project.
    pub files: Vec<String>,
    pub findings: Vec<Finding>,
    /// The format version the library files are written in (the CLI's).
    #[serde(skip)]
    pub version: String,
}

impl ImportPlan {
    pub fn has_errors(&self) -> bool {
        kicad_domain::validation::has_errors(&self.findings)
            || self
                .parts
                .iter()
                .any(|p| kicad_domain::validation::has_errors(&p.findings))
    }
}

fn err(m: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, m)
}

fn kerr(m: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::KicadError, m)
}

fn text_of(text: &Option<String>, path: &Option<PathBuf>, what: &str) -> Result<Option<String>, ToolError> {
    match (text, path) {
        (Some(t), None) => Ok(Some(t.replace("\r\n", "\n"))),
        (None, Some(p)) => std::fs::read_to_string(p)
            .map(|t| Some(t.replace("\r\n", "\n")))
            .map_err(|e| err(format!("cannot read the {what} {}: {e}", p.display()))),
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err(err(format!("give the {what} as text or as a path, not both"))),
    }
}

pub fn library_dir(project: &Path) -> PathBuf {
    project.join("libraries")
}

/// Plans importing `parts` into the project at `project_dir`.
pub async fn plan_import(
    project_dir: &Path,
    cli: &KicadInstall,
    footprints: &FootprintLibraries,
    parts: &[PartRequest],
    replace: bool,
    scratch: &Path,
) -> Result<ImportPlan, ToolError> {
    if parts.is_empty() {
        return Err(err("no parts to import"));
    }
    let timeout = Duration::from_secs(120);
    let lib_dir = library_dir(project_dir);
    let existing_symbols = std::fs::read_to_string(lib_dir.join(format!("{LIBRARY}.kicad_sym")))
        .ok()
        .and_then(|t| kicad_sexpr::library::symbol_names(&t).ok())
        .unwrap_or_default();
    let mut version = String::new();
    let mut prepared = Vec::new();
    let mut files = std::collections::BTreeSet::new();
    let mut plan_findings = Vec::new();
    let mut seen_symbols = std::collections::BTreeSet::new();
    let mut seen_footprints = std::collections::BTreeSet::new();
    for (k, req) in parts.iter().enumerate() {
        let mpn = req.mpn.trim();
        if mpn.is_empty() {
            return Err(err(format!("part {}: mpn is required", k + 1)));
        }
        let symbol_name = library_name(mpn);
        if !seen_symbols.insert(symbol_name.clone()) {
            return Err(err(format!("{mpn} is in the request twice")));
        }
        let work = scratch.join(format!("part-{k}"));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(work.join("in.pretty")).map_err(|e| kerr(e.to_string()))?;
        // The symbol, in the install's format.
        let symbol_in = text_of(&req.symbol_text, &req.symbol_path, "symbol")?
            .ok_or_else(|| err(format!("{mpn}: give symbol_text or symbol_path")))?;
        // A legacy (KiCad 5) library is read by its extension.
        let input = if symbol_in.starts_with("EESchema-LIBRARY") {
            work.join("in.lib")
        } else {
            work.join("in.kicad_sym")
        };
        std::fs::write(&input, &symbol_in).map_err(|e| kerr(e.to_string()))?;
        kicad_cli_runner::library::upgrade_symbols(cli, &input, &work.join("out.kicad_sym"), timeout)
            .await
            .map_err(|e| err(format!("{mpn}: KiCad cannot read the symbol library: {e}")))?;
        let symbol_lib = std::fs::read_to_string(work.join("out.kicad_sym")).map_err(|e| kerr(e.to_string()))?;
        if version.is_empty() {
            version = kicad_sexpr::library::version_of(&symbol_lib).unwrap_or_else(|| "20260306".into());
        }
        // The footprint: imported, or one from a library.
        let footprint_in = text_of(&req.footprint_text, &req.footprint_path, "footprint")?;
        let mut findings = Vec::new();
        let (footprint_id, footprint_text, footprint_facts, fp_name) = match (&footprint_in, &req.use_footprint) {
            (Some(_), Some(_)) => {
                return Err(err(format!(
                    "{mpn}: give a footprint to import or use_footprint, not both"
                )))
            }
            (Some(text), None) => {
                // KiCad names an upgraded footprint after its file, so the file takes the
                // footprint's own name.
                let own = kicad_sexpr::parse(text)
                    .ok()
                    .and_then(|n| n.arg_text(0).map(library_name))
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| symbol_name.clone());
                std::fs::write(work.join(format!("in.pretty/{own}.kicad_mod")), text)
                    .map_err(|e| kerr(e.to_string()))?;
                kicad_cli_runner::library::upgrade_footprints(
                    cli,
                    &work.join("in.pretty"),
                    &work.join("out.pretty"),
                    timeout,
                )
                .await
                .map_err(|e| err(format!("{mpn}: KiCad cannot read the footprint: {e}")))?;
                let upgraded = std::fs::read_dir(work.join("out.pretty"))
                    .ok()
                    .and_then(|mut d| {
                        d.find_map(|e| {
                            e.ok()
                                .filter(|e| e.path().extension().is_some_and(|x| x == "kicad_mod"))
                        })
                    })
                    .map(|e| e.path())
                    .ok_or_else(|| err(format!("{mpn}: KiCad wrote no footprint")))?;
                let text = std::fs::read_to_string(&upgraded).map_err(|e| kerr(e.to_string()))?;
                let text = kicad_sexpr::library::unwrap_footprint(&text);
                let own = kicad_sexpr::parse(&text)
                    .ok()
                    .and_then(|n| n.arg_text(0).map(str::to_owned))
                    .unwrap_or_else(|| symbol_name.clone());
                let name = library_name(req.footprint_name.as_deref().unwrap_or(&own));
                (format!("{LIBRARY}:{name}"), Some(text), None, Some(name))
            }
            (None, Some(id)) => {
                let text = footprints
                    .text(id)
                    .ok_or_else(|| err(format!("{mpn}: there is no footprint {id} in the libraries")))?;
                let facts = kicad_sexpr::library::footprint_facts(&text, id).map_err(|e| err(e.to_string()))?;
                (id.clone(), None, Some(facts), None)
            }
            (None, None) => {
                findings.push(Finding {
                    severity: Severity::Warning,
                    code: "NO_FOOTPRINT",
                    message: format!(
                        "{mpn} has no footprint; give footprint_text, or use_footprint for one in a library"
                    ),
                    objects: vec![mpn.to_owned()],
                });
                (String::new(), None, None, None)
            }
        };
        if let Some(name) = &fp_name {
            if !seen_footprints.insert(name.clone()) {
                return Err(err(format!(
                    "{mpn}: another part in this request also brings a footprint named {name}; give one of them footprint_name"
                )));
            }
        }
        // Fields.
        let mut fields: Vec<(String, String, bool)> = vec![
            (
                "Value".into(),
                req.value.clone().unwrap_or_else(|| mpn.to_owned()),
                false,
            ),
            ("Footprint".into(), footprint_id.clone(), true),
            ("MPN".into(), mpn.to_owned(), true),
        ];
        for (name, v) in [
            ("Manufacturer", &req.manufacturer),
            ("LCSC", &req.lcsc),
            ("Datasheet", &req.datasheet),
            ("Description", &req.description),
        ] {
            if let Some(v) = v {
                fields.push((name.into(), v.clone(), true));
            }
        }
        for (n, v) in &req.fields {
            fields.push((n.clone(), v.clone(), true));
        }
        let (mut symbol_text, symbol_facts) = kicad_sexpr::library::prepare_symbol(
            &symbol_lib,
            req.symbol_name.as_deref(),
            &symbol_name,
            &fields,
            &req.pin_types,
        )
        .map_err(|e| err(format!("{mpn}: {e}")))?;
        // The 3D model (X2: nothing is downloaded).
        let shapes = format!("${{KIPRJMOD}}/libraries/{LIBRARY}.3dshapes");
        let mut model_file = None;
        let height = req.height_mm.or_else(|| {
            symbol_facts
                .properties
                .get("Height")
                .and_then(|h| h.trim().parse::<f64>().ok())
        });
        let (model, model_path) = if let Some(p) = &req.model_path {
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .filter(|e| ["step", "stp", "wrl"].contains(&e.as_str()))
                .ok_or_else(|| err(format!("{mpn}: a 3D model is a .step, .stp, or .wrl file")))?;
            if !p.is_file() {
                return Err(err(format!("{mpn}: there is no model file {}", p.display())));
            }
            let name = format!("{}.{ext}", fp_name.clone().unwrap_or_else(|| symbol_name.clone()));
            model_file = Some((name.clone(), ModelBytes::Copy(p.clone())));
            (
                ModelSource::File {
                    path: p.display().to_string(),
                },
                Some(format!("{shapes}/{name}")),
            )
        } else if let Some(id) = &req.model_from_footprint {
            let text = footprints
                .text(id)
                .ok_or_else(|| err(format!("{mpn}: there is no footprint {id} to take a model from")))?;
            let path = kicad_sexpr::library::footprint_facts(&text, id)
                .ok()
                .and_then(|f| f.models.first().cloned())
                .ok_or_else(|| err(format!("{mpn}: {id} has no 3D model")))?;
            (
                ModelSource::KicadLibrary {
                    footprint: id.clone(),
                    path: path.clone(),
                },
                Some(path),
            )
        } else {
            (ModelSource::None, None)
        };
        let (footprint_text, footprint_facts) = match footprint_text {
            Some(t) => {
                let name = fp_name.clone().expect("named above");
                let (mut text, mut facts) = kicad_sexpr::library::prepare_footprint(&t, &name, model_path.as_deref())
                    .map_err(|e| err(format!("{mpn}: {e}")))?;
                let mut model = model;
                if matches!(model, ModelSource::None) {
                    match (height, facts.courtyard) {
                        (Some(h), Some(c)) if h > 0.0 => {
                            let file = format!("{name}-placeholder.wrl");
                            let (w, l) = ((c.max.x.0 - c.min.x.0) as f64 / 1e6, (c.max.y.0 - c.min.y.0) as f64 / 1e6);
                            let (cx, cy) = ((c.max.x.0 + c.min.x.0) as f64 / 2e6, (c.max.y.0 + c.min.y.0) as f64 / 2e6);
                            let vrml = kicad_domain::library_import::placeholder_vrml(w, l, h, cx, cy);
                            let (t2, f2) = kicad_sexpr::library::prepare_footprint(&t, &name, Some(&format!("{shapes}/{file}")))
                                .map_err(|e| err(format!("{mpn}: {e}")))?;
                            text = t2;
                            facts = f2;
                            model_file = Some((file, ModelBytes::Text(vrml)));
                            model = ModelSource::Placeholder { height_mm: h };
                            findings.push(Finding {
                                severity: Severity::Warning,
                                code: "PLACEHOLDER_3D_MODEL",
                                message: format!(
                                    "{mpn} gets a placeholder 3D box ({w:.2} x {l:.2} x {h:.2} mm, from its courtyard and height), not the real part"
                                ),
                                objects: vec![mpn.to_owned()],
                            });
                        }
                        _ => findings.push(Finding {
                            severity: Severity::Warning,
                            code: "NO_3D_MODEL",
                            message: format!(
                                "{mpn} has no 3D model: give model_path (a saved STEP or WRL), model_from_footprint, or height_mm for a placeholder"
                            ),
                            objects: vec![mpn.to_owned()],
                        }),
                    }
                }
                files.insert(format!("libraries/{LIBRARY}.pretty/{name}.kicad_mod"));
                (Some(text), Some((facts, model)))
            }
            None => (None, footprint_facts.map(|f| (f, model))),
        };
        let (footprint, model) = match footprint_facts {
            Some((f, m)) => (Some(f), m),
            None => (None, ModelSource::None),
        };
        findings.extend(check_part(Some(&symbol_facts), footprint.as_ref()));
        // Where the part came from and what was checked (Phase 22.5): hidden fields on the
        // library symbol, which every placed copy inherits.
        if let Some(source) = &req.source {
            let pins: Vec<String> = symbol_facts.pins.iter().map(|p| p.0.clone()).collect();
            let pads: Vec<String> = footprint
                .as_ref()
                .map(|f| f.pads.iter().map(|p| p.number.clone()).collect())
                .unwrap_or_default();
            let identity = kicad_domain::identity::fields(
                source,
                kicad_domain::identity::result_of(&findings),
                &kicad_domain::stamp::today(),
                &symbol_name,
                &footprint_id,
                footprint.as_ref().map(|_| (pins.as_slice(), pads.as_slice())),
            );
            fields.retain(|(n, _, _)| !identity.contains_key(n));
            fields.extend(identity.into_iter().map(|(n, v)| (n, v, true)));
            symbol_text = kicad_sexpr::library::prepare_symbol(
                &symbol_lib,
                req.symbol_name.as_deref(),
                &symbol_name,
                &fields,
                &req.pin_types,
            )
            .map_err(|e| err(format!("{mpn}: {e}")))?
            .0;
        }
        if existing_symbols.contains(&symbol_name) && !replace {
            findings.push(Finding {
                severity: Severity::Error,
                code: "PART_EXISTS",
                message: format!("{symbol_name} is already in the project library; pass replace to change it"),
                objects: vec![symbol_name.clone()],
            });
        }
        if let Some((name, _)) = &model_file {
            files.insert(format!("libraries/{LIBRARY}.3dshapes/{name}"));
        }
        prepared.push(PreparedPart {
            mpn: mpn.to_owned(),
            symbol_name,
            footprint_id,
            symbol_text,
            footprint_text,
            symbol: symbol_facts.clone(),
            footprint,
            model,
            model_file,
            fields: fields.into_iter().map(|(n, v, _)| (n, v)).collect(),
            findings,
        });
    }
    files.insert(format!("libraries/{LIBRARY}.kicad_sym"));
    files.insert("sym-lib-table".into());
    if prepared.iter().any(|p| p.footprint_text.is_some()) {
        files.insert("fp-lib-table".into());
    }
    if replace {
        plan_findings.push(Finding {
            severity: Severity::Warning,
            code: "REPLACING",
            message:
                "parts of the same name in the project library are replaced; placed parts keep their copy until updated"
                    .into(),
            objects: vec![],
        });
    }
    Ok(ImportPlan {
        project_dir: project_dir.to_owned(),
        replace,
        parts: prepared,
        files: files.into_iter().collect(),
        findings: plan_findings,
        version,
    })
}

/// What an apply wrote.
#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    pub written: Vec<String>,
    /// Where the files it changed were kept.
    pub backup_dir: Option<String>,
    /// The parts as the project library now has them: `thingsvu:NAME` → its footprint.
    pub symbols: BTreeMap<String, String>,
}

/// Writes the plan's parts into the project library. Every file is written beside its target
/// and moved into place once all are ready; files it replaces are kept in
/// `.thingsvu/library-backups/`.
pub fn apply_import(plan: &ImportPlan) -> Result<ImportResult, ToolError> {
    let dir = &plan.project_dir;
    let lib_dir = library_dir(dir);
    let mut out: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
    // The symbol library.
    let sym_path = lib_dir.join(format!("{LIBRARY}.kicad_sym"));
    let mut lib = std::fs::read_to_string(&sym_path).ok();
    for p in &plan.parts {
        let text = kicad_sexpr::library::upsert_symbol(
            lib.as_deref(),
            &p.symbol_text,
            &p.symbol_name,
            plan.replace,
            &plan.version,
        )
        .map_err(|e| err(e.to_string()))?;
        lib = Some(text);
    }
    out.insert(sym_path, lib.unwrap_or_default().into_bytes());
    // Footprints and models.
    for p in &plan.parts {
        if let Some(text) = &p.footprint_text {
            let name = p.footprint_id.trim_start_matches(&format!("{LIBRARY}:")).to_owned();
            let path = lib_dir
                .join(format!("{LIBRARY}.pretty"))
                .join(format!("{name}.kicad_mod"));
            if path.exists() && !plan.replace {
                return Err(err(format!(
                    "the footprint {name} is already in the project library; pass replace"
                )));
            }
            out.insert(path, text.clone().into_bytes());
        }
        if let Some((name, bytes)) = &p.model_file {
            let path = lib_dir.join(format!("{LIBRARY}.3dshapes")).join(name);
            let bytes = match bytes {
                ModelBytes::Copy(src) => {
                    std::fs::read(src).map_err(|e| err(format!("cannot read {}: {e}", src.display())))?
                }
                ModelBytes::Text(t) => t.clone().into_bytes(),
            };
            out.insert(path, bytes);
        }
    }
    // Tables.
    let tables = [
        (
            "sym-lib-table",
            "sym_lib_table",
            format!("${{KIPRJMOD}}/libraries/{LIBRARY}.kicad_sym"),
            true,
        ),
        (
            "fp-lib-table",
            "fp_lib_table",
            format!("${{KIPRJMOD}}/libraries/{LIBRARY}.pretty"),
            plan.parts.iter().any(|p| p.footprint_text.is_some()),
        ),
    ];
    for (file, head, uri, wanted) in tables {
        if !wanted {
            continue;
        }
        let path = dir.join(file);
        let existing = std::fs::read_to_string(&path).ok();
        if let Some(t) = &existing {
            if let Some(u) = kicad_sexpr::library::table_uri(t, LIBRARY) {
                if u != uri {
                    return Err(err(format!(
                        "the project's {file} already has a library called {LIBRARY} at {u}; rename it first"
                    )));
                }
            }
        }
        let text = kicad_sexpr::library::upsert_lib_table(existing.as_deref(), head, LIBRARY, &uri)
            .map_err(|e| err(e.to_string()))?;
        if existing.as_deref() != Some(text.as_str()) {
            out.insert(path, text.into_bytes());
        }
    }
    // Backups, temporary files, then every file moved into place.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let backup_dir = dir.join(".thingsvu").join("library-backups").join(stamp.to_string());
    let mut backed_up = false;
    let mut temps = Vec::new();
    for (path, bytes) in &out {
        std::fs::create_dir_all(path.parent().unwrap_or(dir)).map_err(|e| kerr(format!("{}: {e}", path.display())))?;
        if path.exists() {
            let rel = path.strip_prefix(dir).unwrap_or(path);
            let to = backup_dir.join(rel);
            std::fs::create_dir_all(to.parent().unwrap_or(&backup_dir)).map_err(|e| kerr(e.to_string()))?;
            std::fs::copy(path, &to).map_err(|e| kerr(format!("cannot keep {}: {e}", path.display())))?;
            backed_up = true;
        }
        let tmp = path.with_file_name(format!(
            ".{}.thingsvu-new",
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
        if let Err(e) = std::fs::write(&tmp, bytes) {
            for t in &temps {
                let _ = std::fs::remove_file(t);
            }
            return Err(kerr(format!("cannot write {}: {e}", tmp.display())));
        }
        temps.push(tmp);
    }
    let mut written = Vec::new();
    for ((path, _), tmp) in out.iter().zip(&temps) {
        std::fs::rename(tmp, path).map_err(|e| kerr(format!("cannot replace {}: {e}", path.display())))?;
        written.push(
            path.strip_prefix(dir)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/"),
        );
    }
    Ok(ImportResult {
        written,
        backup_dir: backed_up.then(|| backup_dir.display().to_string()),
        symbols: plan
            .parts
            .iter()
            .map(|p| (format!("{LIBRARY}:{}", p.symbol_name), p.footprint_id.clone()))
            .collect(),
    })
}
