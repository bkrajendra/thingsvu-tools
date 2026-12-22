// SPDX-License-Identifier: GPL-3.0-or-later
//! Applying sheet edits over the API (Phase 17.4). KiCad loads no sheet for a sheet symbol made
//! over the API and then fails to save (17.0), so a plan that adds sheets writes any new file
//! first, creates the symbols, saves (the parent file is written in spite of the error, which is
//! checked on disk), and reloads the document; then the sheets are loaded and the rest of the plan
//! (labels that connect pins) is applied as usual.

use kicad_domain::schematic::{LabelShape, SheetSide};
use kicad_domain::sheet_edit::{NewSheetPin, SheetEdit};
use kicad_domain::{ErrorCode, MutationState, OperationPlan, ToolError};
use kicad_ipc::proto::kiapi::common::commands::{
    CreateItems, CreateItemsResponse, DeleteItems, GetItems, GetItemsResponse, SaveDocument, UpdateItems,
    UpdateItemsResponse,
};
use kicad_ipc::proto::kiapi::common::types::{ItemHeader, KiCadObjectType, Kiid as ProtoKiid, Text, Vector2};
use kicad_ipc::proto::kiapi::schematic::types::{SchematicField, SheetPin, SheetSymbol};
use prost::Name;
use prost_types::Any;

use super::*;
use crate::session::Provider;

fn v(p: kicad_domain::Point) -> Option<Vector2> {
    Some(Vector2 {
        x_nm: p.x.0,
        y_nm: p.y.0,
    })
}

fn side(s: SheetSide) -> i32 {
    use kicad_ipc::proto::kiapi::schematic::types::SheetSide as S;
    (match s {
        SheetSide::Left => S::ShsLeft,
        SheetSide::Right => S::ShsRight,
        SheetSide::Top => S::ShsTop,
        SheetSide::Bottom => S::ShsBottom,
    }) as i32
}

fn shape(s: LabelShape) -> i32 {
    use kicad_ipc::proto::kiapi::schematic::types::SchematicLabelShape as S;
    (match s {
        LabelShape::Input => S::SlshInput,
        LabelShape::Output => S::SlshOutput,
        LabelShape::Bidirectional => S::SlshBidi,
        LabelShape::TriState => S::SlshTristate,
        LabelShape::Passive => S::SlshPassive,
    }) as i32
}

fn proto_pin(p: &NewSheetPin) -> SheetPin {
    SheetPin {
        position: v(p.position),
        text: Some(Text {
            position: v(p.position),
            text: p.name.clone(),
            ..Default::default()
        }),
        side: side(p.side),
        shape: shape(p.shape),
        ..Default::default()
    }
}

fn field(name: &str, value: &str, at: kicad_domain::Point) -> Option<SchematicField> {
    Some(SchematicField {
        name: name.into(),
        text: Some(Text {
            position: v(at),
            text: value.into(),
            ..Default::default()
        }),
        visible: true,
        ..Default::default()
    })
}

fn encode<T: prost::Message + Name>(m: &T) -> Result<Any, ToolError> {
    Any::from_msg(m).map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))
}

