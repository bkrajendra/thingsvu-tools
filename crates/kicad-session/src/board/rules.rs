// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading and changing a board's design rules (Phase 14.3).
//!
//! In a live session the rules go through the API: net classes and their assignments (project
//! commands) and the board's minimums and mask/paste margins (`SetBoardDesignRules`); KiCad saves
//! them to the project file with the board (checked in the Phase 14.0 probe). With no editor, a
//! file session edits the same keys of the `.kicad_pro` file, after `kicad-cli` has checked a copy.
//! Fields this code does not know are left as KiCad has them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use kicad_domain::rules::{
    apply_op, ClassField, ClassState, MaskField, MinField, RuleChange, RuleOp, RulesPlan, RulesState,
};
use kicad_domain::{ErrorCode, Nm, ToolError};
use kicad_ipc::proto::kiapi::board::commands::{
    BoardDesignRulesResponse, BoardStackupResponse, GetBoardDesignRules, GetBoardStackup, SetBoardDesignRules,
};
use kicad_ipc::proto::kiapi::board::types::{DrillProperties, PadStack, PadStackLayer};
use kicad_ipc::proto::kiapi::common::commands::{
    GetNetClassAssignments, GetNetClasses, NetClassAssignmentsResponse, NetClassesResponse, SetNetClassAssignments,
    SetNetClasses,
};
use kicad_ipc::proto::kiapi::common::project::{
    NetClass, NetClassAssignment, NetClassBoardSettings, NetClassPatternAssignment, NetClassType,
};
use kicad_ipc::proto::kiapi::common::types::{Distance, MapMergeMode, Vector2};
use serde_json::{json, Value};

use super::BoardSession;
use crate::errors::from_ipc_error;

/// The API's constraint type for one the tools model.
fn constraint_type(k: kicad_domain::rules::ConstraintKind) -> kicad_ipc::proto::kiapi::board::CustomRuleConstraintType {
    use kicad_domain::rules::ConstraintKind as K;
    use kicad_ipc::proto::kiapi::board::CustomRuleConstraintType as T;
    match k {
        K::Clearance => T::CrctClearance,
        K::TrackWidth => T::CrctTrackWidth,
        K::Length => T::CrctLength,
        K::Skew => T::CrctSkew,
        K::DiffPairGap => T::CrctDiffPairGap,
        K::DiffPairUncoupled => T::CrctMaxUncoupled,
        K::ViaCount => T::CrctViaCount,
        K::ViaDiameter => T::CrctViaDiameter,
        K::HoleSize => T::CrctHoleSize,
        K::HoleClearance => T::CrctHoleClearance,
        K::EdgeClearance => T::CrctEdgeClearance,
        K::AnnularWidth => T::CrctAnnularWidth,
        K::ConnectionWidth => T::CrctConnectionWidth,
        K::SilkClearance => T::CrctSilkClearance,
        K::CourtyardClearance => T::CrctCourtyardClearance,
        K::Creepage => T::CrctCreepage,
    }
}

fn severity_proto(s: &str) -> i32 {
    use kicad_ipc::proto::kiapi::common::types::RuleSeverity as S;
    (match s {
        "error" => S::RsError,
        "warning" => S::RsWarning,
        "ignore" => S::RsIgnore,
        _ => S::RsUnknown,
    }) as i32
}

fn severity_name(v: i32) -> Option<&'static str> {
    use kicad_ipc::proto::kiapi::common::types::RuleSeverity as S;
    match S::try_from(v).ok()? {
        S::RsError => Some("error"),
        S::RsWarning => Some("warning"),
        S::RsIgnore => Some("ignore"),
        _ => None,
    }
}

/// `DRCET_SILK_EDGE_CLEARANCE` as DRC names it: `silk_edge_clearance`.
fn drc_check_name(t: i32) -> Option<String> {
    kicad_ipc::proto::kiapi::board::DrcErrorType::try_from(t)
        .ok()
        .map(|e| e.as_str_name().trim_start_matches("DRCET_").to_ascii_lowercase())
}

fn drc_check_type(name: &str) -> Option<i32> {
    kicad_ipc::proto::kiapi::board::DrcErrorType::from_str_name(&format!("DRCET_{}", name.to_ascii_uppercase()))
        .map(|t| t as i32)
}

/// A rule the tools model, as the API takes it.
fn rule_proto(r: &kicad_domain::rules::CustomRule) -> kicad_ipc::proto::kiapi::board::CustomRule {
    use kicad_ipc::proto::kiapi::board::{
        custom_rule, custom_rule_constraint, CustomRuleConstraint, CustomRuleLayerMode,
    };
    use kicad_ipc::proto::kiapi::common::types::MinOptMax;
    let n = |v: Option<i64>| v.map(|x| x.clamp(0, i32::MAX as i64) as i32);
    kicad_ipc::proto::kiapi::board::CustomRule {
        name: r.name.clone(),
        condition: r.condition.clone(),
        constraints: r
            .constraints
            .iter()
            .map(|c| CustomRuleConstraint {
                r#type: constraint_type(c.kind) as i32,
                value: Some(custom_rule_constraint::Value::Numeric(MinOptMax {
                    min: n(c.min),
                    opt: n(c.opt),
                    max: n(c.max),
                })),
                ..Default::default()
            })
            .collect(),
        layer_condition: match r.layer.as_deref() {
            Some("outer") => Some(custom_rule::LayerCondition::LayerMode(
                CustomRuleLayerMode::CrlmOuter as i32,
            )),
            Some("inner") => Some(custom_rule::LayerCondition::LayerMode(
                CustomRuleLayerMode::CrlmInner as i32,
            )),
            // One named layer (Phase 20: a width per layer).
            Some(name) => kicad_ipc::proto::kiapi::board::types::BoardLayer::from_str_name(&format!(
                "BL_{}",
                name.replace('.', "_")
            ))
            .map(|l| custom_rule::LayerCondition::SingleLayer(l as i32)),
            None => None,
        },
        severity: r.severity.as_deref().map(severity_proto).unwrap_or(0),
        ..Default::default()
    }
}

