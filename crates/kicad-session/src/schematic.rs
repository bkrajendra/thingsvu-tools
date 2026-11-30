// SPDX-License-Identifier: GPL-3.0-or-later
//! Schematic read operations over IPC, converted to domain types.

use std::collections::HashMap;

use kicad_domain::geometry::Orientation;
use kicad_domain::hierarchy::{SheetInstance, SheetTree};
use kicad_domain::schematic::{pin_world_position, point_nm};
use kicad_domain::{Capability, ErrorCode, Kiid, NetInfo, NetPin, PinInfo, SymbolInfo, SymbolPins, ToolError};
use kicad_ipc::proto::kiapi::common::commands::{
    GetItems, GetItemsResponse, GetOpenDocuments, GetOpenDocumentsResponse,
};
use kicad_ipc::proto::kiapi::common::types::{
    document_specifier, DocumentSpecifier, DocumentType, ElectricalPinType, ItemHeader, KiCadObjectType,
    Kiid as ProtoKiid, SheetPath,
};
use kicad_ipc::proto::kiapi::schematic::commands::{
    GetSchematicHierarchy, GetSchematicNetlist, SchematicHierarchyResponse, SchematicNetlistResponse,
};
use kicad_ipc::proto::kiapi::schematic::types::{
    SchematicField, SchematicPin, SchematicSymbolInstance, SchematicSymbolOrientation, SheetInstance as ProtoSheet,
};
use prost::Name;
use serde::Serialize;

use crate::errors::from_ipc_error;
use crate::session::Session;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenDocument {
    pub kind: &'static str,
    /// Project name and folder when KiCad reports them.
    pub project: Option<String>,
    pub project_path: Option<String>,
    /// File name when KiCad identifies the document by file only.
    pub file: Option<String>,
}

/// KiCad's sheet tree as ours.
fn sheet_instance(s: &ProtoSheet) -> SheetInstance {
    let path = s.path.clone().unwrap_or_default();
    let human = if path.path_human_readable.is_empty() {
        "/".to_owned()
    } else {
        kicad_domain::hierarchy::normal_path(&path.path_human_readable)
    };
    SheetInstance {
        path: human,
        ids: path.path.iter().map(|k| k.value.clone()).collect(),
        name: s.name.clone(),
        file: s.filename.clone(),
        page: s.page_number.clone(),
        children: s.children.iter().map(sheet_instance).collect(),
    }
}

fn text(field: &Option<SchematicField>) -> String {
    field
        .as_ref()
        .and_then(|f| f.text.as_ref())
        .map(|t| t.text.clone())
        .unwrap_or_default()
}

fn kiid(id: &Option<ProtoKiid>, what: &str) -> Result<Kiid, ToolError> {
    let raw = id.as_ref().map(|k| k.value.clone()).unwrap_or_default();
    Kiid::new(raw).map_err(|e| {
        ToolError::new(
            ErrorCode::KicadError,
            format!("KiCad returned a {what} with a bad id: {e}"),
        )
    })
}

fn orientation(symbol: &SchematicSymbolInstance) -> Orientation {
    let t = symbol.transform.unwrap_or_default();
    let rotation_deg =
        match SchematicSymbolOrientation::try_from(t.orientation).unwrap_or(SchematicSymbolOrientation::Sso0) {
            SchematicSymbolOrientation::Sso90 => 90,
            SchematicSymbolOrientation::Sso180 => 180,
            SchematicSymbolOrientation::Sso270 => 270,
            _ => 0,
        };
    Orientation {
        rotation_deg,
        mirror_x: t.mirror_x,
        mirror_y: t.mirror_y,
    }
}

pub(crate) fn electrical_type(value: i32) -> &'static str {
    match ElectricalPinType::try_from(value).unwrap_or(ElectricalPinType::EptUnknown) {
        ElectricalPinType::EptInput => "input",
        ElectricalPinType::EptOutput => "output",
        ElectricalPinType::EptBidirectional => "bidirectional",
        ElectricalPinType::EptTristate => "tri_state",
        ElectricalPinType::EptPassive => "passive",
        ElectricalPinType::EptFree => "free",
        ElectricalPinType::EptUnspecified => "unspecified",
        ElectricalPinType::EptPowerInput => "power_in",
        ElectricalPinType::EptPowerOutput => "power_out",
        ElectricalPinType::EptOpenCollector => "open_collector",
        ElectricalPinType::EptOpenEmitter => "open_emitter",
        ElectricalPinType::EptNoConnect => "no_connect",
        ElectricalPinType::EptUnknown => "unknown",
    }
}