impl Session {
    /// Applies a plan with sheet edits; see the module comment.
    pub(super) async fn apply_sheet_edits(&self, plan: &OperationPlan) -> Result<ApplyReport, ToolError> {
        let adds = plan.sheet_edits.iter().any(|e| matches!(e, SheetEdit::Add { .. }));
        if adds && self.provider() != Provider::Headless {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "adding a sheet needs a save and a reload of the document, which is only done in a headless session; \
                 in the editor, add it with Place > Sheet, or close the editor and use the headless or file provider",
            ));
        }
        let document = self.doc_for(plan.target_sheet.as_ref()).await?;
        let header = || {
            Some(ItemHeader {
                document: Some(document.clone()),
                ..Default::default()
            })
        };
        let parent_file = match &plan.target_sheet {
            Some(t) => self
                .document_path()
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .join(&t.file),
            None => self.document_path().to_owned(),
        };
        let root_dir = self
            .document_path()
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_owned();
        // New files first: KiCad does not make them.
        let mut written = Vec::new();
        for e in &plan.sheet_edits {
            if let SheetEdit::Add {
                file, new_file: true, ..
            } = e
            {
                let path = root_dir.join(file);
                if !path.exists() {
                    std::fs::write(
                        &path,
                        kicad_sexpr::empty_schematic(kicad_sexpr::NEW_FILE_VERSION, "10.99"),
                    )
                    .map_err(|err| {
                        ToolError::new(ErrorCode::KicadError, format!("cannot write {}: {err}", path.display()))
                    })?;
                    written.push(path);
                }
            }
        }
        let use_commit = self.capabilities().is_available(Capability::Commits);
        let mut inner = self.inner.lock().await;
        let client = &mut inner.client;
        let current: GetItemsResponse = client
            .call(&GetItems {
                header: header(),
                types: vec![KiCadObjectType::KotSchSheet as i32],
            })
            .await
            .map_err(|e| from_ipc_error(&e, false))?;
        let mut sheets: Vec<SheetSymbol> = current
            .items
            .iter()
            .filter(|a| a.type_url == SheetSymbol::type_url())
            .filter_map(|a| a.to_msg::<SheetSymbol>().ok())
            .collect();
        let by_id = |sheets: &mut Vec<SheetSymbol>, id: &str| -> Result<usize, ToolError> {
            sheets
                .iter()
                .position(|s| s.id.as_ref().is_some_and(|k| k.value.eq_ignore_ascii_case(id)))
                .ok_or_else(|| {
                    ToolError::new(
                        ErrorCode::StalePlan,
                        format!("sheet {id} is no longer there; make a new plan"),
                    )
                })
        };
        let mut create = Vec::new();
        let mut changed = std::collections::BTreeSet::new();
        let mut delete = Vec::new();
        for e in &plan.sheet_edits {
            match e {
                SheetEdit::Add {
                    name,
                    file,
                    position,
                    size,
                    pins,
                    ..
                } => create.push(encode(&SheetSymbol {
                    position: v(*position),
                    size: v(*size),
                    name_field: field(
                        "Sheetname",
                        name,
                        kicad_domain::Point::new(position.x, kicad_domain::Nm(position.y.0 - 700_000)),
                    ),
                    filename_field: field(
                        "Sheetfile",
                        file,
                        kicad_domain::Point::new(position.x, kicad_domain::Nm(position.y.0 + size.y.0 + 600_000)),
                    ),
                    pins: pins.iter().map(proto_pin).collect(),
                    ..Default::default()
                })?),
                SheetEdit::AddPin { sheet_id, pin, .. } => {
                    let i = by_id(&mut sheets, sheet_id)?;
                    sheets[i].pins.push(proto_pin(pin));
                    changed.insert(i);
                }
                SheetEdit::RemovePin {
                    sheet_id, pin_id, name, ..
                } => {
                    let i = by_id(&mut sheets, sheet_id)?;
                    sheets[i].pins.retain(|p| {
                        !(p.id.as_ref().is_some_and(|k| k.value.eq_ignore_ascii_case(pin_id))
                            || p.text.as_ref().is_some_and(|t| t.text == *name))
                    });
                    changed.insert(i);
                }
                SheetEdit::Move { sheet_id, to, size, .. } => {
                    let i = by_id(&mut sheets, sheet_id)?;
                    let s = &mut sheets[i];
                    let from = s.position.unwrap_or_default();
                    let old = s.size.unwrap_or_default();
                    let new = size
                        .map(|z| Vector2 {
                            x_nm: z.x.0,
                            y_nm: z.y.0,
                        })
                        .unwrap_or(old);
                    let (dx, dy) = (to.x.0 - from.x_nm, to.y.0 - from.y_nm);
                    let (gx, gy) = (new.x_nm - old.x_nm, new.y_nm - old.y_nm);
                    let shift = |p: &mut Option<Vector2>, ex: i64, ey: i64| {
                        if let Some(p) = p {
                            p.x_nm += dx + ex;
                            p.y_nm += dy + ey;
                        }
                    };
                    s.position = v(*to);
                    s.size = Some(new);
                    for pin in &mut s.pins {
                        let (ex, ey) = match crate::design::sheet_side(pin.side) {
                            SheetSide::Right => (gx, 0),
                            SheetSide::Bottom => (0, gy),
                            _ => (0, 0),
                        };
                        shift(&mut pin.position, ex, ey);
                        if let Some(t) = &mut pin.text {
                            shift(&mut t.position, ex, ey);
                        }
                    }
                    if let Some(t) = s.name_field.as_mut().and_then(|f| f.text.as_mut()) {
                        shift(&mut t.position, 0, 0);
                    }
                    if let Some(t) = s.filename_field.as_mut().and_then(|f| f.text.as_mut()) {
                        shift(&mut t.position, 0, gy);
                    }
                    changed.insert(i);
                }
                SheetEdit::Rename { sheet_id, to, .. } => {
                    let i = by_id(&mut sheets, sheet_id)?;
                    if let Some(t) = sheets[i].name_field.as_mut().and_then(|f| f.text.as_mut()) {
                        t.text = to.clone();
                    }
                    changed.insert(i);
                }
                SheetEdit::Remove { sheet_id, .. } => delete.push(ProtoKiid {
                    value: sheet_id.clone(),
                }),
            }
        }
        let commit = begin_commit(client, use_commit, &header).await?;
        let step = async {
            if !create.is_empty() {
                let r: CreateItemsResponse = client
                    .call(&CreateItems {
                        header: header(),
                        items: create,
                        container: None,
                    })
                    .await
                    .map_err(|e| from_ipc_error(&e, true))?;
                if let Some(bad) = r.created_items.iter().find(|c| {
                    c.status.as_ref().is_some_and(|s| {
                        s.code != kicad_ipc::proto::kiapi::common::commands::ItemStatusCode::IscOk as i32
                    })
                }) {
                    return Err(ToolError::new(
                        ErrorCode::KicadError,
                        format!("KiCad refused a sheet: {:?}", bad.status),
                    ));
                }
            }
            if !changed.is_empty() {
                let items = changed
                    .iter()
                    .map(|&i| encode(&sheets[i]))
                    .collect::<Result<Vec<_>, _>>()?;
                let _: UpdateItemsResponse = client
                    .call(&UpdateItems {
                        header: header(),
                        items,
                    })
                    .await
                    .map_err(|e| from_ipc_error(&e, true))?;
            }
            if !delete.is_empty() {
                client
                    .call_any(&DeleteItems {
                        header: header(),
                        item_ids: delete,
                    })
                    .await
                    .map_err(|e| from_ipc_error(&e, true))?;
            }
            Ok::<_, ToolError>(())
        }
        .await;
        if let Err(err) = step {
            let _ = end_commit(client, commit, false, "", &header).await;
            for path in &written {
                let _ = std::fs::remove_file(path);
            }
            return Err(err.with_mutation_state(MutationState::NotApplied));
        }
        end_commit(client, commit, true, "AI: sheets", &header).await?;
        let mut saved = false;
        if adds {
            // The save fails once a new sheet is in the document, but writes the parent file.
            let _ = client
                .call_any(&SaveDocument {
                    document: Some(self.document.clone()),
                })
                .await;
            saved = true;
        }
        drop(inner);
        if adds {
            let on_disk = std::fs::read_to_string(&parent_file).unwrap_or_default();
            let missing: Vec<&str> = plan
                .sheet_edits
                .iter()
                .filter_map(|e| match e {
                    SheetEdit::Add { name, .. } if !on_disk.contains(&kicad_sexpr::quote(name)) => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            if !missing.is_empty() {
                return Err(ToolError::new(
                    ErrorCode::KicadError,
                    format!(
                        "KiCad did not write the new sheets {missing:?} to {}; read the schematic back",
                        parent_file.display()
                    ),
                )
                .with_mutation_state(MutationState::Unknown));
            }
            self.reload(true)
                .await
                .map_err(|e| e.with_mutation_state(MutationState::Applied))?;
        }
        for e in &plan.sheet_edits {
            if let SheetEdit::Remove {
                file,
                delete_file: true,
                ..
            } = e
            {
                let _ = std::fs::remove_file(root_dir.join(file));
            }
        }
        // The labels that connect pins, if any, then the read-back.
        let mut report = if plan.operations.is_empty() {
            let verification = verify_nets(plan, &self.netlist().await?, false);
            let verified = verification.iter().all(|c| c.ok);
            ApplyReport {
                placed: vec![],
                wires_created: 0,
                labels_created: 0,
                undo_steps: if use_commit { 1 } else { 0 },
                verification,
                verified,
                backup_path: None,
                moved: 0,
                removed: 0,
                fields_changed: 0,
                placements_checked: 0,
                placement_problems: vec![],
            }
        } else {
            let rest = OperationPlan {
                sheet_edits: vec![],
                ..plan.clone()
            };
            let fingerprint = self.fingerprint().await?;
            Box::pin(self.apply_plan(&rest, &fingerprint)).await?
        };
        report.placement_problems.extend(self.check_sheets(plan).await?);
        if saved {
            report
                .placement_problems
                .push("note: the document was saved and reloaded to load the new sheet".into());
        }
        report.placements_checked += plan.sheet_edits.len();
        report.verified &= report.placement_problems.iter().all(|p| p.starts_with("note:"));
        Ok(report)
    }

    /// Sets references per instance (Phase 17.6): each symbol updated with its new reference in a
    /// request made on that instance's sheet path, which changes that instance only (17.0). Read
    /// back by planning the annotation again, which must find nothing repeated.
    pub(super) async fn apply_references(&self, plan: &OperationPlan) -> Result<ApplyReport, ToolError> {
        use kicad_ipc::proto::kiapi::schematic::types::SchematicSymbolInstance;
        let tree = self.hierarchy().await?;
        let mut by_instance: std::collections::BTreeMap<Vec<String>, Vec<&kicad_domain::annotate::ReferenceChange>> =
            Default::default();
        for c in &plan.reference_changes {
            by_instance.entry(c.ids.clone()).or_default().push(c);
        }
        let use_commit = self.capabilities().is_available(Capability::Commits);
        let mut docs = Vec::new();
        for (ids, list) in &by_instance {
            let inst = tree.by_ids(ids).ok_or_else(|| {
                ToolError::new(
                    ErrorCode::StalePlan,
                    format!("sheet {} is gone; make a new plan", list[0].sheet),
                )
            })?;
            let sheet = if inst.is_root() { None } else { Some(inst) };
            docs.push((self.doc_for(sheet).await?, list.clone()));
        }
        let header0 = || {
            Some(ItemHeader {
                document: Some(self.document.clone()),
                ..Default::default()
            })
        };
        let mut inner = self.inner.lock().await;
        let client = &mut inner.client;
        let commit = begin_commit(client, use_commit, &header0).await?;
        let step = async {
            for (doc, list) in &docs {
                let header = Some(ItemHeader {
                    document: Some(doc.clone()),
                    ..Default::default()
                });
                let r: GetItemsResponse = client
                    .call(&GetItems {
                        header: header.clone(),
                        types: vec![KiCadObjectType::KotSchSymbol as i32],
                    })
                    .await
                    .map_err(|e| from_ipc_error(&e, true))?;
                let mut items = Vec::new();
                for any in r
                    .items
                    .iter()
                    .filter(|a| a.type_url == SchematicSymbolInstance::type_url())
                {
                    let Ok(mut s) = any.to_msg::<SchematicSymbolInstance>() else {
                        continue;
                    };
                    let id = s.id.as_ref().map(|k| k.value.to_ascii_lowercase()).unwrap_or_default();
                    if let Some(c) = list.iter().find(|c| c.symbol_id.eq_ignore_ascii_case(&id)) {
                        if let Some(t) = s.reference_field.as_mut().and_then(|f| f.text.as_mut()) {
                            t.text = c.to.clone();
                        }
                        items.push(encode(&s)?);
                    }
                }
                if items.len() != list.len() {
                    return Err(ToolError::new(
                        ErrorCode::StalePlan,
                        "some symbols of the plan are no longer on their sheet; make a new plan",
                    ));
                }
                let _: UpdateItemsResponse = client
                    .call(&UpdateItems { header, items })
                    .await
                    .map_err(|e| from_ipc_error(&e, true))?;
            }
            Ok::<_, ToolError>(())
        }
        .await;
        if let Err(err) = step {
            let _ = end_commit(client, commit, false, "", &header0).await;
            return Err(err.with_mutation_state(MutationState::Unknown));
        }
        end_commit(client, commit, true, "AI: annotate", &header0).await?;
        drop(inner);
        let tree = self.hierarchy().await?;
        let mut designs = std::collections::BTreeMap::new();
        for i in tree.instances() {
            let sheet = if i.is_root() { None } else { Some(i) };
            designs.insert(i.path.clone(), self.design_on(sheet).await?);
        }
        let (left, _) =
            kicad_domain::annotate::plan_annotation(&tree, &designs, kicad_domain::annotate::Scheme::FirstFree);
        let problems: Vec<String> = left
            .iter()
            .map(|c| format!("{} on {} is still repeated", c.from, c.sheet))
            .collect();
        Ok(ApplyReport {
            placed: vec![],
            wires_created: 0,
            labels_created: 0,
            undo_steps: if use_commit { 1 } else { 0 },
            verification: vec![],
            verified: problems.is_empty(),
            backup_path: None,
            moved: 0,
            removed: 0,
            fields_changed: plan.reference_changes.len(),
            placements_checked: plan.reference_changes.len(),
            placement_problems: problems,
        })
    }

    /// The sheet edits read back: each sheet there (or gone) with its name and pins.
    async fn check_sheets(&self, plan: &OperationPlan) -> Result<Vec<String>, ToolError> {
        let design = self.design_on(plan.target_sheet.as_ref()).await?;
        Ok(kicad_domain::sheet_edit::check_sheets(&plan.sheet_edits, &design))
    }
}
