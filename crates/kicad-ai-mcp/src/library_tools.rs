// SPDX-License-Identifier: GPL-3.0-or-later
//! The project library tools (Phase 18): `lib_import_plan` and `lib_apply_plan` bring a part's
//! symbol, footprint, and 3D model into the project's own library, checked; `lib_check` runs the
//! same checks on any part in any library. The server makes no network call (W1): the texts come
//! from the pcbparts MCP through the assistant, or from files.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use kicad_domain::library_import::{check_part, LIBRARY};
use kicad_domain::{ErrorCode, ToolError};
use kicad_session::library_import::{apply_import, plan_import, ImportPlan, PartRequest};
use kicad_session::{AnySession, Provider};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{envelope, KicadAiServer};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibPartArgs {
    /// The manufacturer part number; the symbol is named by it.
    pub mpn: String,
    /// A part's zip as the user downloaded it from a vendor site (SnapMagic/SnapEDA, Ultra
    /// Librarian, Component Search Engine, a manufacturer), absolute path. Its KiCad symbol
    /// (.kicad_sym, or a legacy .lib), footprint (.kicad_mod), and 3D model (.step/.stp, else .wrl)
    /// are taken, unless given otherwise here. The zip is read, not unpacked.
    #[serde(default)]
    pub zip_path: Option<String>,
    /// When the zip has several symbols, footprints, or models: part of the name of the one to take.
    #[serde(default)]
    pub zip_symbol: Option<String>,
    #[serde(default)]
    pub zip_footprint: Option<String>,
    #[serde(default)]
    pub zip_model: Option<String>,
    /// A symbol library's text (any KiCad format: `cse_get_kicad`'s `kicad_symbol`), or
    /// symbol_path to a .kicad_sym file.
    #[serde(default)]
    pub symbol_text: Option<String>,
    #[serde(default)]
    pub symbol_path: Option<String>,
    /// The symbol to take when the library has several.
    #[serde(default)]
    pub symbol_name: Option<String>,
    /// The electrical type to give pins, by pin number or name: `{"1": "power_in", "GND":
    /// "power_in", "5": "power_out"}`. Vendor symbols often have every pin passive, which leaves
    /// ERC nothing to check. A name sets every pin of that name; a number wins over a name. Types:
    /// input, output, bidirectional, tri_state, passive, free, unspecified, power_in, power_out,
    /// open_collector, open_emitter, no_connect.
    #[serde(default)]
    pub pin_types: BTreeMap<String, String>,
    /// A footprint's text (any KiCad format, `(module …)` too: `cse_get_kicad`'s
    /// `kicad_footprint`), or footprint_path to a .kicad_mod file.
    #[serde(default)]
    pub footprint_text: Option<String>,
    #[serde(default)]
    pub footprint_path: Option<String>,
    /// The footprint's name in the project library (default: its own name).
    #[serde(default)]
    pub footprint_name: Option<String>,
    /// Use a footprint from a library instead (e.g. `Package_TO_SOT_SMD:SOT-23-5`), checked
    /// against the symbol.
    #[serde(default)]
    pub use_footprint: Option<String>,
    /// The Value field (default: the MPN).
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub manufacturer: Option<String>,
    #[serde(default)]
    pub lcsc: Option<String>,
    #[serde(default)]
    pub datasheet: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// More fields to set (hidden).
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    /// A STEP or WRL file saved on this machine, copied into the project as the 3D model.
    #[serde(default)]
    pub model_path: Option<String>,
    /// Use the 3D model of a footprint in KiCad's libraries (e.g. `Package_TO_SOT_SMD:SOT-23-5`).
    #[serde(default)]
    pub model_from_footprint: Option<String>,
    /// The part's height in mm, for a placeholder box (default: the symbol's Height field). A
    /// placeholder is made only when no model is given.
    #[serde(default)]
    pub height_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibImportArgs {
    /// A schematic or board session of the project. Or give project_path.
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
    /// The project's .kicad_pro, .kicad_sch, or .kicad_pcb (or its folder).
    #[serde(default)]
    pub project_path: Option<String>,
    pub parts: Vec<LibPartArgs>,
    /// Replace parts of the same names already in the project library.
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibApplyArgs {
    pub plan_id: String,
    pub confirm: bool,
    pub idempotency_key: String,
    /// Import even though the checks found errors (they are reported again).
    #[serde(default)]
    pub accept_findings: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibCheckArgs {
    /// A symbol, `Library:Name`.
    #[serde(default)]
    pub symbol: Option<String>,
    /// A footprint, `Library:Name`; default the symbol's own Footprint field.
    #[serde(default)]
    pub footprint: Option<String>,
    /// A session, so the project's own libraries are searched too.
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
}

/// An import plan waiting to be applied, and what each idempotency key did.
#[derive(Default)]
pub struct LibPlans {
    pub(super) plans: BTreeMap<String, ImportPlan>,
    applied: BTreeMap<String, (String, serde_json::Value)>,
}

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, m)
}

impl KicadAiServer {
    /// The project folder a library tool works on.
    async fn library_project(&self, session_id: Option<&str>, path: Option<&str>) -> Result<PathBuf, ToolError> {
        match (session_id, path) {
            (Some(id), None) => {
                let doc = match self.session(id).await {
                    Ok(s) => s.document_path().to_owned(),
                    Err(_) => self.board(id).await?.document_path().to_owned(),
                };
                Ok(doc.parent().map(PathBuf::from).unwrap_or_default())
            }
            (None, Some(p)) => {
                let p = PathBuf::from(p);
                if !p.is_absolute() {
                    return Err(bad("project_path must be absolute"));
                }
                Ok(if p.is_dir() {
                    p
                } else {
                    p.parent().map(PathBuf::from).unwrap_or_default()
                })
            }
            _ => Err(bad("give session_id or project_path")),
        }
    }

    /// The newest kicad-cli, which reads every older library format.
    async fn newest_cli(&self) -> Result<kicad_cli_runner::KicadInstall, ToolError> {
        self.installs()
            .await
            .iter()
            .max_by_key(|i| (i.version.major, i.version.minor, i.version.patch))
            .cloned()
            .ok_or_else(|| ToolError::new(ErrorCode::KicadNotFound, "no kicad-cli was found"))
    }

    /// Tells every schematic session of the project that its library changed: a headless one
    /// restarts its KiCad (a running one does not see new libraries, 18.0), a file one forgets
    /// what it read, an editor is left to the user.
    async fn libraries_changed(&self, project: &std::path::Path) -> Vec<String> {
        let sessions: Vec<Arc<AnySession>> = self.state.sessions.lock().await.values().cloned().collect();
        let mut notes = Vec::new();
        for s in sessions {
            if s.document_path().parent() != Some(project) {
                continue;
            }
            match &*s {
                AnySession::Ipc(live) if live.provider() == Provider::Headless => {
                    match live.restart(&self.state.options.session).await {
                        Ok(()) => notes.push(format!("session {} restarted its KiCad to load the library", s.id())),
                        Err(e) => notes.push(format!(
                            "session {} could not restart to load the library ({}); save it and call session_reload, or reopen it",
                            s.id(),
                            e.message
                        )),
                    }
                }
                AnySession::Ipc(_) => notes.push(format!(
                    "session {} is the KiCad editor: reload the libraries there (Preferences > Manage Symbol Libraries, then OK) before placing the parts",
                    s.id()
                )),
                AnySession::File(f) => {
                    f.forget_libraries();
                }
            }
        }
        notes
    }
}

#[tool_router(router = library_router, vis = "pub(crate)")]
impl KicadAiServer {
    #[tool(
        name = "lib_import_plan",
        description = "Plan bringing parts into the project's own library (libraries/thingsvu.kicad_sym, \
thingsvu.pretty, thingsvu.3dshapes, registered in the project's library tables) so that circuit plans can \
place them as thingsvu:MPN. Per part: the symbol and footprint as text or files in any KiCad format (what \
the pcbparts MCP's cse_get_kicad returns: kicad_symbol and kicad_footprint), or use_footprint for a \
library footprint; the fields to set (Value, MPN, Manufacturer, LCSC, Datasheet, Description); pin_types, the electrical type of \
pins by number or name (vendor symbols are often all passive, which leaves ERC nothing to check); and a 3D \
model: a saved STEP/WRL file, a KiCad library footprint's model, or a placeholder box from the courtyard \
and the height. Or zip_path: the part's zip as the user downloaded it from a vendor site (SnapMagic/SnapEDA, \
Ultra Librarian, Component Search Engine), whose KiCad symbol, footprint, and 3D model are taken (the server \
downloads nothing; ask the user to download the KiCad format and give the zip's path); and the height (the symbol's Height field, or height_mm), marked as a placeholder. Everything is upgraded \
with kicad-cli and checked: symbol pins against footprint pads, courtyard, fab and silkscreen layers, pad \
sizes and drills, pin 1. Nothing is written; returns a plan_id for lib_apply_plan."
    )]
    pub async fn lib_import_plan(&self, Parameters(args): Parameters<LibImportArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let result = async {
            let project = self
                .library_project(args.session_id.as_deref(), args.project_path.as_deref())
                .await?;
            let cli = self.newest_cli().await?;
            let footprints = self.footprint_libraries_in(Some(&project)).await;
            // Models taken from zips live here until the plan is applied (or the server ends).
            let model_dir =
                std::env::temp_dir()
                    .join("thingsvu")
                    .join(format!("zip-models-{}-{}", std::process::id(), cid));
            let mut picks = Vec::new();
            let mut parts: Vec<PartRequest> = Vec::new();
            for p in &args.parts {
                let mut req = PartRequest {
                    mpn: p.mpn.clone(),
                    symbol_text: p.symbol_text.clone(),
                    symbol_path: p.symbol_path.as_ref().map(PathBuf::from),
                    symbol_name: p.symbol_name.clone(),
                    pin_types: p.pin_types.clone(),
                    footprint_text: p.footprint_text.clone(),
                    footprint_path: p.footprint_path.as_ref().map(PathBuf::from),
                    footprint_name: p.footprint_name.clone(),
                    use_footprint: p.use_footprint.clone(),
                    value: p.value.clone(),
                    manufacturer: p.manufacturer.clone(),
                    lcsc: p.lcsc.clone(),
                    datasheet: p.datasheet.clone(),
                    description: p.description.clone(),
                    fields: p.fields.clone(),
                    model_path: p.model_path.as_ref().map(PathBuf::from),
                    model_from_footprint: p.model_from_footprint.clone(),
                    height_mm: p.height_mm,
                    source: match (&p.zip_path, &p.symbol_path) {
                        (Some(z), _) => Some(format!(
                            "zip:{}",
                            std::path::Path::new(z)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        )),
                        (None, Some(s)) => Some(format!(
                            "file:{}",
                            std::path::Path::new(s)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        )),
                        (None, None) => Some("text".to_owned()),
                    },
                };
                if let Some(z) = &p.zip_path {
                    let z = PathBuf::from(z);
                    if !z.is_absolute() {
                        return Err(bad("zip_path must be absolute"));
                    }
                    let choice = super::vendor_zip::ZipChoice {
                        symbol: p.zip_symbol.clone(),
                        footprint: p.zip_footprint.clone(),
                        model: p.zip_model.clone(),
                    };
                    let mut pick = super::vendor_zip::read_vendor_zip(&z, &choice, &model_dir, &p.mpn)?;
                    // What is given explicitly wins over the zip.
                    if req.symbol_text.is_none() && req.symbol_path.is_none() {
                        req.symbol_text = pick.symbol_text.take();
                    } else {
                        pick.symbol = None;
                    }
                    if req.footprint_text.is_none() && req.footprint_path.is_none() && req.use_footprint.is_none() {
                        req.footprint_text = pick.footprint_text.take();
                    } else {
                        pick.footprint = None;
                    }
                    if req.model_path.is_none() && req.model_from_footprint.is_none() {
                        req.model_path = pick.model_path.take();
                    } else {
                        pick.model = None;
                    }
                    picks.push(serde_json::json!({ "mpn": p.mpn, "from_zip": pick }));
                }
                parts.push(req);
            }
            let scratch =
                std::env::temp_dir()
                    .join("thingsvu")
                    .join(format!("lib-import-{}-{}", std::process::id(), cid));
            let plan = plan_import(&project, &cli, &footprints, &parts, args.replace, &scratch).await;
            let _ = std::fs::remove_dir_all(&scratch);
            plan.map(|p| (p, picks))
        }
        .await;
        match result {
            Ok((plan, picks)) => {
                let plan_id = self.next_pcb_plan_id().replace("pcbplan", "libplan");
                let body = serde_json::json!({
                    "plan_id": plan_id,
                    "library": LIBRARY,
                    "can_apply": !plan.has_errors(),
                    "zips": picks,
                    "plan": plan,
                    "note": "Show the plan to the user; then lib_apply_plan with confirm: true. Errors stop the apply unless accept_findings.",
                });
                self.state.lib_plans.lock().await.plans.insert(plan_id, plan);
                envelope::ok(&cid, body, vec![], vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "lib_apply_plan",
        description = "Write a planned import into the project library (confirm: true, a fresh idempotency_key). \
Every file is written beside its target and moved into place together, the files it changes are kept in \
.thingsvu/library-backups/, and the parts are read back from the library. A headless schematic session \
on the project restarts its KiCad to load the library (it must have no unsaved changes); in the KiCad \
editor, reload the libraries."
    )]
    pub async fn lib_apply_plan(&self, Parameters(args): Parameters<LibApplyArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        if !args.confirm {
            return envelope::error(&cid, &bad("confirm must be true: show the plan to the user first"));
        }
        if !(8..=128).contains(&args.idempotency_key.len()) {
            return envelope::error(&cid, &bad("idempotency_key must be 8–128 characters"));
        }
        let plan = {
            let store = self.state.lib_plans.lock().await;
            if let Some((plan_id, result)) = store.applied.get(&args.idempotency_key) {
                if *plan_id == args.plan_id {
                    let mut r = result.clone();
                    r["replayed"] = true.into();
                    return envelope::ok(&cid, r, vec![], vec![]);
                }
                return envelope::error(&cid, &bad(format!("idempotency_key was already used for {plan_id}")));
            }
            match store.plans.get(&args.plan_id) {
                Some(p) => p.clone(),
                None => return envelope::error(&cid, &bad(format!("no library plan {}", args.plan_id))),
            }
        };
        if plan.has_errors() && !args.accept_findings {
            return envelope::error(
                &cid,
                &bad("the plan's checks found errors; fix the inputs, or pass accept_findings to import anyway"),
            );
        }
        let applied = apply_import(&plan);
        let result = match applied {
            Ok(r) => r,
            Err(e) => return envelope::error(&cid, &e),
        };
        // Read back from the library, as the tools that place parts read it.
        let symbols = kicad_session::symbols::SymbolLibraries::discover(self.installs().await, Some(&plan.project_dir));
        let footprints = self.footprint_libraries_in(Some(&plan.project_dir)).await;
        let mut problems = Vec::new();
        for p in &plan.parts {
            let id = format!("{LIBRARY}:{}", p.symbol_name);
            match symbols.get(&id) {
                Ok(d) if d.pins.len() == p.symbol.pins.len() => {}
                Ok(d) => problems.push(format!(
                    "{id} reads back with {} pins, not {}",
                    d.pins.len(),
                    p.symbol.pins.len()
                )),
                Err(e) => problems.push(format!("{id} does not read back: {}", e.message)),
            }
            if p.footprint_text.is_some() && footprints.get(&p.footprint_id).is_none() {
                problems.push(format!("{} does not read back", p.footprint_id));
            }
        }
        let notes = self.libraries_changed(&plan.project_dir).await;
        let body = serde_json::json!({
            "written": result.written,
            "backup_dir": result.backup_dir,
            "parts": result.symbols,
            "verified": problems.is_empty(),
            "problems": problems,
            "sessions": notes,
        });
        self.state
            .lib_plans
            .lock()
            .await
            .applied
            .insert(args.idempotency_key.clone(), (args.plan_id.clone(), body.clone()));
        envelope::ok(&cid, body, vec![], vec![])
    }

    #[tool(
        name = "lib_check",
        description = "Check a part already in a library (the install's or the project's) the way an import is \
checked: the symbol's pins against its footprint's pads (the footprint named, or the symbol's own Footprint \
field), the footprint's courtyard, fab and silkscreen, pad sizes and drills, pin 1. Read-only."
    )]
    pub async fn lib_check(&self, Parameters(args): Parameters<LibCheckArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let result = async {
            let project = match &args.session_id {
                Some(id) => Some(self.library_project(Some(id), None).await?),
                None => None,
            };
            let symbols = kicad_session::symbols::SymbolLibraries::discover(self.installs().await, project.as_deref());
            let footprints = self.footprint_libraries_in(project.as_deref()).await;
            let symbol = match &args.symbol {
                Some(id) => {
                    let d = symbols.get(id)?;
                    Some(kicad_domain::library_import::SymbolFacts {
                        name: id.clone(),
                        pins: d
                            .pins
                            .iter()
                            .map(|p| (p.number.clone(), p.name.clone(), p.electrical_type.clone()))
                            .collect(),
                        properties: BTreeMap::from([("Footprint".to_owned(), d.entry.footprint.clone())]),
                        units: d.entry.units,
                    })
                }
                None => None,
            };
            let fp_id = args
                .footprint
                .clone()
                .or_else(|| symbol.as_ref().and_then(|s| s.properties.get("Footprint").cloned()))
                .filter(|f| !f.is_empty());
            let footprint = match &fp_id {
                Some(id) => {
                    let text = footprints
                        .text(id)
                        .ok_or_else(|| bad(format!("there is no footprint {id}")))?;
                    Some(kicad_sexpr::library::footprint_facts(&text, id).map_err(|e| bad(e.to_string()))?)
                }
                None => None,
            };
            if symbol.is_none() && footprint.is_none() {
                return Err(bad("give symbol, footprint, or both"));
            }
            let findings = check_part(symbol.as_ref(), footprint.as_ref());
            Ok::<_, ToolError>(serde_json::json!({
                "symbol": args.symbol,
                "footprint": fp_id,
                "pins": symbol.as_ref().map(|s| s.pins.len()),
                "pads": footprint.as_ref().map(|f| f.pads.len()),
                "models": footprint.as_ref().map(|f| f.models.clone()),
                "findings": findings,
                "ok": !kicad_domain::validation::has_errors(&findings),
            }))
        }
        .await;
        match result {
            Ok(v) => envelope::ok(&cid, v, vec![], vec![]),
            Err(e) => envelope::error(&cid, &e),
        }
    }
}