pub(crate) fn symbol_info(s: &SchematicSymbolInstance) -> Result<SymbolInfo, ToolError> {
    let lib = s
        .lib_id
        .clone()
        .or_else(|| s.definition.as_ref().and_then(|d| d.id.clone()))
        .unwrap_or_default();
    let position = s.position.unwrap_or_default();
    Ok(SymbolInfo {
        id: kiid(&s.id, "symbol")?,
        reference: text(&s.reference_field),
        value: text(&s.value_field),
        library_id: format!("{}:{}", lib.library_nickname, lib.entry_name),
        footprint: text(&s.footprint_field),
        position_mm: point_nm(position.x_nm, position.y_nm).into(),
        orientation: orientation(s),
        unit: s.unit.map(|u| u.unit.max(0) as u32).unwrap_or(1),
        sheet_path: s
            .path
            .as_ref()
            .map(|p| p.path_human_readable.clone())
            .unwrap_or_default(),
    })
}

/// Pins of the instance's unit (pins with no unit, or unit 0, belong to every unit).
pub(crate) fn symbol_pins(s: &SchematicSymbolInstance) -> Result<Vec<PinInfo>, ToolError> {
    let unit = s.unit.map(|u| u.unit).unwrap_or(1);
    let position = s.position.unwrap_or_default();
    let origin = point_nm(position.x_nm, position.y_nm);
    let orient = orientation(s);
    let mut pins = Vec::new();
    for child in s.definition.iter().flat_map(|d| d.items.iter()) {
        let Some(any) = &child.item else { continue };
        if any.type_url != SchematicPin::type_url() {
            continue;
        }
        if child.unit.is_some_and(|u| u.unit != 0 && u.unit != unit) {
            continue;
        }
        let pin = any
            .to_msg::<SchematicPin>()
            .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("undecodable pin: {e}")))?;
        let p = pin.position.unwrap_or_default();
        let local = point_nm(p.x_nm, p.y_nm);
        let world = pin_world_position(origin, orient, local).ok_or_else(|| {
            ToolError::new(
                ErrorCode::KicadError,
                format!("unsupported rotation {}°", orient.rotation_deg),
            )
        })?;
        pins.push(PinInfo {
            id: kiid(&pin.id, "pin")?,
            number: pin.number,
            name: pin.name,
            electrical_type: electrical_type(pin.electrical_type).to_owned(),
            position_mm: world.into(),
            local_mm: local.into(),
        });
    }
    pins.sort_by_key(|p| natural_key(&p.number));
    Ok(pins)
}

/// Sorts "2" before "10" and keeps alphanumeric pin numbers stable.
pub(crate) fn natural_key(number: &str) -> (u64, String) {
    (number.parse::<u64>().unwrap_or(u64::MAX), number.to_owned())
}

impl Session {
    pub(crate) fn require(&self, capability: Capability) -> Result<(), ToolError> {
        if self.capabilities().is_available(capability) {
            return Ok(());
        }
        let note = self
            .capabilities()
            .get(capability)
            .and_then(|s| s.note.clone())
            .unwrap_or_default();
        Err(ToolError::new(
            ErrorCode::FeatureUnavailable,
            format!("this session cannot do {capability:?}: {note}"),
        ))
    }

    /// The project's sheet tree (Phase 17). A session whose KiCad cannot report it is taken to
    /// be one sheet.
    pub async fn hierarchy(&self) -> Result<SheetTree, ToolError> {
        let fallback = || {
            let file = self
                .document_path()
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = file.trim_end_matches(".kicad_sch").to_owned();
            SheetTree::single("", &name, &file)
        };
        if !self.capabilities().is_available(Capability::SchReadHierarchy) {
            return Ok(fallback());
        }
        let response: SchematicHierarchyResponse = {
            let mut inner = self.inner.lock().await;
            inner
                .client
                .call(&GetSchematicHierarchy {
                    document: Some(self.document.clone()),
                })
                .await
                .map_err(|e| from_ipc_error(&e, false))?
        };
        Ok(match response.top_level_sheets.first() {
            Some(root) => SheetTree {
                root: sheet_instance(root),
            },
            None => fallback(),
        })
    }

