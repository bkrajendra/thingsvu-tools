// SPDX-License-Identifier: GPL-3.0-or-later
//! Hierarchical schematics (Phase 17): the tree of sheet instances over sheet files, how a sheet
//! is chosen by the tools, KiCad's net names across sheets, and the checks between a sheet
//! symbol's pins and the hierarchical labels inside its sheet.
//!
//! A project is a tree of sheet *instances*. An instance's path is the chain of sheet-symbol
//! uuids from the root (`/root-uuid/sheet-uuid`, as the file's instance records store it) and, for
//! people, the chain of sheet names (`/CH1/`). One file can be used by several instances; symbols
//! live in files, but their references are per instance.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::result::{ErrorCode, ToolError};
use crate::schematic::SchematicDesign;
use crate::validation::{Finding, Severity};

/// One sheet instance and the instances below it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetInstance {
    /// The path by sheet names: `/` for the root, `/CH1/`, `/A/B/`.
    pub path: String,
    /// The root sheet's uuid, then the uuid of each sheet symbol down to this one.
    pub ids: Vec<String>,
    /// The sheet symbol's name (the root: the project name).
    pub name: String,
    /// The sheet's file, relative to the project folder.
    pub file: String,
    /// The page number, as KiCad stores it (any text).
    pub page: String,
    pub children: Vec<SheetInstance>,
}

impl SheetInstance {
    /// The path as the file's instance records write it: `/root-uuid/sheet-uuid`.
    pub fn uuid_path(&self) -> String {
        uuid_path(&self.ids)
    }

    pub fn is_root(&self) -> bool {
        self.ids.len() <= 1
    }
}

/// `/a/b` from uuids.
pub fn uuid_path(ids: &[String]) -> String {
    let mut s = String::new();
    for id in ids {
        s.push('/');
        s.push_str(id);
    }
    if s.is_empty() {
        s.push('/');
    }
    s
}

/// The sheet tree of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetTree {
    pub root: SheetInstance,
}

/// A row of [`SheetTree::summary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SheetRow {
    pub path: String,
    pub name: String,
    pub file: String,
    pub page: String,
    pub depth: usize,
    /// Other instances that use the same file.
    pub shares_file_with: Vec<String>,
}

impl SheetTree {
    /// A schematic with no sub-sheets.
    pub fn single(root_uuid: &str, name: &str, file: &str) -> Self {
        Self {
            root: SheetInstance {
                path: "/".into(),
                ids: vec![root_uuid.to_owned()],
                name: name.to_owned(),
                file: file.to_owned(),
                page: "1".into(),
                children: vec![],
            },
        }
    }