/// A rule from the API, with the constraints the tools model.
fn rule_domain(r: &kicad_ipc::proto::kiapi::board::CustomRule) -> kicad_domain::rules::CustomRule {
    use kicad_ipc::proto::kiapi::board::custom_rule_constraint;
    kicad_domain::rules::CustomRule {
        name: r.name.clone(),
        condition: r.condition.clone(),
        layer: match &r.layer_condition {
            Some(kicad_ipc::proto::kiapi::board::custom_rule::LayerCondition::SingleLayer(l)) => {
                Some(super::layer_name(*l)).filter(|n| !n.is_empty())
            }
            Some(kicad_ipc::proto::kiapi::board::custom_rule::LayerCondition::LayerMode(m)) => {
                match kicad_ipc::proto::kiapi::board::CustomRuleLayerMode::try_from(*m) {
                    Ok(kicad_ipc::proto::kiapi::board::CustomRuleLayerMode::CrlmOuter) => Some("outer".into()),
                    Ok(kicad_ipc::proto::kiapi::board::CustomRuleLayerMode::CrlmInner) => Some("inner".into()),
                    _ => None,
                }
            }
            None => None,
        },
        constraints: r
            .constraints
            .iter()
            .filter_map(|c| {
                let kind = kicad_domain::rules::ALL_KINDS
                    .iter()
                    .copied()
                    .find(|k| constraint_type(*k) as i32 == c.r#type)?;
                match &c.value {
                    Some(custom_rule_constraint::Value::Numeric(m)) => Some(kicad_domain::rules::RuleConstraint {
                        kind,
                        min: m.min.map(i64::from),
                        opt: m.opt.map(i64::from),
                        max: m.max.map(i64::from),
                    }),
                    _ => None,
                }
            })
            .collect(),
        severity: severity_name(r.severity).map(str::to_owned),
    }
}
use crate::session::{lock_file, Provider};

fn d(v: Nm) -> Option<Distance> {
    Some(Distance { value_nm: v.0 })
}

fn nm_of(v: &Option<Distance>) -> Option<Nm> {
    v.as_ref().map(|d| Nm(d.value_nm))
}

/// The rules in a net class message.
fn class_state(c: &NetClass) -> ClassState {
    let mut values = BTreeMap::new();
    if let Some(b) = &c.board {
        let mut put = |f: ClassField, v: Option<Nm>| {
            if let Some(v) = v.filter(|v| v.0 > 0) {
                values.insert(f, v);
            }
        };
        put(ClassField::Clearance, nm_of(&b.clearance));
        put(ClassField::TrackWidth, nm_of(&b.track_width));
        put(ClassField::DiffPairWidth, nm_of(&b.diff_pair_track_width));
        put(ClassField::DiffPairGap, nm_of(&b.diff_pair_gap));
        if let Some(stack) = &b.via_stack {
            put(
                ClassField::ViaDiameter,
                stack
                    .copper_layers
                    .first()
                    .and_then(|l| l.size.as_ref())
                    .map(|s| Nm(s.x_nm)),
            );
            put(
                ClassField::ViaDrill,
                stack
                    .drill
                    .as_ref()
                    .and_then(|d| d.diameter.as_ref())
                    .map(|s| Nm(s.x_nm)),
            );
        }
    }
    ClassState {
        name: c.name.clone(),
        priority: c.priority,
        values,
    }
}

/// Sets one value on a net class message, leaving the rest of it as it is.
fn set_class_field(c: &mut NetClass, field: ClassField, value: Nm) {
    let board = c.board.get_or_insert_with(NetClassBoardSettings::default);
    match field {
        ClassField::Clearance => board.clearance = d(value),
        ClassField::TrackWidth => board.track_width = d(value),
        ClassField::DiffPairWidth => board.diff_pair_track_width = d(value),
        ClassField::DiffPairGap => board.diff_pair_gap = d(value),
        ClassField::ViaDiameter | ClassField::ViaDrill => {
            let stack = board.via_stack.get_or_insert_with(PadStack::default);
            if field == ClassField::ViaDiameter {
                let size = Vector2 {
                    x_nm: value.0,
                    y_nm: value.0,
                };
                match stack.copper_layers.first_mut() {
                    Some(l) => l.size = Some(size),
                    None => stack.copper_layers.push(PadStackLayer {
                        size: Some(size),
                        ..Default::default()
                    }),
                }
            } else {
                let drill = stack.drill.get_or_insert_with(DrillProperties::default);
                drill.diameter = Some(Vector2 {
                    x_nm: value.0,
                    y_nm: value.0,
                });
            }
        }
    }
}

fn kerr(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::KicadError, message)
}

impl BoardSession {
    /// The design rules as they are now.
    pub async fn read_rules(&self) -> Result<RulesState, ToolError> {
        let mut state = self.read_rules_only().await?;
        // The API has no field for a copper layer's type; the file has it.
        if let Ok(text) = std::fs::read_to_string(&self.document_path) {
            state.layer_types = kicad_sexpr::layers::read_layer_types(&text).unwrap_or_default();
        }
        Ok(state)
    }