    /// The document specifier for one sheet instance; `None` means the root. For a project with
    /// one sheet this is the session's own document, as before Phase 17; otherwise it carries the
    /// sheet path, without which KiCad answers with the items of every instance at once.
    pub(crate) async fn doc_for(&self, sheet: Option<&SheetInstance>) -> Result<DocumentSpecifier, ToolError> {
        let instance = match sheet {
            Some(s) => s.clone(),
            None => {
                let tree = self.hierarchy().await?;
                if !tree.is_hierarchical() {
                    return Ok(self.document.clone());
                }
                tree.root
            }
        };
        if instance.ids.iter().all(|i| i.is_empty()) {
            return Ok(self.document.clone());
        }
        Ok(DocumentSpecifier {
            identifier: Some(document_specifier::Identifier::SheetPath(SheetPath {
                path: instance.ids.iter().map(|i| ProtoKiid { value: i.clone() }).collect(),
                path_human_readable: instance.path.clone(),
            })),
            ..self.document.clone()
        })
    }

    pub(crate) async fn symbol_instances(&self) -> Result<Vec<SchematicSymbolInstance>, ToolError> {
        let doc = self.doc_for(None).await?;
        self.symbol_instances_in(&doc).await
    }

    pub(crate) async fn symbol_instances_in(
        &self,
        doc: &DocumentSpecifier,
    ) -> Result<Vec<SchematicSymbolInstance>, ToolError> {
        self.require(Capability::SchReadSymbols)?;
        let mut inner = self.inner.lock().await;
        let r: GetItemsResponse = inner
            .client
            .call(&GetItems {
                header: Some(ItemHeader {
                    document: Some(doc.clone()),
                    ..Default::default()
                }),
                types: vec![KiCadObjectType::KotSchSymbol as i32],
            })
            .await
            .map_err(|e| from_ipc_error(&e, false))?;
        r.items
            .iter()
            .filter(|any| any.type_url == SchematicSymbolInstance::type_url())
            .map(|any| {
                any.to_msg::<SchematicSymbolInstance>()
                    .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("undecodable symbol: {e}")))
            })
            .collect()
    }

    /// Every placed symbol, sorted by reference.
    pub async fn list_symbols(&self) -> Result<Vec<SymbolInfo>, ToolError> {
        self.list_symbols_on(None).await
    }

    /// Every symbol on one sheet instance, with that instance's references.
    pub async fn list_symbols_on(&self, sheet: Option<&SheetInstance>) -> Result<Vec<SymbolInfo>, ToolError> {
        let doc = self.doc_for(sheet).await?;
        let mut symbols = self
            .symbol_instances_in(&doc)
            .await?
            .iter()
            .map(symbol_info)
            .collect::<Result<Vec<_>, _>>()?;
        symbols.sort_by_key(|s| natural_reference(&s.reference));
        Ok(symbols)
    }

    /// Pins of one symbol, selected by KIID or by a reference that matches exactly one symbol.
    pub async fn symbol_pins(&self, selector: &str) -> Result<SymbolPins, ToolError> {
        self.symbol_pins_on(None, selector).await
    }

    /// The same on one sheet instance.
    pub async fn symbol_pins_on(&self, sheet: Option<&SheetInstance>, selector: &str) -> Result<SymbolPins, ToolError> {
        let doc = self.doc_for(sheet).await?;
        let instances = self.symbol_instances_in(&doc).await?;
        let by_id = Kiid::new(selector).ok();
        let matches: Vec<&SchematicSymbolInstance> = instances
            .iter()
            .filter(|s| match &by_id {
                Some(id) => s.id.as_ref().map(|k| k.value.to_ascii_lowercase()) == Some(id.as_str().to_owned()),
                None => text(&s.reference_field) == selector,
            })
            .collect();
        match matches.as_slice() {
            [one] => Ok(SymbolPins {
                symbol: symbol_info(one)?,
                pins: symbol_pins(one)?,
            }),
            [] => Err(ToolError::new(
                ErrorCode::SymbolNotFound,
                format!("no symbol matches '{selector}'"),
            )),
            many => Err(ToolError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "'{selector}' matches {} symbols; use one of their ids: {}",
                    many.len(),
                    many.iter()
                        .filter_map(|s| s.id.as_ref().map(|k| k.value.clone()))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
        }
    }

    /// Connectivity from KiCad's netlister, with pin KIIDs resolved to `REF.PIN`. In a
    /// hierarchical project a pin KIID is the same in every instance of its sheet, so pins are
    /// resolved per sheet instance, each with that instance's reference (Phase 17).
    pub async fn netlist(&self) -> Result<Vec<NetInfo>, ToolError> {
        self.require(Capability::SchNetlist)?;
        let tree = self.hierarchy().await?;
        // (sheet uuid path, pin id) -> owner; and pin id -> owner, for a sheet path not matched.
        let mut pin_owner: HashMap<(String, String), NetPin> = HashMap::new();
        let mut any_owner: HashMap<String, NetPin> = HashMap::new();
        let sheets: Vec<Option<&SheetInstance>> = if tree.is_hierarchical() {
            tree.instances().into_iter().map(Some).collect()
        } else {
            vec![None]
        };
        for sheet in sheets {
            let doc = self.doc_for(sheet).await?;
            let key = sheet.map(|s| s.uuid_path().to_ascii_lowercase()).unwrap_or_default();
            for s in &self.symbol_instances_in(&doc).await? {
                let info = symbol_info(s)?;
                for pin in symbol_pins(s)? {
                    let owner = NetPin {
                        reference: info.reference.clone(),
                        pin: pin.number,
                        symbol_id: info.id.clone(),
                    };
                    any_owner
                        .entry(pin.id.as_str().to_owned())
                        .or_insert_with(|| owner.clone());
                    pin_owner.insert((key.clone(), pin.id.as_str().to_owned()), owner);
                }
            }
        }
        let response: SchematicNetlistResponse = {
            let mut inner = self.inner.lock().await;
            inner
                .client
                .call(&GetSchematicNetlist {
                    document: Some(self.document.clone()),
                    ..Default::default()
                })
                .await
                .map_err(|e| from_ipc_error(&e, false))?
        };
        let mut nets: Vec<NetInfo> = response
            .nets
            .iter()
            .map(|net| {
                let mut pins = Vec::new();
                let mut other_items = 0;
                for sheet in &net.sheets {
                    let key = sheet
                        .path
                        .as_ref()
                        .map(|p| {
                            let ids: Vec<String> = p.path.iter().map(|k| k.value.clone()).collect();
                            kicad_domain::hierarchy::uuid_path(&ids).to_ascii_lowercase()
                        })
                        .unwrap_or_default();
                    for id in &sheet.items {
                        let pin_id = id.value.to_ascii_lowercase();
                        let owner = pin_owner
                            .get(&(key.clone(), pin_id.clone()))
                            .or_else(|| pin_owner.get(&(String::new(), pin_id.clone())))
                            .or_else(|| any_owner.get(&pin_id));
                        match owner {
                            Some(pin) => pins.push(pin.clone()),
                            None => other_items += 1,
                        }
                    }
                }
                pins.sort_by(|a, b| {
                    (natural_reference(&a.reference), natural_key(&a.pin))
                        .cmp(&(natural_reference(&b.reference), natural_key(&b.pin)))
                });
                NetInfo {
                    name: net.name.clone(),
                    pins,
                    other_items,
                }
            })
            .collect();
        nets.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(nets)
    }

    /// Documents open in this session's KiCad instance.
    pub async fn open_documents(&self) -> Result<Vec<OpenDocument>, ToolError> {
        self.require(Capability::SessionOpenDocuments)?;
        let mut inner = self.inner.lock().await;
        let mut out = Vec::new();
        for (kind, doc_type) in [
            ("schematic", DocumentType::DoctypeSchematic),
            ("pcb", DocumentType::DoctypePcb),
        ] {
            match inner
                .client
                .call::<_, GetOpenDocumentsResponse>(&GetOpenDocuments {
                    r#type: doc_type as i32,
                })
                .await
            {
                Ok(r) => out.extend(r.documents.into_iter().map(|d| OpenDocument {
                    kind,
                    project: d.project.as_ref().map(|p| p.name.clone()),
                    project_path: d.project.as_ref().map(|p| p.path.clone()),
                    file: match d.identifier {
                        Some(document_specifier::Identifier::BoardFilename(f)) => Some(f),
                        _ => None,
                    },
                })),
                // An editor type with nothing open answers "unhandled".
                Err(e) if e.is_unhandled() => {}
                Err(e) => return Err(from_ipc_error(&e, false)),
            }
        }
        Ok(out)
    }
}

/// Sorts R2 before R10.
pub(crate) fn natural_reference(reference: &str) -> (String, u64, String) {
    let prefix: String = reference.chars().take_while(|c| !c.is_ascii_digit()).collect();
    let number = reference[prefix.len()..].parse::<u64>().unwrap_or(u64::MAX);
    (prefix, number, reference.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sorting() {
        let mut refs = vec!["R10", "R2", "C1", "R1"];
        refs.sort_by_key(|r| natural_reference(r));
        assert_eq!(refs, ["C1", "R1", "R2", "R10"]);
        let mut pins = vec!["10", "2", "A1", "1"];
        pins.sort_by_key(|p| natural_key(p));
        assert_eq!(pins, ["1", "2", "10", "A1"]);
    }
}