    /// Every instance, root first, then depth first in the order the tree lists them.
    pub fn instances(&self) -> Vec<&SheetInstance> {
        fn walk<'a>(s: &'a SheetInstance, out: &mut Vec<&'a SheetInstance>) {
            out.push(s);
            for c in &s.children {
                walk(c, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &mut out);
        out
    }

    pub fn is_hierarchical(&self) -> bool {
        !self.root.children.is_empty()
    }

    /// The instance with this uuid path, if any.
    pub fn by_ids(&self, ids: &[String]) -> Option<&SheetInstance> {
        self.instances().into_iter().find(|i| i.ids == ids)
    }

    /// Files used by more than one instance, with the paths that use them.
    pub fn shared_files(&self) -> BTreeMap<String, Vec<String>> {
        let mut by_file: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for i in self.instances() {
            by_file.entry(i.file.clone()).or_default().push(i.path.clone());
        }
        by_file.retain(|_, paths| paths.len() > 1);
        by_file
    }

    /// The instances that use `file`.
    pub fn instances_of(&self, file: &str) -> Vec<&SheetInstance> {
        self.instances()
            .into_iter()
            .filter(|i| i.file.eq_ignore_ascii_case(file))
            .collect()
    }

    /// The parent of an instance (none for the root).
    pub fn parent_of(&self, instance: &SheetInstance) -> Option<&SheetInstance> {
        if instance.is_root() {
            return None;
        }
        self.by_ids(&instance.ids[..instance.ids.len() - 1])
    }

    /// The tree as rows, for a tool result.
    pub fn summary(&self) -> Vec<SheetRow> {
        let shared = self.shared_files();
        self.instances()
            .into_iter()
            .map(|i| SheetRow {
                path: i.path.clone(),
                name: i.name.clone(),
                file: i.file.clone(),
                page: i.page.clone(),
                depth: i.ids.len().saturating_sub(1),
                shares_file_with: shared
                    .get(&i.file)
                    .map(|paths| paths.iter().filter(|p| **p != i.path).cloned().collect())
                    .unwrap_or_default(),
            })
            .collect()
    }

    /// The instance a tool's `sheet` argument names: empty or `/` for the root; a path by names
    /// (`/CH1/`, with or without the slashes); or a sheet name that only one instance has. A
    /// uuid path (`/root/sheet`) is accepted too.
    pub fn resolve(&self, sheet: &str) -> Result<&SheetInstance, ToolError> {
        let wanted = sheet.trim();
        if wanted.is_empty() || wanted == "/" {
            return Ok(&self.root);
        }
        let normal = normal_path(wanted);
        let all = self.instances();
        if let Some(i) = all.iter().find(|i| i.path == normal) {
            return Ok(i);
        }
        if let Some(i) = all
            .iter()
            .find(|i| i.uuid_path().eq_ignore_ascii_case(wanted.trim_end_matches('/')))
        {
            return Ok(i);
        }
        let by_name: Vec<&&SheetInstance> = all
            .iter()
            .filter(|i| !i.is_root() && i.name == wanted.trim_matches('/'))
            .collect();
        match by_name.as_slice() {
            [one] => Ok(one),
            [] => Err(ToolError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "no sheet '{sheet}'; the sheets are {}",
                    all.iter().map(|i| i.path.as_str()).collect::<Vec<_>>().join(", ")
                ),
            )),
            many => Err(ToolError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "'{sheet}' names {} sheets; give a path: {}",
                    many.len(),
                    many.iter().map(|i| i.path.as_str()).collect::<Vec<_>>().join(", ")
                ),
            )),
        }
    }
}

/// `CH1`, `/CH1`, `CH1/` → `/CH1/`.
pub fn normal_path(p: &str) -> String {
    let inner = p.trim().trim_matches('/');
    if inner.is_empty() {
        "/".into()
    } else {
        format!("/{inner}/")
    }
}

/// How a label connects: on its own sheet, to the parent through a sheet pin, or everywhere.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelScope {
    #[default]
    Local,
    Hierarchical,
    Global,
}

/// The name KiCad gives a net that is named by a label of `scope` on the sheet at `path` (by
/// names): local and hierarchical names carry the sheet's path (`/CH1/OUT`, `/VIN` on the root),
/// global labels and power symbols do not (`GND`).
pub fn scoped_net_name(scope: LabelScope, path: &str, label: &str) -> String {
    match scope {
        LabelScope::Global => label.to_owned(),
        LabelScope::Local | LabelScope::Hierarchical => format!("{}{label}", normal_path(path)),
    }
}