    async fn read_rules_only(&self) -> Result<RulesState, ToolError> {
        match &self.ipc {
            Some(ipc) => {
                let mut ipc = ipc.lock().await;
                let project = ipc.document.project.clone();
                let document = ipc.document.clone();
                let classes: NetClassesResponse = ipc
                    .client
                    .call(&GetNetClasses {
                        project: project.clone(),
                    })
                    .await
                    .map_err(|e| from_ipc_error(&e, false))?;
                let assigned: NetClassAssignmentsResponse = ipc
                    .client
                    .call(&GetNetClassAssignments { project })
                    .await
                    .map_err(|e| from_ipc_error(&e, false))?;
                let rules: BoardDesignRulesResponse = ipc
                    .client
                    .call(&GetBoardDesignRules { board: Some(document) })
                    .await
                    .map_err(|e| from_ipc_error(&e, false))?;
                let mut state = RulesState {
                    classes: classes
                        .net_classes
                        .iter()
                        .filter(|c| c.r#type != NetClassType::NctImplicit as i32)
                        .map(class_state)
                        .collect(),
                    ..Default::default()
                };
                for a in assigned.assignments {
                    state.assignments.insert(a.net, a.netclasses);
                }
                for p in assigned.pattern_assignments {
                    state.patterns.push((p.pattern, p.netclass));
                }
                if let Some(r) = rules.rules {
                    if let Some(c) = r.constraints {
                        let mut put = |f: MinField, v: Option<Nm>| {
                            if let Some(v) = v {
                                state.minimums.insert(f, v);
                            }
                        };
                        put(MinField::Clearance, nm_of(&c.min_clearance));
                        put(MinField::TrackWidth, nm_of(&c.min_track_width));
                        put(MinField::ViaDiameter, nm_of(&c.min_via_size));
                        put(MinField::ViaAnnular, nm_of(&c.min_via_annular_width));
                        put(MinField::ThroughHole, nm_of(&c.min_through_drill));
                        put(MinField::HoleToHole, nm_of(&c.hole_to_hole_min));
                        put(MinField::CopperEdge, nm_of(&c.copper_edge_clearance));
                        put(MinField::HoleClearance, nm_of(&c.hole_clearance));
                        put(MinField::SilkClearance, nm_of(&c.silk_clearance));
                        state.min_spokes = u32::try_from(c.min_resolved_spokes).ok();
                    }
                    if let Some(m) = r.solder_mask_paste {
                        let mut put = |f: MaskField, v: Option<Nm>| {
                            if let Some(v) = v {
                                state.mask.insert(f, v);
                            }
                        };
                        put(MaskField::Expansion, nm_of(&m.mask_expansion));
                        put(MaskField::MinWidth, nm_of(&m.mask_min_width));
                        put(MaskField::ToCopper, nm_of(&m.mask_to_copper_clearance));
                        put(MaskField::PasteMargin, nm_of(&m.paste_margin));
                        state.paste_ratio = Some(m.paste_margin_ratio);
                    }
                    for s in &r.severities {
                        if let (Some(check), Some(sev)) = (drc_check_name(s.rule_type), severity_name(s.severity)) {
                            state.severities.insert(check, sev.to_owned());
                        }
                    }
                    if let Some(p) = &r.predefined_sizes {
                        state.track_sizes = p.tracks.iter().filter_map(|t| nm_of(&t.width)).collect();
                        state.via_sizes = p
                            .vias
                            .iter()
                            .filter_map(|v| Some((nm_of(&v.diameter)?, nm_of(&v.drill)?)))
                            .collect();
                    }
                }
                let board_doc = ipc.document.clone();
                let custom: kicad_ipc::proto::kiapi::board::commands::CustomRulesResponse = ipc
                    .client
                    .call(&kicad_ipc::proto::kiapi::board::commands::GetCustomDesignRules { board: Some(board_doc) })
                    .await
                    .map_err(|e| from_ipc_error(&e, false))?;
                state.custom_rules = custom.rules.iter().map(rule_domain).collect();
                Ok(state)
            }
            None => self.read_rules_file(),
        }
    }

    /// The stackup (live sessions): its layers, thickness, and material.
    pub async fn read_stackup(&self) -> Result<Value, ToolError> {
        let Some(ipc) = &self.ipc else {
            return Ok(Value::Null);
        };
        let mut ipc = ipc.lock().await;
        let document = ipc.document.clone();
        let r: BoardStackupResponse = ipc
            .client
            .call(&GetBoardStackup { board: Some(document) })
            .await
            .map_err(|e| from_ipc_error(&e, false))?;
        let Some(s) = r.stackup else {
            return Ok(Value::Null);
        };
        let mm = |d: &Option<Distance>| d.as_ref().map(|d| (d.value_nm as f64 / 1e6 * 1000.0).round() / 1000.0);
        Ok(json!({
            "finish": s.finish.map(|f| f.type_name),
            "layers": s.layers.iter().map(|l| json!({
                "layer": l.user_name, "type": format!("{:?}", l.r#type()), "enabled": l.enabled,
                "thickness_mm": mm(&l.thickness), "material": l.material_name,
            })).collect::<Vec<_>>(),
        }))
    }

    /// The stackup for impedance (Phase 16.2): copper and dielectric layers, from KiCad in a live
    /// session and from the board file in a file session; KiCad's default two-layer stackup when
    /// the board names none (`source: default`).
    pub async fn stackup(&self) -> Result<kicad_domain::impedance::Stackup, ToolError> {
        use kicad_domain::impedance::{StackLayer, Stackup};
        use kicad_ipc::proto::kiapi::board::{board_stackup_layer::Details, BoardStackupLayerType};
        let Some(ipc) = &self.ipc else {
            let text = std::fs::read_to_string(&self.document_path).map_err(|e| {
                ToolError::new(
                    ErrorCode::KicadError,
                    format!("cannot read {}: {e}", self.document_path.display()),
                )
            })?;
            return Ok(kicad_sexpr::stackup::read_stackup(&text).unwrap_or_else(Stackup::default_two_layer));
        };
        let r: BoardStackupResponse = {
            let mut ipc = ipc.lock().await;
            let document = ipc.document.clone();
            ipc.client
                .call(&GetBoardStackup { board: Some(document) })
                .await
                .map_err(|e| from_ipc_error(&e, false))?
        };
        let mm = |d: &Option<Distance>| d.as_ref().map_or(0.0, |d| d.value_nm as f64 / 1e6);
        let mut layers = Vec::new();
        for l in r.stackup.iter().flat_map(|s| s.layers.iter()).filter(|l| l.enabled) {
            match l.r#type() {
                BoardStackupLayerType::BsltCopper => layers.push(StackLayer::Copper {
                    name: super::layer_name(l.layer),
                    thickness_mm: mm(&l.thickness),
                }),
                BoardStackupLayerType::BsltDielectric => {
                    let subs = match &l.details {
                        Some(Details::Dielectric(d)) => d.layer.clone(),
                        _ => Vec::new(),
                    };
                    let total: f64 = subs.iter().map(|s| mm(&s.thickness)).sum();
                    let total = if total > 0.0 { total } else { mm(&l.thickness) };
                    let weigh =
                        |f: &dyn Fn(&kicad_ipc::proto::kiapi::board::BoardStackupDielectricProperties) -> f64,
                         default: f64| {
                            if subs.is_empty() || total <= 0.0 {
                                default
                            } else {
                                subs.iter().map(|s| mm(&s.thickness) * f(s)).sum::<f64>() / total
                            }
                        };
                    layers.push(StackLayer::Dielectric {
                        name: l.user_name.clone(),
                        thickness_mm: total,
                        epsilon_r: weigh(&|s| s.epsilon_r, 4.5),
                        loss_tangent: weigh(&|s| s.loss_tangent, 0.02),
                        // The material sits on the sublayers; the layer's own name is often empty.
                        material: subs
                            .iter()
                            .map(|s| s.material_name.clone())
                            .find(|m| !m.is_empty())
                            .unwrap_or_else(|| l.material_name.clone()),
                    });
                }
                _ => {}
            }
        }
        if layers.iter().any(|l| matches!(l, StackLayer::Copper { .. })) {
            Ok(Stackup {
                layers,
                source: "board",
            })
        } else {
            Ok(Stackup::default_two_layer())
        }
    }

    /// Makes the changes of `plan`. A live session changes the rules in the open board (unsaved
    /// until `save`); a file session rewrites the project file.
    pub async fn apply_rules(&self, plan: &RulesPlan) -> Result<(), ToolError> {
        let types: BTreeMap<String, String> = plan
            .changes
            .iter()
            .filter_map(|c| match &c.op {
                RuleOp::LayerTypeSet { layer, kind } => Some((layer.clone(), kind.clone())),
                _ => None,
            })
            .collect();
        // Layer types first: they go through the file, and the reload would drop unsaved rules.
        if !types.is_empty() {
            self.apply_layer_types(&types).await?;
            if plan.changes.len() == types.len() {
                return Ok(());
            }
        }
        match &self.ipc {
            Some(_) => self.apply_rules_api(&plan.changes).await,
            None => self.apply_rules_file(plan).await,
        }
    }

    async fn apply_layer_types(&self, types: &BTreeMap<String, String>) -> Result<(), ToolError> {
        if self.provider == Provider::Gui {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "KiCad's API has no layer type, so it is written into the board file and the board reloaded, which would drop \
                 the editor's unsaved work; set it in the editor (Board Setup > Board Editor Layers), or close the editor and \
                 use a headless session",
            ));
        }
        if self.read_only {
            return Err(ToolError::new(
                ErrorCode::ReadOnlyMode,
                "this file session was opened read-only (read_only: true); open it again without that to change the board file",
            ));
        }
        if lock_file(&self.document_path).is_some_and(|l| l.exists()) && self.ipc.is_none() {
            return Err(ToolError::new(
                ErrorCode::DocumentOpenElsewhere,
                format!("{} is open in an editor; close it first", self.document_path.display()),
            ));
        }
        self.refuse_unsaved("layer types are").await?;
        self.edit_file(|text| kicad_sexpr::layers::write_layer_types(text, types))
            .await?;
        Ok(())
    }

    async fn apply_rules_api(&self, changes: &[RuleChange]) -> Result<(), ToolError> {
        let ipc = self.ipc.as_ref().expect("a live session");
        let mut ipc = ipc.lock().await;
        let project = ipc.document.project.clone();
        let document = ipc.document.clone();
        let client = &mut ipc.client;

        // Net classes: the explicit ones as KiCad has them, changed field by field.
        let touches_classes = changes.iter().any(|c| {
            matches!(
                c.op,
                RuleOp::ClassAdd { .. }
                    | RuleOp::ClassRemove { .. }
                    | RuleOp::ClassSet { .. }
                    | RuleOp::ClassPriority { .. }
            )
        });
        if touches_classes {
            let current: NetClassesResponse = client
                .call(&GetNetClasses {
                    project: project.clone(),
                })
                .await
                .map_err(|e| from_ipc_error(&e, false))?;
            let mut classes: Vec<NetClass> = current
                .net_classes
                .into_iter()
                .filter(|c| c.r#type != NetClassType::NctImplicit as i32)
                .collect();
            let mut touched: Vec<String> = Vec::new();
            let mut removed = false;
            for change in changes {
                match &change.op {
                    RuleOp::ClassAdd { name, priority } => {
                        classes.push(NetClass {
                            name: name.clone(),
                            priority: Some(*priority),
                            r#type: NetClassType::NctExplicit as i32,
                            ..Default::default()
                        });
                        touched.push(name.clone());
                    }
                    RuleOp::ClassRemove { name } => {
                        classes.retain(|c| &c.name != name);
                        removed = true;
                    }
                    RuleOp::ClassSet { name, field, value } => {
                        if let Some(c) = classes.iter_mut().find(|c| &c.name == name) {
                            set_class_field(c, *field, *value);
                            touched.push(name.clone());
                        }
                    }
                    RuleOp::ClassPriority { name, priority } => {
                        if let Some(c) = classes.iter_mut().find(|c| &c.name == name) {
                            c.priority = Some(*priority);
                            touched.push(name.clone());
                        }
                    }
                    _ => {}
                }
            }
            // A removal needs the whole list (replace); otherwise only what changed (merge).
            let (list, mode) = if removed {
                (classes, MapMergeMode::MmmReplace)
            } else {
                (
                    classes.into_iter().filter(|c| touched.contains(&c.name)).collect(),
                    MapMergeMode::MmmMerge,
                )
            };
            client
                .call_any(&SetNetClasses {
                    net_classes: list,
                    merge_mode: mode as i32,
                    project: project.clone(),
                })
                .await
                .map_err(|e| from_ipc_error(&e, true))?;
        }

        let mut assignments = Vec::new();
        let mut patterns = Vec::new();
        for change in changes {
            match &change.op {
                RuleOp::Assign { net, class } => assignments.push(NetClassAssignment {
                    net: net.clone(),
                    netclasses: vec![class.clone()],
                }),
                RuleOp::Unassign { net } => assignments.push(NetClassAssignment {
                    net: net.clone(),
                    netclasses: vec![],
                }),
                RuleOp::PatternSet { pattern, class } => patterns.push(NetClassPatternAssignment {
                    pattern: pattern.clone(),
                    netclass: class.clone(),
                }),
                RuleOp::PatternRemove { pattern } => patterns.push(NetClassPatternAssignment {
                    pattern: pattern.clone(),
                    netclass: String::new(),
                }),
                _ => {}
            }
        }
        if !assignments.is_empty() || !patterns.is_empty() {
            client
                .call_any(&SetNetClassAssignments {
                    project,
                    merge_mode: MapMergeMode::MmmMerge as i32,
                    assignments,
                    pattern_assignments: patterns,
                })
                .await
                .map_err(|e| from_ipc_error(&e, true))?;
        }

        // Custom rules (19.3): the list KiCad has, the named rules replaced, added, or removed, the
        // rest (kinds the tools do not model too) sent back as they are.
        if changes
            .iter()
            .any(|c| matches!(c.op, RuleOp::CustomRuleSet { .. } | RuleOp::CustomRuleRemove { .. }))
        {
            use kicad_ipc::proto::kiapi::board::commands::{
                CustomRulesResponse, GetCustomDesignRules, SetCustomDesignRules,
            };
            let current: CustomRulesResponse = client
                .call(&GetCustomDesignRules {
                    board: Some(document.clone()),
                })
                .await
                .map_err(|e| from_ipc_error(&e, false))?;
            let mut rules = current.rules;
            for change in changes {
                match &change.op {
                    RuleOp::CustomRuleSet { rule } => {
                        let p = rule_proto(rule);
                        match rules.iter_mut().find(|r| r.name == rule.name) {
                            Some(r) => *r = p,
                            None => rules.push(p),
                        }
                    }
                    RuleOp::CustomRuleRemove { name } => rules.retain(|r| &r.name != name),
                    _ => {}
                }
            }
            let r: CustomRulesResponse = client
                .call(&SetCustomDesignRules {
                    board: Some(document.clone()),
                    rules,
                })
                .await
                .map_err(|e| from_ipc_error(&e, true))?;
            if r.status == kicad_ipc::proto::kiapi::board::commands::CustomRulesStatus::CrsInvalid as i32 {
                return Err(ToolError::new(
                    ErrorCode::InvalidArgument,
                    format!("KiCad refused the rules (nothing was changed): {}", r.error_text),
                ));
            }
        }
        let board_rules = changes.iter().any(|c| {
            matches!(
                c.op,
                RuleOp::MinSet { .. }
                    | RuleOp::MaskSet { .. }
                    | RuleOp::PasteRatioSet { .. }
                    | RuleOp::SeveritySet { .. }
                    | RuleOp::TrackSizeAdd { .. }
                    | RuleOp::ViaSizeAdd { .. }
                    | RuleOp::MinSpokesSet { .. }
            )
        });
        if board_rules {
            let current: BoardDesignRulesResponse = client
                .call(&GetBoardDesignRules {
                    board: Some(document.clone()),
                })
                .await
                .map_err(|e| from_ipc_error(&e, false))?;
            let mut rules = current.rules.ok_or_else(|| kerr("KiCad returned no design rules"))?;
            let constraints = rules.constraints.get_or_insert_with(Default::default);
            let mask = rules.solder_mask_paste.get_or_insert_with(Default::default);
            for change in changes {
                match &change.op {
                    RuleOp::MinSet { field, value } => {
                        let v = d(*value);
                        match field {
                            MinField::Clearance => constraints.min_clearance = v,
                            MinField::TrackWidth => constraints.min_track_width = v,
                            MinField::ViaDiameter => constraints.min_via_size = v,
                            MinField::ViaAnnular => constraints.min_via_annular_width = v,
                            MinField::ThroughHole => constraints.min_through_drill = v,
                            MinField::HoleToHole => constraints.hole_to_hole_min = v,
                            MinField::CopperEdge => constraints.copper_edge_clearance = v,
                            MinField::HoleClearance => constraints.hole_clearance = v,
                            MinField::SilkClearance => constraints.silk_clearance = v,
                        }
                    }
                    RuleOp::MaskSet { field, value } => {
                        let v = d(*value);
                        match field {
                            MaskField::Expansion => mask.mask_expansion = v,
                            MaskField::MinWidth => mask.mask_min_width = v,
                            MaskField::ToCopper => mask.mask_to_copper_clearance = v,
                            MaskField::PasteMargin => mask.paste_margin = v,
                        }
                    }
                    RuleOp::PasteRatioSet { value } => mask.paste_margin_ratio = *value,
                    RuleOp::MinSpokesSet { count } => constraints.min_resolved_spokes = *count as i32,
                    _ => {}
                }
            }
            for change in changes {
                match &change.op {
                    RuleOp::SeveritySet { check, severity } => {
                        let t = drc_check_type(check).ok_or_else(|| {
                            ToolError::new(
                                ErrorCode::InvalidArgument,
                                format!("KiCad has no DRC check called {check}"),
                            )
                        })?;
                        match rules.severities.iter_mut().find(|s| s.rule_type == t) {
                            Some(s) => s.severity = severity_proto(severity),
                            None => rules
                                .severities
                                .push(kicad_ipc::proto::kiapi::board::DrcSeveritySetting {
                                    rule_type: t,
                                    severity: severity_proto(severity),
                                }),
                        }
                    }
                    RuleOp::TrackSizeAdd { width } => {
                        rules
                            .predefined_sizes
                            .get_or_insert_with(Default::default)
                            .tracks
                            .push(kicad_ipc::proto::kiapi::board::PresetTrackWidth { width: d(*width) });
                    }
                    RuleOp::ViaSizeAdd { diameter, drill } => {
                        rules.predefined_sizes.get_or_insert_with(Default::default).vias.push(
                            kicad_ipc::proto::kiapi::board::PresetViaDimension {
                                diameter: d(*diameter),
                                drill: d(*drill),
                            },
                        );
                    }
                    _ => {}
                }
            }
            client
                .call::<_, BoardDesignRulesResponse>(&SetBoardDesignRules {
                    board: Some(document),
                    rules: Some(rules),
                })
                .await
                .map_err(|e| from_ipc_error(&e, true))?;
        }
        Ok(())
    }

    // ---- file sessions: the `.kicad_pro` file -------------------------------------------------

    fn project_path(&self) -> PathBuf {
        self.document_path.with_extension("kicad_pro")
    }

    fn read_project(&self) -> Result<Value, ToolError> {
        let path = self.project_path();
        let text = std::fs::read_to_string(&path).map_err(|e| {
            ToolError::new(
                ErrorCode::InvalidArgument,
                format!("cannot read the project file {}: {e}", path.display()),
            )
        })?;
        serde_json::from_str(&text).map_err(|e| kerr(format!("{} is not valid JSON: {e}", path.display())))
    }

    fn read_rules_file(&self) -> Result<RulesState, ToolError> {
        let mut state = rules_from_project(&self.read_project()?);
        if let Ok(text) = std::fs::read_to_string(self.document_path.with_extension("kicad_dru")) {
            state.custom_rules =
                kicad_sexpr::dru::parse_dru(&text).map_err(|e| kerr(format!("the .kicad_dru file: {e}")))?;
        }
        Ok(state)
    }

    async fn apply_rules_file(&self, plan: &RulesPlan) -> Result<(), ToolError> {
        if plan
            .changes
            .iter()
            .any(|c| matches!(c.op, RuleOp::MaskSet { .. } | RuleOp::PasteRatioSet { .. }))
        {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "solder mask and paste margins are stored in the board file, which a file session does not edit; \
                 open the board with a live KiCad 11 session for those",
            ));
        }
        if self.read_only {
            return Err(ToolError::new(
                ErrorCode::ReadOnlyMode,
                "this file session was opened read-only (read_only: true); open it again without that to change the project file",
            ));
        }
        for file in [self.document_path.clone(), self.project_path()] {
            if lock_file(&file).is_some_and(|l| l.exists()) {
                return Err(ToolError::new(
                    ErrorCode::DocumentOpenElsewhere,
                    format!(
                        "{} is open in an editor; close it, or use the live session",
                        file.display()
                    ),
                ));
            }
        }
        let mut pro = self.read_project()?;
        let current = self.read_rules_file()?;
        let version = pro["net_settings"]["meta"]["version"].as_i64().unwrap_or(0);
        let mm = |v: Nm| json!(v.to_mm());
        let mut state = current.clone();
        for change in &plan.changes {
            apply_op(&mut state, &change.op);
            match &change.op {
                RuleOp::ClassAdd { name, priority } => {
                    pro["net_settings"]["classes"]
                        .as_array_mut()
                        .ok_or_else(|| kerr("the project file has no net classes list"))?
                        .push(
                            json!({ "name": name, "priority": priority, "pcb_color": "rgba(0, 0, 0, 0.000)",
                                      "schematic_color": "rgba(0, 0, 0, 0.000)", "tuning_profile": "" }),
                        );
                }
                RuleOp::ClassRemove { name } => {
                    if let Some(list) = pro["net_settings"]["classes"].as_array_mut() {
                        list.retain(|c| c["name"].as_str() != Some(name));
                    }
                }
                RuleOp::ClassSet { name, field, value } => {
                    let key = CLASS_KEYS
                        .iter()
                        .find(|(_, f)| f == field)
                        .map(|(k, _)| *k)
                        .expect("every field has a key");
                    if let Some(c) = pro["net_settings"]["classes"]
                        .as_array_mut()
                        .and_then(|l| l.iter_mut().find(|c| c["name"].as_str() == Some(name)))
                    {
                        c[key] = mm(*value);
                    }
                }
                RuleOp::ClassPriority { name, priority } => {
                    if let Some(c) = pro["net_settings"]["classes"]
                        .as_array_mut()
                        .and_then(|l| l.iter_mut().find(|c| c["name"].as_str() == Some(name)))
                    {
                        c["priority"] = json!(priority);
                    }
                }
                RuleOp::Assign { net, class } => {
                    let v = if version >= 5 { json!([class]) } else { json!(class) };
                    if !pro["net_settings"]["netclass_assignments"].is_object() {
                        pro["net_settings"]["netclass_assignments"] = json!({});
                    }
                    pro["net_settings"]["netclass_assignments"][net.as_str()] = v;
                }
                RuleOp::Unassign { net } => {
                    if let Some(m) = pro["net_settings"]["netclass_assignments"].as_object_mut() {
                        m.remove(net);
                    }
                }
                RuleOp::PatternSet { pattern, class } => {
                    if !pro["net_settings"]["netclass_patterns"].is_array() {
                        pro["net_settings"]["netclass_patterns"] = json!([]);
                    }
                    let list = pro["net_settings"]["netclass_patterns"]
                        .as_array_mut()
                        .expect("an array");
                    match list.iter_mut().find(|p| p["pattern"].as_str() == Some(pattern)) {
                        Some(p) => p["netclass"] = json!(class),
                        None => list.push(json!({ "netclass": class, "pattern": pattern })),
                    }
                }
                RuleOp::PatternRemove { pattern } => {
                    if let Some(list) = pro["net_settings"]["netclass_patterns"].as_array_mut() {
                        list.retain(|p| p["pattern"].as_str() != Some(pattern));
                    }
                }
                RuleOp::MinSet { field, value } => {
                    let key = MIN_KEYS
                        .iter()
                        .find(|(_, f)| f == field)
                        .map(|(k, _)| *k)
                        .expect("every minimum has a key");
                    pro["board"]["design_settings"]["rules"][key] = mm(*value);
                }
                RuleOp::MaskSet { .. } | RuleOp::PasteRatioSet { .. } => unreachable!("refused above"),
                RuleOp::SeveritySet { check, severity } => {
                    pro["board"]["design_settings"]["rule_severities"][check] = json!(severity);
                }
                RuleOp::TrackSizeAdd { width } => {
                    let list = &mut pro["board"]["design_settings"]["track_widths"];
                    if !list.is_array() {
                        *list = json!([0.0]);
                    }
                    list.as_array_mut().expect("an array").push(mm(*width));
                }
                RuleOp::ViaSizeAdd { diameter, drill } => {
                    let list = &mut pro["board"]["design_settings"]["via_dimensions"];
                    if !list.is_array() {
                        *list = json!([{ "diameter": 0.0, "drill": 0.0 }]);
                    }
                    list.as_array_mut()
                        .expect("an array")
                        .push(json!({ "diameter": diameter.to_mm(), "drill": drill.to_mm() }));
                }
                RuleOp::MinSpokesSet { count } => {
                    pro["board"]["design_settings"]["rules"][MIN_SPOKES_KEY] = json!(count);
                }
                // The `.kicad_dru` and the board file, written on their own.
                RuleOp::CustomRuleSet { .. } | RuleOp::CustomRuleRemove { .. } | RuleOp::LayerTypeSet { .. } => {}
            }
        }

        // The result is checked by KiCad before it replaces the file: the board with the new
        // project settings must still be read by `kicad-cli` and checked by DRC.
        let cli = self
            .cli
            .as_ref()
            .ok_or_else(|| ToolError::new(ErrorCode::KicadNotFound, "no kicad-cli to check the project file with"))?;
        let scratch = std::env::temp_dir().join(format!("thingsvu-rules-{}-{}", std::process::id(), self.id));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).map_err(|e| kerr(format!("cannot create {}: {e}", scratch.display())))?;
        let body = serde_json::to_string_pretty(&pro).map_err(|e| kerr(e.to_string()))?;
        // Custom rules (19.3) go into the `.kicad_dru` next to the board, edited by name.
        let dru_path = self.document_path.with_extension("kicad_dru");
        let sets: Vec<kicad_domain::rules::CustomRule> = plan
            .changes
            .iter()
            .filter_map(|c| match &c.op {
                RuleOp::CustomRuleSet { rule } => Some(rule.clone()),
                _ => None,
            })
            .collect();
        let removes: Vec<String> = plan
            .changes
            .iter()
            .filter_map(|c| match &c.op {
                RuleOp::CustomRuleRemove { name } => Some(name.clone()),
                _ => None,
            })
            .collect();
        let old_dru = std::fs::read_to_string(&dru_path).ok();
        let new_dru = if sets.is_empty() && removes.is_empty() {
            None
        } else {
            Some(kicad_sexpr::dru::edit_dru(old_dru.as_deref(), &sets, &removes).map_err(kerr)?)
        };
        let result = async {
            let name = self.document_path.file_name().expect("a board file name");
            std::fs::copy(&self.document_path, scratch.join(name)).map_err(|e| kerr(e.to_string()))?;
            std::fs::write(scratch.join(name).with_extension("kicad_pro"), &body).map_err(|e| kerr(e.to_string()))?;
            if let Some(dru) = new_dru.as_ref().or(old_dru.as_ref()) {
                std::fs::write(scratch.join(name).with_extension("kicad_dru"), dru).map_err(|e| kerr(e.to_string()))?;
            }
            kicad_cli_runner::pcb::run_drc(
                cli,
                &scratch.join(name),
                &scratch.join("drc.json"),
                false,
                false,
                Duration::from_secs(120),
            )
            .await
            .map_err(|e| {
                kerr(format!(
                    "kicad-cli did not accept the new project settings, nothing was changed: {e}"
                ))
            })
        }
        .await;
        let _ = std::fs::remove_dir_all(&scratch);
        result?;

        let path = self.project_path();
        let backup = path.with_extension("kicad_pro.thingsvu-bak");
        std::fs::copy(&path, &backup).map_err(|e| kerr(format!("cannot back up {}: {e}", path.display())))?;
        let tmp = path.with_extension("kicad_pro.thingsvu-tmp");
        std::fs::write(&tmp, format!("{body}\n")).map_err(|e| kerr(format!("cannot write {}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, &path).map_err(|e| kerr(format!("cannot replace {}: {e}", path.display())))?;
        if let Some(dru) = new_dru {
            if let Some(old) = &old_dru {
                let _ = std::fs::write(dru_path.with_extension("kicad_dru.thingsvu-bak"), old);
            }
            let tmp = dru_path.with_extension("kicad_dru.thingsvu-tmp");
            std::fs::write(&tmp, dru).map_err(|e| kerr(format!("cannot write {}: {e}", tmp.display())))?;
            std::fs::rename(&tmp, &dru_path)
                .map_err(|e| kerr(format!("cannot replace {}: {e}", dru_path.display())))?;
        }
        Ok(())
    }

    pub fn is_file_session(&self) -> bool {
        self.provider == Provider::File
    }
}

/// The rules a project file (`.kicad_pro`, read as JSON) holds.
pub fn rules_from_project(pro: &Value) -> RulesState {
    let mm = |v: &Value| v.as_f64().and_then(|x| Nm::from_mm(x).ok());
    let mut state = RulesState::default();
    for c in pro["net_settings"]["classes"].as_array().into_iter().flatten() {
        let mut values = BTreeMap::new();
        for (key, field) in CLASS_KEYS {
            if let Some(v) = mm(&c[*key]).filter(|v| v.0 > 0) {
                values.insert(*field, v);
            }
        }
        state.classes.push(ClassState {
            name: c["name"].as_str().unwrap_or_default().to_owned(),
            priority: c["priority"].as_i64().map(|p| p as i32),
            values,
        });
    }
    if let Some(map) = pro["net_settings"]["netclass_assignments"].as_object() {
        for (net, v) in map {
            let classes: Vec<String> = match v {
                Value::String(s) => vec![s.clone()],
                Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(),
                _ => vec![],
            };
            state.assignments.insert(net.clone(), classes);
        }
    }
    for p in pro["net_settings"]["netclass_patterns"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let (Some(pattern), Some(class)) = (p["pattern"].as_str(), p["netclass"].as_str()) {
            state.patterns.push((pattern.to_owned(), class.to_owned()));
        }
    }
    for (key, field) in MIN_KEYS {
        if let Some(v) = mm(&pro["board"]["design_settings"]["rules"][*key]) {
            state.minimums.insert(*field, v);
        }
    }
    let settings = &pro["board"]["design_settings"];
    state.min_spokes = settings["rules"][MIN_SPOKES_KEY]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok());
    if let Some(map) = settings["rule_severities"].as_object() {
        for (check, v) in map {
            if let Some(s) = v.as_str() {
                state.severities.insert(check.clone(), s.to_owned());
            }
        }
    }
    // The first entry of each list is KiCad's "use the net class" placeholder (0).
    state.track_sizes = settings["track_widths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(mm)
        .filter(|v| v.0 > 0)
        .collect();
    state.via_sizes = settings["via_dimensions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| Some((mm(&v["diameter"])?, mm(&v["drill"])?)))
        .filter(|(d, _)| d.0 > 0)
        .collect();
    state
}

const CLASS_KEYS: &[(&str, ClassField)] = &[
    ("clearance", ClassField::Clearance),
    ("track_width", ClassField::TrackWidth),
    ("via_diameter", ClassField::ViaDiameter),
    ("via_drill", ClassField::ViaDrill),
    ("diff_pair_width", ClassField::DiffPairWidth),
    ("diff_pair_gap", ClassField::DiffPairGap),
];

const MIN_SPOKES_KEY: &str = "min_resolved_spokes";

const MIN_KEYS: &[(&str, MinField)] = &[
    ("min_clearance", MinField::Clearance),
    ("min_track_width", MinField::TrackWidth),
    ("min_via_diameter", MinField::ViaDiameter),
    ("min_via_annular_width", MinField::ViaAnnular),
    ("min_through_hole_diameter", MinField::ThroughHole),
    ("min_hole_to_hole", MinField::HoleToHole),
    ("min_copper_edge_clearance", MinField::CopperEdge),
    ("min_hole_clearance", MinField::HoleClearance),
    ("min_silk_clearance", MinField::SilkClearance),
];