/// Checks between sheet symbols and their sheets, over the designs of every instance (by path).
/// `SHEET_PIN_UNMATCHED`: a pin with no hierarchical label of its name in the sheet.
/// `HIER_LABEL_UNUSED`: a hierarchical label with no pin on the sheet symbol (on the root, every
/// hierarchical label is unused). `GLOBAL_LABEL_SINGLE`: a global label name used once in the whole
/// project, with no power symbol of that name: it connects to nothing.
pub fn port_findings(tree: &SheetTree, designs: &BTreeMap<String, SchematicDesign>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let warn = |code: &'static str, message: String, objects: Vec<String>| Finding {
        severity: Severity::Warning,
        code,
        message,
        objects,
    };
    // Files are checked once each (every instance of a file has the same labels); sheet symbols
    // once per parent file.
    let mut checked_parent_files = BTreeSet::new();
    for parent in tree.instances() {
        let Some(design) = designs.get(&parent.path) else {
            continue;
        };
        if !checked_parent_files.insert(parent.file.to_ascii_lowercase()) {
            continue;
        }
        for sheet in &design.sheets {
            let child = parent
                .children
                .iter()
                .find(|c| c.ids.last().map(String::as_str) == Some(sheet.id.as_str()));
            let Some(child_design) = child.and_then(|c| designs.get(&c.path)) else {
                continue;
            };
            let labels: BTreeSet<&str> = child_design.hier_labels.iter().map(|l| l.text.as_str()).collect();
            let pins: BTreeSet<&str> = sheet.pins.iter().map(|p| p.name.as_str()).collect();
            for pin in pins.difference(&labels) {
                findings.push(warn(
                    "SHEET_PIN_UNMATCHED",
                    format!(
                        "sheet '{}' has a pin {pin} but {} has no hierarchical label {pin}",
                        sheet.name, sheet.file
                    ),
                    vec![format!("{}{}", child.map(|c| c.path.as_str()).unwrap_or(""), pin)],
                ));
            }
            for label in labels.difference(&pins) {
                findings.push(warn(
                    "HIER_LABEL_UNUSED",
                    format!(
                        "{} has a hierarchical label {label} but sheet '{}' has no pin {label}",
                        sheet.file, sheet.name
                    ),
                    vec![format!("{}{}", child.map(|c| c.path.as_str()).unwrap_or(""), label)],
                ));
            }
        }
    }
    if let Some(root) = designs.get("/") {
        for l in &root.hier_labels {
            findings.push(warn(
                "HIER_LABEL_UNUSED",
                format!(
                    "the root sheet has a hierarchical label {}; it has no parent to connect to",
                    l.text
                ),
                vec![format!("/{}", l.text)],
            ));
        }
    }
    // Global labels: counted once per file, power symbols by value.
    let mut seen_files = BTreeSet::new();
    let mut globals: BTreeMap<&str, usize> = BTreeMap::new();
    let mut power: BTreeSet<&str> = BTreeSet::new();
    for i in tree.instances() {
        let Some(d) = designs.get(&i.path) else { continue };
        if !seen_files.insert(i.file.to_ascii_lowercase()) {
            continue;
        }
        for g in &d.global_labels {
            *globals.entry(g.text.as_str()).or_default() += 1;
        }
        for s in d.symbols.iter().filter(|s| s.reference.starts_with('#')) {
            power.insert(s.value.as_str());
        }
    }
    for (name, n) in globals {
        if n == 1 && !power.contains(name) {
            findings.push(warn(
                "GLOBAL_LABEL_SINGLE",
                format!("the global label {name} appears once in the whole project, so it connects to nothing"),
                vec![name.to_owned()],
            ));
        }
    }
    findings
}

/// Marks a net name that is not this sheet's own in a [`sheet_view`]: no label text can start
/// with it, so a label planned on the sheet never collides with a net of another sheet.
const ELSEWHERE: char = '\u{1}';

/// The project's nets as one sheet instance sees them (Phase 17.3), for the planners that name
/// nets with labels: a net named on this sheet (`/CH1/IN` seen from `/CH1/`) by its bare name
/// (`IN`), a global or power net (`GND`) as it is, and a net named on another sheet by a name no
/// label can take. Returns the view and, for each view name, KiCad's name (without the leading
/// `/`, as the plans' expected nets give them).
pub fn sheet_view(
    nets: &[crate::schematic::NetInfo],
    sheet_path: &str,
) -> (Vec<crate::schematic::NetInfo>, BTreeMap<String, String>) {
    let own = normal_path(sheet_path);
    let mut back = BTreeMap::new();
    let view = nets
        .iter()
        .map(|n| {
            let name = if own == "/" || !n.name.starts_with('/') {
                n.name.clone()
            } else if let Some(rest) = n.name.strip_prefix(&own) {
                format!("/{rest}")
            } else {
                format!("{ELSEWHERE}{}", n.name)
            };
            back.insert(
                name.trim_start_matches('/').to_owned(),
                n.name.trim_start_matches('/').to_owned(),
            );
            crate::schematic::NetInfo { name, ..n.clone() }
        })
        .collect();
    (view, back)
}

/// [`sheet_view`] with the sheet's own power symbols on the nets, and with every net a hierarchical label of this sheet names called by the label's
/// text instead of the parent's name (Phase 27.2), so a redraw can put the label back on its net.
pub fn port_view(
    design: &crate::schematic::SchematicDesign,
    library: &BTreeMap<crate::ids::LibraryId, crate::plan::LibrarySymbol>,
    nets: &[crate::schematic::NetInfo],
    sheet_path: &str,
) -> (Vec<crate::schematic::NetInfo>, BTreeMap<String, String>) {
    let (mut view, mut back) = sheet_view(nets, sheet_path);
    crate::connectivity::own_power_pins(design, library, &mut view);
    for label in &design.hier_labels {
        let wanted = format!("/{}", label.text);
        if view.iter().any(|n| n.name.trim_start_matches('/') == label.text) {
            continue;
        }
        let Some(old) = crate::connectivity::net_at(design, library, &view, label.position).map(|n| n.name.clone())
        else {
            continue;
        };
        // Only a name this sheet did not give is replaced: the first of two labels wins.
        if !old.starts_with(ELSEWHERE) {
            continue;
        }
        if let Some(kicad) = back.get(old.as_str()).cloned() {
            back.insert(label.text.clone(), kicad);
        }
        if let Some(net) = view.iter_mut().find(|n| n.name == old) {
            net.name = wanted;
        }
    }
    // Flags that only a hierarchical label's name connects.
    crate::connectivity::attach_power_pins(design, library, &mut view);
    (view, back)
}

/// What a plan on one sheet instance needs to know about the rest of the project (Phase 17.3).
#[derive(Debug, Clone, Default)]
pub struct SheetContext {
    /// The instance the plan is made on.
    pub target: Option<SheetInstance>,
    /// The references of the target instance's parts.
    pub target_refs: BTreeSet<String>,
    /// Other instances of the same file, each with the reference every part has there, by its
    /// reference in the target.
    pub others: Vec<(SheetInstance, BTreeMap<String, String>)>,
    /// For each instance of the file (by path): its sheet symbol's pins, each with the pins of the
    /// parent's net the sheet pin is wired to (none when nothing is wired to it).
    pub ports: BTreeMap<String, BTreeMap<String, Option<BTreeSet<String>>>>,
}

/// Finishes a circuit plan made for a sheet (Phase 17.5): nets the spec marks as ports get a
/// hierarchical or global label (the label the layout put on the net becomes it, or one is put on
/// one of the net's pins), and on a sub-sheet the expected names carry the sheet's path, except
/// for nets named by power symbols and global labels, and hierarchical ones, which the parent
/// names.
pub fn finish_circuit_plan(
    plan: &mut crate::plan::OperationPlan,
    spec: &crate::circuit::CircuitSpec,
    library: &BTreeMap<crate::ids::LibraryId, crate::plan::LibrarySymbol>,
    target: Option<&SheetInstance>,
) {
    use crate::plan::Operation;
    let ports: BTreeMap<&str, crate::circuit::PortSpec> = spec
        .nets
        .iter()
        .filter_map(|n| Some((n.name.as_str(), n.port?)))
        .filter(|(_, p)| p.kind != LabelScope::Local)
        .collect();
    let mut done: BTreeSet<String> = BTreeSet::new();
    for op in &mut plan.operations {
        if let Operation::AddLabel {
            net,
            position,
            direction,
        } = op
        {
            if let Some(p) = ports.get(net.as_str()) {
                if done.insert(net.clone()) {
                    *op = Operation::AddPortLabel {
                        net: net.clone(),
                        position: *position,
                        direction: *direction,
                        scope: p.kind,
                        shape: p.shape,
                    };
                }
            }
        }
    }
    for (name, p) in &ports {
        if done.contains(*name) {
            continue;
        }
        let Some(net) = spec.nets.iter().find(|n| n.name == *name) else {
            continue;
        };
        let spot = net.pins.iter().find_map(|pin| {
            let reference = plan.references.get(&pin.component_id)?;
            plan.operations.iter().find_map(|op| match op {
                Operation::PlaceSymbol {
                    reference: r,
                    library_id,
                    position,
                    orientation,
                    ..
                } if r == reference => {
                    let lp = library
                        .get(library_id)?
                        .pins
                        .iter()
                        .find(|q| q.number == pin.pin_number)?;
                    Some((
                        *position + orientation.apply(lp.local)?,
                        lp.outward.transformed(*orientation),
                    ))
                }
                _ => None,
            })
        });
        match spot {
            Some((at, outward)) => plan.operations.push(Operation::AddPortLabel {
                net: (*name).to_owned(),
                position: at,
                direction: outward,
                scope: p.kind,
                shape: p.shape,
            }),
            None => plan.findings.push(Finding {
                severity: Severity::Error,
                code: "PORT_NOT_PLACED",
                message: format!("the port {name} has no part pin to put its label on"),
                objects: vec![(*name).to_owned()],
            }),
        }
    }
    // Nets named everywhere (power symbols, global labels) join the same names on other sheets.
    let powered: BTreeSet<String> = plan
        .operations
        .iter()
        .filter_map(|op| match op {
            Operation::PlacePowerSymbol { net, .. } => Some(net.clone()),
            _ => None,
        })
        .collect();
    for e in &mut plan.expected_nets {
        if powered.contains(&e.name) || ports.get(e.name.as_str()).is_some_and(|p| p.kind == LabelScope::Global) {
            e.at_least = true;
        }
    }
    let Some(target) = target.filter(|t| !t.is_root()) else {
        if ports.values().any(|p| p.kind == LabelScope::Hierarchical) {
            plan.findings.push(Finding {
                severity: Severity::Error,
                code: "HIER_LABEL_ON_ROOT",
                message: "a hierarchical port on the root sheet connects to nothing; plan the circuit on a sub-sheet (sheet), or make it global".into(),
                objects: vec![],
            });
        }
        return;
    };
    for e in &mut plan.expected_nets {
        if powered.contains(&e.name) || e.name.starts_with("Net-(") {
            continue;
        }
        match ports.get(e.name.as_str()).map(|p| p.kind) {
            Some(LabelScope::Global) => {}
            Some(LabelScope::Hierarchical) => {
                e.name = scoped_net_name(LabelScope::Local, &target.path, &e.name)
                    .trim_start_matches('/')
                    .to_owned();
                e.name_open = true;
            }
            _ => {
                e.name = scoped_net_name(LabelScope::Local, &target.path, &e.name)
                    .trim_start_matches('/')
                    .to_owned()
            }
        }
    }
    let mut t = target.clone();
    t.children.clear();
    plan.target_sheet = Some(t);
}

/// Turns the expected nets of a label plan made on a [`sheet_view`] into KiCad's names and
/// connections across the hierarchy (Phase 17.3): names back as KiCad gives them; a local label on
/// a sub-sheet names the net with the sheet's path (`CH1/IN`); in a file several instances use,
/// the same change is made in every instance (the label is in the file); a global label joins
/// every instance's net into one; a hierarchical label joins each instance's net to the parent's
/// net at the sheet pin of that name, whose name the parent decides. Refuses a hierarchical label
/// on the root sheet.
pub fn scope_plan(
    plan: &mut crate::plan::OperationPlan,
    view_before: &[crate::schematic::NetInfo],
    back: &BTreeMap<String, String>,
    ctx: &SheetContext,
) {
    use crate::plan::{ExpectedNet, Operation};
    let scope_of = |text: &str| {
        plan.operations.iter().find_map(|op| match op {
            Operation::AddLabel { net, .. } if net == text => Some(LabelScope::Local),
            Operation::AddPortLabel { net, scope, .. } if net == text => Some(*scope),
            _ => None,
        })
    };
    let target_path = ctx
        .target
        .as_ref()
        .map(|t| t.path.clone())
        .unwrap_or_else(|| "/".into());
    if target_path == "/"
        && plan.operations.iter().any(|op| {
            matches!(
                op,
                Operation::AddPortLabel {
                    scope: LabelScope::Hierarchical,
                    ..
                }
            )
        })
    {
        plan.findings.push(Finding {
            severity: Severity::Error,
            code: "HIER_LABEL_ON_ROOT",
            message: "a hierarchical label on the root sheet connects to nothing: it has no sheet symbol above it; \
                          use a global label, or put it in a sub-sheet (sheet)"
                .into(),
            objects: vec![],
        });
    }
    let before: BTreeMap<String, BTreeSet<String>> = crate::edits::expected_from(view_before)
        .into_iter()
        .map(|e| (e.name, e.pins))
        .collect();
    let mut nets: Vec<ExpectedNet> = std::mem::take(&mut plan.expected_nets);
    // What changed on the target sheet, before KiCad's names come back.
    let mut changes: Vec<(usize, Option<LabelScope>)> = Vec::new();
    for (i, e) in nets.iter().enumerate() {
        let unchanged = before.get(&e.name).is_some_and(|pins| *pins == e.pins) && !e.name_open;
        if !unchanged {
            changes.push((i, scope_of(&e.name)));
        }
    }
    let scoped = |path: &str, text: &str| {
        scoped_net_name(LabelScope::Local, path, text)
            .trim_start_matches('/')
            .to_owned()
    };
    // Names back to KiCad's, then the target's changed nets named by their scope.
    let texts: Vec<String> = nets.iter().map(|e| e.name.clone()).collect();
    for e in nets.iter_mut() {
        if let Some(kicad) = back.get(&e.name) {
            e.name = kicad.clone();
        }
    }
    for (i, scope) in &changes {
        match scope {
            Some(LabelScope::Local) if target_path != "/" => nets[*i].name = scoped(&target_path, &texts[*i]),
            Some(LabelScope::Global) => nets[*i].name = texts[*i].clone(),
            Some(LabelScope::Hierarchical) => {
                nets[*i].name = scoped(&target_path, &texts[*i]);
                nets[*i].name_open = true;
            }
            _ => {}
        }
    }
    let merge = |nets: &mut Vec<ExpectedNet>, into: usize, from: usize| -> usize {
        if into == from {
            return into;
        }
        let pins = nets[from].pins.clone();
        nets[into].pins.extend(pins);
        nets[into].name_open |= nets[from].name_open;
        nets.remove(from);
        if from < into {
            into - 1
        } else {
            into
        }
    };
    let find = |nets: &[ExpectedNet], pins: &BTreeSet<String>| {
        nets.iter().position(|e| e.pins.iter().any(|p| pins.contains(p)))
    };
    let in_target = |p: &String| p.split('.').next().is_some_and(|r| ctx.target_refs.contains(r));
    // The changed nets, by a pin of the target sheet each one keeps (indexes move as nets merge).
    let mut work: Vec<(BTreeSet<String>, Option<LabelScope>, String)> = changes
        .iter()
        .map(|(i, scope)| {
            (
                nets[*i].pins.iter().filter(|p| in_target(p)).cloned().collect(),
                *scope,
                texts[*i].clone(),
            )
        })
        .collect();
    work.retain(|(pins, _, _)| !pins.is_empty());
    for (target_pins, scope, text) in &work {
        let Some(mut here) = find(&nets, target_pins) else {
            continue;
        };
        // The hierarchical label of the target instance meets its sheet pin.
        if *scope == Some(LabelScope::Hierarchical) {
            if let Some(Some(parent_pins)) = ctx.ports.get(&target_path).and_then(|p| p.get(text)) {
                if let Some(parent) = find(&nets, parent_pins) {
                    here = merge(&mut nets, parent, here);
                }
            }
        }
        for (other, map) in &ctx.others {
            let mapped: BTreeSet<String> = target_pins
                .iter()
                .filter_map(|p| {
                    let (r, pin) = p.split_once('.')?;
                    Some(format!("{}.{pin}", map.get(r)?))
                })
                .collect();
            // Every net of the other instance that the same change touches becomes one.
            let mut there: Option<usize> = None;
            while let Some(i) = nets
                .iter()
                .enumerate()
                .position(|(k, e)| Some(k) != there && e.pins.iter().any(|p| mapped.contains(p)))
            {
                there = Some(match there {
                    None => i,
                    Some(t) => merge(&mut nets, t, i),
                });
            }
            let Some(mut there) = there else { continue };
            match scope {
                Some(LabelScope::Local) => {
                    nets[there].name = scoped(&other.path, text);
                }
                Some(LabelScope::Global) => {
                    here = find(&nets, target_pins).unwrap_or(here);
                    let _ = merge(&mut nets, here, there);
                }
                Some(LabelScope::Hierarchical) => {
                    nets[there].name = scoped(&other.path, text);
                    nets[there].name_open = true;
                    if let Some(Some(parent_pins)) = ctx.ports.get(&other.path).and_then(|p| p.get(text)) {
                        if let Some(parent) = find(&nets, parent_pins) {
                            there = merge(&mut nets, parent, there);
                            nets[there].name_open = true;
                        }
                    }
                }
                None => nets[there].name_open = true,
            }
            here = find(&nets, target_pins).unwrap_or(here);
        }
    }
    plan.expected_nets = nets;
    plan.target_sheet = ctx.target.clone().map(|mut t| {
        t.children.clear();
        t
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Dir, Nm, Point};
    use crate::schematic::{DesignPortLabel, DesignSheet, DesignSheetPin, LabelShape, SheetSide};

    fn inst(path: &str, ids: &[&str], name: &str, file: &str, children: Vec<SheetInstance>) -> SheetInstance {
        SheetInstance {
            path: path.into(),
            ids: ids.iter().map(|s| s.to_string()).collect(),
            name: name.into(),
            file: file.into(),
            page: "1".into(),
            children,
        }
    }

    fn mixer() -> SheetTree {
        SheetTree {
            root: inst(
                "/",
                &["r"],
                "mixer",
                "mixer.kicad_sch",
                vec![
                    inst("/CH1/", &["r", "a"], "CH1", "channel.kicad_sch", vec![]),
                    inst("/CH2/", &["r", "b"], "CH2", "channel.kicad_sch", vec![]),
                    inst(
                        "/Power/",
                        &["r", "p"],
                        "Power",
                        "power.kicad_sch",
                        vec![inst("/Power/Reg/", &["r", "p", "q"], "Reg", "reg.kicad_sch", vec![])],
                    ),
                ],
            ),
        }
    }

    #[test]
    fn sheets_are_found_by_path_name_or_uuids() {
        let t = mixer();
        assert_eq!(t.resolve("").unwrap().path, "/");
        assert_eq!(t.resolve("/").unwrap().path, "/");
        assert_eq!(t.resolve("/CH1/").unwrap().path, "/CH1/");
        assert_eq!(t.resolve("CH2").unwrap().path, "/CH2/");
        assert_eq!(t.resolve("Power/Reg").unwrap().path, "/Power/Reg/");
        assert_eq!(t.resolve("Reg").unwrap().path, "/Power/Reg/");
        assert_eq!(t.resolve("/r/p/q").unwrap().path, "/Power/Reg/");
        let e = t.resolve("CH3").unwrap_err();
        assert!(e.message.contains("/CH1/, /CH2/"), "{}", e.message);
    }

    #[test]
    fn a_name_two_sheets_share_needs_a_path() {
        let mut t = mixer();
        t.root.children[0].children = vec![inst("/CH1/Reg/", &["r", "a", "x"], "Reg", "reg.kicad_sch", vec![])];
        let e = t.resolve("Reg").unwrap_err();
        assert!(e.message.contains("2 sheets"), "{}", e.message);
        assert_eq!(t.resolve("/CH1/Reg/").unwrap().ids, ["r", "a", "x"]);
        // A path wins over a name.
        t.root.children[2].children[0].name = "CH1".into();
        assert_eq!(t.resolve("CH1").unwrap().ids, ["r", "a"]);
    }

    #[test]
    fn shared_files_and_parents() {
        let t = mixer();
        assert_eq!(
            t.shared_files(),
            BTreeMap::from([(
                "channel.kicad_sch".to_owned(),
                vec!["/CH1/".to_owned(), "/CH2/".to_owned()]
            )])
        );
        let reg = t.resolve("Reg").unwrap();
        assert_eq!(t.parent_of(reg).unwrap().path, "/Power/");
        assert_eq!(reg.uuid_path(), "/r/p/q");
        let rows = t.summary();
        assert_eq!(rows[1].shares_file_with, ["/CH2/"]);
        assert_eq!(rows[4].depth, 2);
        assert_eq!(t.instances_of("CHANNEL.kicad_sch").len(), 2);
    }

    #[test]
    fn net_names_follow_kicad() {
        assert_eq!(scoped_net_name(LabelScope::Local, "/", "VIN"), "/VIN");
        assert_eq!(scoped_net_name(LabelScope::Local, "/CH1/", "OUT"), "/CH1/OUT");
        assert_eq!(scoped_net_name(LabelScope::Hierarchical, "CH1", "OUT"), "/CH1/OUT");
        assert_eq!(scoped_net_name(LabelScope::Global, "/CH1/", "GND"), "GND");
    }

    fn port(text: &str) -> DesignPortLabel {
        DesignPortLabel {
            id: format!("l-{text}"),
            text: text.into(),
            position: Point::new(Nm(0), Nm(0)),
            direction: Dir::Right,
            shape: LabelShape::Input,
        }
    }

    #[test]
    fn pins_and_labels_are_matched_once_per_file() {
        let t = mixer();
        let pin = |name: &str| DesignSheetPin {
            id: format!("p-{name}"),
            name: name.into(),
            position: Point::new(Nm(0), Nm(0)),
            side: SheetSide::Left,
            shape: LabelShape::Input,
        };
        let sheet = |id: &str, name: &str, file: &str, pins: Vec<DesignSheetPin>| DesignSheet {
            id: id.into(),
            name: name.into(),
            file: file.into(),
            position: Point::new(Nm(0), Nm(0)),
            size: Point::new(Nm(10_000_000), Nm(10_000_000)),
            page: String::new(),
            pins,
        };
        let root = SchematicDesign {
            sheets: vec![
                sheet("a", "CH1", "channel.kicad_sch", vec![pin("IN"), pin("OUT")]),
                sheet("b", "CH2", "channel.kicad_sch", vec![pin("IN"), pin("OUT")]),
                sheet("p", "Power", "power.kicad_sch", vec![]),
            ],
            global_labels: vec![port("SDA"), port("SCL")],
            ..Default::default()
        };
        let channel = SchematicDesign {
            hier_labels: vec![port("OUT"), port("GAIN")],
            global_labels: vec![port("SDA")],
            ..Default::default()
        };
        let designs = BTreeMap::from([
            ("/".to_owned(), root),
            ("/CH1/".to_owned(), channel.clone()),
            ("/CH2/".to_owned(), channel),
            ("/Power/".to_owned(), SchematicDesign::default()),
        ]);
        let f = port_findings(&t, &designs);
        let codes: Vec<(&str, &str)> = f.iter().map(|f| (f.code, f.objects[0].as_str())).collect();
        // CH1 and CH2 both use channel.kicad_sch and sit on one parent file: each problem is
        // reported for both sheet symbols (they are two symbols), but SDA is counted once per file.
        assert!(codes.contains(&("SHEET_PIN_UNMATCHED", "/CH1/IN")), "{codes:?}");
        assert!(codes.contains(&("HIER_LABEL_UNUSED", "/CH1/GAIN")), "{codes:?}");
        assert!(codes.contains(&("SHEET_PIN_UNMATCHED", "/CH2/IN")), "{codes:?}");
        assert!(codes.contains(&("GLOBAL_LABEL_SINGLE", "SCL")), "{codes:?}");
        assert!(!codes.iter().any(|c| c.1 == "SDA"), "{codes:?}");
    }
}
