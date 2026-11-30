// SPDX-License-Identifier: GPL-3.0-or-later
//! Sheet symbols in a plan (Phase 17.4): adding a sub-sheet (a new file or another instance of one
//! that exists), its pins, moving, resizing, renaming, and removing it, syncing its pins with the
//! hierarchical labels inside, and connecting a pin to a net on the parent sheet.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::geometry::{Dir, Nm, Point, GRID};
use crate::hierarchy::{SheetInstance, SheetTree};
use crate::plan::{Operation, OperationPlan};
use crate::schematic::{DesignSheet, LabelShape, NetInfo, SchematicDesign, SheetSide};
use crate::validation::{Finding, Severity};

/// The pitch of sheet pins along an edge.
pub const PIN_PITCH: Nm = Nm(2_540_000);

/// A pin to put on a sheet symbol.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NewSheetPin {
    pub name: String,
    pub side: SheetSide,
    pub shape: LabelShape,
    pub position: Point,
}

/// One change to the sheet symbols of the plan's sheet.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "edit", rename_all = "snake_case")]
pub enum SheetEdit {
    /// A new sheet symbol. With `new_file` the file is written first as an empty schematic.
    Add {
        name: String,
        file: String,
        new_file: bool,
        position: Point,
        size: Point,
        page: String,
        pins: Vec<NewSheetPin>,
    },
    AddPin {
        sheet_id: String,
        sheet: String,
        pin: NewSheetPin,
    },
    RemovePin {
        sheet_id: String,
        sheet: String,
        pin_id: String,
        name: String,
    },
    /// The sheet moved (its pins with it) and, when given, resized.
    Move {
        sheet_id: String,
        sheet: String,
        to: Point,
        size: Option<Point>,
    },
    Rename {
        sheet_id: String,
        from: String,
        to: String,
    },
    /// The sheet symbol removed; its file only with `delete_file` (and no other instance uses it).
    Remove {
        sheet_id: String,
        sheet: String,
        file: String,
        delete_file: bool,
    },
}

/// What `sch_sheet_plan` asks for, by sheet name on the plan's sheet.
#[derive(Debug, Clone, Default)]
pub struct SheetRequest {
    pub add: Vec<AddSheet>,
    pub pins: Vec<PinRequest>,
    pub sync: Vec<SyncRequest>,
    pub moves: Vec<MoveRequest>,
    pub rename: Vec<(String, String)>,
    pub remove: Vec<(String, bool)>,
    pub connect: Vec<ConnectRequest>,
}

#[derive(Debug, Clone)]
pub struct AddSheet {
    pub name: String,
    /// Default: the name, made a file name (`Power` → `power.kicad_sch`).
    pub file: Option<String>,
    pub position: Point,
    pub size: Option<Point>,
    pub pins: Vec<(String, Option<SheetSide>, LabelShape)>,
}

#[derive(Debug, Clone)]
pub struct PinRequest {
    pub sheet: String,
    pub add: Vec<(String, Option<SheetSide>, LabelShape)>,
    pub remove: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SyncRequest {
    pub sheet: String,
    /// Also remove pins with no hierarchical label of their name inside.
    pub remove_unmatched: bool,
}

#[derive(Debug, Clone)]
pub struct MoveRequest {
    pub sheet: String,
    pub to: Option<Point>,
    pub size: Option<Point>,
}

/// Connect a sheet pin to a part pin's net on the plan's sheet, with labels.
#[derive(Debug, Clone)]
pub struct ConnectRequest {
    pub sheet: String,
    pub pin: String,
    /// `R1.2`.
    pub to: String,
}

/// What the planner needs about the project: the tree, the sheet the plan is on, its design, and
/// the designs of the instances of each sheet symbol on it.
pub struct SheetPlanInput<'a> {
    pub tree: &'a SheetTree,
    pub parent: &'a SheetInstance,
    pub design: &'a SchematicDesign,
    /// Designs by instance path, for the children of `parent` (their hierarchical labels).
    pub children: &'a BTreeMap<String, SchematicDesign>,
    pub nets: &'a [NetInfo],
    /// Each part pin's position on the parent sheet (`R1.2` → point), for `connect`.
    pub pin_points: &'a BTreeMap<String, (Point, Dir)>,
}

fn error(code: &'static str, message: String) -> Finding {
    Finding {
        severity: Severity::Error,
        code,
        message,
        objects: vec![],
    }
}

fn warn(code: &'static str, message: String) -> Finding {
    Finding {
        severity: Severity::Warning,
        code,
        message,
        objects: vec![],
    }
}

/// `Power supply` → `power_supply.kicad_sch`.
pub fn file_for(name: &str) -> String {
    let mut s: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    format!("{}.kicad_sch", s.trim_matches('_'))
}

/// The default side of a pin by its shape: inputs on the left, outputs on the right.
pub fn side_for(shape: LabelShape) -> SheetSide {
    match shape {
        LabelShape::Output => SheetSide::Right,
        _ => SheetSide::Left,
    }
}

/// Where the `k`th pin of a side goes (from the top or the left).
fn pin_point(at: Point, size: Point, side: SheetSide, k: usize) -> Point {
    let step = PIN_PITCH.0 * (k as i64 + 1);
    match side {
        SheetSide::Left => Point::new(at.x, Nm(at.y.0 + step)),
        SheetSide::Right => Point::new(Nm(at.x.0 + size.x.0), Nm(at.y.0 + step)),
        SheetSide::Top => Point::new(Nm(at.x.0 + step), at.y),
        SheetSide::Bottom => Point::new(Nm(at.x.0 + step), Nm(at.y.0 + size.y.0)),
    }
}

/// The size a sheet needs for its pins, at least `wanted`.
fn grown(wanted: Point, pins: &[(SheetSide, usize)]) -> Point {
    let count = |s: SheetSide| pins.iter().filter(|p| p.0 == s).map(|p| p.1).max().map_or(0, |m| m + 1);
    let tall = (count(SheetSide::Left).max(count(SheetSide::Right)) as i64 + 1) * PIN_PITCH.0;
    let wide = (count(SheetSide::Top).max(count(SheetSide::Bottom)) as i64 + 1) * PIN_PITCH.0;
    Point::new(Nm(wanted.x.0.max(wide)), Nm(wanted.y.0.max(tall)))
}

/// Pins placed along a sheet's edges after the ones it has.
fn place_pins(
    sheet_at: Point,
    size: Point,
    existing: &[(SheetSide, Point)],
    wanted: &[(String, Option<SheetSide>, LabelShape)],
) -> (Vec<NewSheetPin>, Point) {
    let mut used: BTreeMap<u8, BTreeSet<i64>> = BTreeMap::new();
    let key = |s: SheetSide| match s {
        SheetSide::Left => 0u8,
        SheetSide::Right => 1,
        SheetSide::Top => 2,
        SheetSide::Bottom => 3,
    };
    for (side, p) in existing {
        let along = match side {
            SheetSide::Left | SheetSide::Right => p.y.0 - sheet_at.y.0,
            _ => p.x.0 - sheet_at.x.0,
        };
        used.entry(key(*side)).or_default().insert(along / PIN_PITCH.0 - 1);
    }
    let mut out = Vec::new();
    let mut slots = Vec::new();
    for (name, side, shape) in wanted {
        let side = side.unwrap_or_else(|| side_for(*shape));
        let taken = used.entry(key(side)).or_default();
        let k = (0..).find(|k| !taken.contains(k)).expect("unbounded");
        taken.insert(k);
        slots.push((side, k as usize));
        out.push(NewSheetPin {
            name: name.clone(),
            side,
            shape: *shape,
            position: Point::default(),
        });
    }
    for (side, p) in existing {
        let along = match side {
            SheetSide::Left | SheetSide::Right => p.y.0 - sheet_at.y.0,
            _ => p.x.0 - sheet_at.x.0,
        };
        slots.push((*side, (along / PIN_PITCH.0 - 1).max(0) as usize));
    }
    let size = grown(size, &slots);
    for (pin, (side, k)) in out.iter_mut().zip(&slots) {
        pin.position = pin_point(sheet_at, size, *side, *k);
    }
    (out, size)
}

/// What differs between the sheet edits and the sheet as read back (empty when all is there).
pub fn check_sheets(edits: &[SheetEdit], design: &SchematicDesign) -> Vec<String> {
    let mut problems = Vec::new();
    let by_name = |n: &str| design.sheets.iter().find(|s| s.name == n);
    for e in edits {
        match e {
            SheetEdit::Add { name, file, pins, .. } => match by_name(name) {
                None => problems.push(format!("sheet '{name}' is not on the sheet")),
                Some(s) => {
                    if !s.file.eq_ignore_ascii_case(file) {
                        problems.push(format!("sheet '{name}' uses {} instead of {file}", s.file));
                    }
                    for p in pins {
                        if !s.pins.iter().any(|q| q.name == p.name) {
                            problems.push(format!("sheet '{name}' has no pin {}", p.name));
                        }
                    }
                }
            },
            SheetEdit::AddPin { sheet, pin, .. } => {
                if !by_name(sheet).is_some_and(|s| s.pins.iter().any(|q| q.name == pin.name)) {
                    problems.push(format!("sheet '{sheet}' has no pin {}", pin.name));
                }
            }
            SheetEdit::RemovePin { sheet, name, .. } => {
                if by_name(sheet).is_some_and(|s| s.pins.iter().any(|q| q.name == *name)) {
                    problems.push(format!("sheet '{sheet}' still has the pin {name}"));
                }
            }
            SheetEdit::Move {
                sheet_id,
                sheet,
                to,
                size,
            } => match design.sheets.iter().find(|s| s.id.eq_ignore_ascii_case(sheet_id)) {
                Some(s) if s.position != *to || size.is_some_and(|z| z != s.size) => {
                    problems.push(format!("sheet '{sheet}' is at {:?} size {:?}", s.position, s.size))
                }
                None => problems.push(format!("sheet '{sheet}' is not on the sheet")),
                _ => {}
            },
            SheetEdit::Rename { from, to, .. } => {
                if by_name(to).is_none() || by_name(from).is_some() {
                    problems.push(format!("sheet '{from}' was not renamed to '{to}'"));
                }
            }
            SheetEdit::Remove { sheet_id, sheet, .. } => {
                if design.sheets.iter().any(|s| s.id.eq_ignore_ascii_case(sheet_id)) {
                    problems.push(format!("sheet '{sheet}' is still there"));
                }
            }
        }
    }
    problems
}

/// Plans the sheet edits on `input.parent`. Labels for `connect` go into the plan's operations,
/// and the expected nets cover the sheets' ports.
pub fn plan_sheets(input: &SheetPlanInput, request: &SheetRequest) -> OperationPlan {
    let mut plan = OperationPlan {
        circuit: "sheets".into(),
        ..Default::default()
    };
    let mut findings = Vec::new();
    let mut edits = Vec::new();
    let design = input.design;
    let find = |name: &str| design.sheets.iter().find(|s| s.name == name);
    let child_of = |s: &DesignSheet| {
        input
            .parent
            .children
            .iter()
            .find(|c| c.ids.last().is_some_and(|id| id.eq_ignore_ascii_case(&s.id)))
    };
    let labels_in = |s: &DesignSheet| -> Vec<(String, LabelShape)> {
        child_of(s)
            .and_then(|c| input.children.get(&c.path))
            .map(|d| {
                let mut seen = BTreeSet::new();
                d.hier_labels
                    .iter()
                    .filter(|l| seen.insert(l.text.clone()))
                    .map(|l| (l.text.clone(), l.shape))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut names: BTreeSet<String> = design.sheets.iter().map(|s| s.name.clone()).collect();
    let files_in_use: BTreeSet<String> = input
        .tree
        .instances()
        .iter()
        .map(|i| i.file.to_ascii_lowercase())
        .collect();

    for add in &request.add {
        if add.name.trim().is_empty() || add.name.contains('/') {
            findings.push(error(
                "SHEET_BAD_NAME",
                format!("'{}' cannot name a sheet (empty, or has a /)", add.name),
            ));
            continue;
        }
        if !names.insert(add.name.clone()) {
            findings.push(error(
                "SHEET_NAME_TAKEN",
                format!("this sheet already has a sheet called '{}'", add.name),
            ));
            continue;
        }
        let file = add.file.clone().unwrap_or_else(|| file_for(&add.name));
        if !file.ends_with(".kicad_sch") || file.contains("..") {
            findings.push(error(
                "SHEET_BAD_FILE",
                format!("'{file}' is not a schematic file in the project"),
            ));
            continue;
        }
        if file.eq_ignore_ascii_case(&input.tree.root.file) {
            findings.push(error(
                "SHEET_IS_ROOT",
                "a sheet cannot use the root schematic file".into(),
            ));
            continue;
        }
        let new_file = !files_in_use.contains(&file.to_ascii_lowercase());
        // A sheet cannot contain itself.
        let mut up = Some(input.parent);
        while let Some(i) = up {
            if i.file.eq_ignore_ascii_case(&file) {
                findings.push(error(
                    "SHEET_LOOP",
                    format!("{file} is this sheet or one above it; a sheet cannot contain itself"),
                ));
                break;
            }
            up = input.tree.parent_of(i);
        }
        let at = add.position.snap(GRID);
        let size = add
            .size
            .unwrap_or(Point::new(Nm(25_400_000), Nm(12_700_000)))
            .snap(GRID);
        let (pins, size) = place_pins(at, size, &[], &add.pins);
        if !new_file {
            findings.push(warn(
                "SHEET_SHARES_FILE",
                format!(
                    "'{}' uses {file}, which another sheet already uses: they share the drawing, and each instance gets its own references",
                    add.name
                ),
            ));
        }
        let page =
            (input.tree.instances().len() + 1 + edits.iter().filter(|e| matches!(e, SheetEdit::Add { .. })).count())
                .to_string();
        edits.push(SheetEdit::Add {
            name: add.name.clone(),
            file,
            new_file,
            position: at,
            size,
            page,
            pins,
        });
    }

    let mut pin_adds: BTreeMap<String, Vec<(String, Option<SheetSide>, LabelShape)>> = BTreeMap::new();
    let mut pin_removes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for p in &request.pins {
        pin_adds
            .entry(p.sheet.clone())
            .or_default()
            .extend(p.add.iter().cloned());
        pin_removes
            .entry(p.sheet.clone())
            .or_default()
            .extend(p.remove.iter().cloned());
    }
    for sync in &request.sync {
        let Some(s) = find(&sync.sheet) else {
            findings.push(error(
                "SHEET_NOT_FOUND",
                format!("there is no sheet '{}' on this sheet", sync.sheet),
            ));
            continue;
        };
        let labels = labels_in(s);
        let have: BTreeSet<&str> = s.pins.iter().map(|p| p.name.as_str()).collect();
        let missing: Vec<_> = labels
            .iter()
            .filter(|(l, _)| !have.contains(l.as_str()))
            .map(|(l, shape)| (l.clone(), None, *shape))
            .collect();
        if sync.remove_unmatched {
            let label_names: BTreeSet<&str> = labels.iter().map(|(l, _)| l.as_str()).collect();
            pin_removes.entry(s.name.clone()).or_default().extend(
                s.pins
                    .iter()
                    .filter(|p| !label_names.contains(p.name.as_str()))
                    .map(|p| p.name.clone()),
            );
        }
        if missing.is_empty() && !sync.remove_unmatched {
            findings.push(warn(
                "SHEET_PINS_IN_SYNC",
                format!("sheet '{}' already has a pin for every label", s.name),
            ));
        }
        pin_adds.entry(s.name.clone()).or_default().extend(missing);
    }
    let sheet_names: BTreeSet<String> = pin_adds.keys().chain(pin_removes.keys()).cloned().collect();
    for name in sheet_names {
        let Some(s) = find(&name) else {
            findings.push(error(
                "SHEET_NOT_FOUND",
                format!("there is no sheet '{name}' on this sheet"),
            ));
            continue;
        };
        let removes = pin_removes.get(&name).cloned().unwrap_or_default();
        for r in &removes {
            match s.pins.iter().find(|p| p.name == *r) {
                Some(p) => edits.push(SheetEdit::RemovePin {
                    sheet_id: s.id.clone(),
                    sheet: s.name.clone(),
                    pin_id: p.id.clone(),
                    name: r.clone(),
                }),
                None => findings.push(error("SHEET_PIN_NOT_FOUND", format!("sheet '{name}' has no pin {r}"))),
            }
        }
        let adds = pin_adds.get(&name).cloned().unwrap_or_default();
        let kept: Vec<_> = s.pins.iter().filter(|p| !removes.contains(&p.name)).collect();
        let mut seen: BTreeSet<String> = kept.iter().map(|p| p.name.clone()).collect();
        let mut wanted = Vec::new();
        for a in adds {
            if !seen.insert(a.0.clone()) {
                findings.push(error(
                    "SHEET_PIN_TAKEN",
                    format!("sheet '{name}' already has a pin {}", a.0),
                ));
                continue;
            }
            wanted.push(a);
        }
        if wanted.is_empty() {
            continue;
        }
        let existing: Vec<(SheetSide, Point)> = kept.iter().map(|p| (p.side, p.position)).collect();
        let (pins, size) = place_pins(s.position, s.size, &existing, &wanted);
        if size != s.size {
            edits.push(SheetEdit::Move {
                sheet_id: s.id.clone(),
                sheet: s.name.clone(),
                to: s.position,
                size: Some(size),
            });
            findings.push(warn(
                "SHEET_GROWN",
                format!(
                    "sheet '{name}' grows to {:.2} x {:.2} mm to fit its pins",
                    size.x.to_mm(),
                    size.y.to_mm()
                ),
            ));
        }
        for pin in pins {
            edits.push(SheetEdit::AddPin {
                sheet_id: s.id.clone(),
                sheet: s.name.clone(),
                pin,
            });
        }
    }

    for m in &request.moves {
        let Some(s) = find(&m.sheet) else {
            findings.push(error(
                "SHEET_NOT_FOUND",
                format!("there is no sheet '{}' on this sheet", m.sheet),
            ));
            continue;
        };
        let to = m.to.map(|p| p.snap(GRID)).unwrap_or(s.position);
        let size = m.size.map(|p| p.snap(GRID));
        if let Some(size) = size {
            let need = grown(
                Point::default(),
                &s.pins
                    .iter()
                    .map(|p| {
                        let along = match p.side {
                            SheetSide::Left | SheetSide::Right => p.position.y.0 - s.position.y.0,
                            _ => p.position.x.0 - s.position.x.0,
                        };
                        (p.side, (along / PIN_PITCH.0 - 1).max(0) as usize)
                    })
                    .collect::<Vec<_>>(),
            );
            if size.x < need.x || size.y < need.y {
                findings.push(error(
                    "SHEET_TOO_SMALL",
                    format!(
                        "sheet '{}' needs at least {:.2} x {:.2} mm for its pins",
                        s.name,
                        need.x.to_mm(),
                        need.y.to_mm()
                    ),
                ));
                continue;
            }
        }
        edits.push(SheetEdit::Move {
            sheet_id: s.id.clone(),
            sheet: s.name.clone(),
            to,
            size,
        });
    }
    for (from, to) in &request.rename {
        let Some(s) = find(from) else {
            findings.push(error(
                "SHEET_NOT_FOUND",
                format!("there is no sheet '{from}' on this sheet"),
            ));
            continue;
        };
        if to.trim().is_empty() || to.contains('/') || !names.insert(to.clone()) {
            findings.push(error(
                "SHEET_NAME_TAKEN",
                format!("'{to}' cannot name the sheet (empty, has a /, or taken)"),
            ));
            continue;
        }
        findings.push(warn(
            "SHEET_RENAMED",
            format!(
                "the sheet's path changes from {}{from}/ to {}{to}/, and so do the names of its local nets",
                input.parent.path, input.parent.path
            ),
        ));
        edits.push(SheetEdit::Rename {
            sheet_id: s.id.clone(),
            from: from.clone(),
            to: to.clone(),
        });
    }
    for (name, delete_file) in &request.remove {
        let Some(s) = find(name) else {
            findings.push(error(
                "SHEET_NOT_FOUND",
                format!("there is no sheet '{name}' on this sheet"),
            ));
            continue;
        };
        let users = input.tree.instances_of(&s.file).len();
        if *delete_file && users > 1 {
            findings.push(error(
                "SHEET_FILE_SHARED",
                format!("{} is used by {users} sheets; it is kept", s.file),
            ));
            continue;
        }
        let parts = child_of(s)
            .and_then(|c| input.children.get(&c.path))
            .map(|d| d.symbols.iter().filter(|p| !p.reference.starts_with('#')).count())
            .unwrap_or(0);
        findings.push(warn(
            "SHEET_REMOVED",
            format!(
                "sheet '{name}' and its {parts} part(s) leave the design{}",
                if *delete_file {
                    "; its file is deleted"
                } else {
                    "; its file stays in the folder"
                }
            ),
        ));
        edits.push(SheetEdit::Remove {
            sheet_id: s.id.clone(),
            sheet: s.name.clone(),
            file: s.file.clone(),
            delete_file: *delete_file,
        });
    }

    // Expected nets: everything as it is, except what the edits change.
    plan.expected_nets = crate::edits::expected_from(input.nets);
    let removed_sheets: BTreeSet<&str> = edits
        .iter()
        .filter_map(|e| match e {
            SheetEdit::Remove { sheet_id, .. } => Some(sheet_id.as_str()),
            _ => None,
        })
        .collect();
    let removed_pins: BTreeSet<(&str, &str)> = edits
        .iter()
        .filter_map(|e| match e {
            SheetEdit::RemovePin { sheet_id, name, .. } => Some((sheet_id.as_str(), name.as_str())),
            _ => None,
        })
        .collect();
    if !removed_sheets.is_empty()
        || !removed_pins.is_empty()
        || edits
            .iter()
            .any(|e| matches!(e, SheetEdit::Rename { .. } | SheetEdit::AddPin { .. }))
    {
        // Pins of removed sheets leave; nets that ran through a removed or added pin, or a
        // renamed sheet, may split or take other names, so only their parts outside are checked.
        let mut gone: BTreeSet<String> = BTreeSet::new();
        for s in design.sheets.iter().filter(|s| removed_sheets.contains(s.id.as_str())) {
            if let Some(c) = child_of(s) {
                for i in input.tree.instances().iter().filter(|i| i.path.starts_with(&c.path)) {
                    if let Some(d) = input.children.get(&i.path) {
                        gone.extend(d.symbols.iter().map(|p| p.reference.clone()));
                    }
                }
            }
        }
        plan.expected_nets.retain_mut(|e| {
            e.pins
                .retain(|p| !gone.contains(p.split('.').next().unwrap_or_default()));
            e.name_open = true;
            !e.pins.is_empty()
        });
        if !removed_pins.is_empty() || !removed_sheets.is_empty() {
            // A net may split where a pin went: check no merge only.
            plan.expected_nets.clear();
            findings.push(warn(
                "SHEET_NETS_NOT_CHECKED",
                "removing sheets or pins can split nets; the read-back checks the sheets, not each net".into(),
            ));
        }
    }

    // Connect: a label at the sheet pin and, for an unnamed net, the same label at the part pin.
    for c in &request.connect {
        let pin = edits
            .iter()
            .find_map(|e| match e {
                SheetEdit::Add { name, pins, .. } if *name == c.sheet => {
                    pins.iter().find(|p| p.name == c.pin).map(|p| (p.position, p.side))
                }
                SheetEdit::AddPin { sheet, pin, .. } if *sheet == c.sheet && pin.name == c.pin => {
                    Some((pin.position, pin.side))
                }
                _ => None,
            })
            .or_else(|| {
                find(&c.sheet)
                    .and_then(|s| s.pins.iter().find(|p| p.name == c.pin))
                    .map(|p| (p.position, p.side))
            });
        let Some((pin_at, side)) = pin else {
            findings.push(error(
                "SHEET_PIN_NOT_FOUND",
                format!("sheet '{}' has no pin {}", c.sheet, c.pin),
            ));
            continue;
        };
        let Some(&(part_at, part_dir)) = input.pin_points.get(&c.to) else {
            findings.push(error(
                "CONNECT_UNKNOWN_PIN",
                format!("there is no pin {} on this sheet", c.to),
            ));
            continue;
        };
        let net = input
            .nets
            .iter()
            .find(|n| n.pins.iter().any(|p| format!("{}.{}", p.reference, p.pin) == c.to));
        let named = net
            .map(|n| n.name.clone())
            .filter(|n| !n.starts_with("Net-(") && !n.starts_with("unconnected-"));
        let own = crate::hierarchy::normal_path(&input.parent.path);
        let text = match &named {
            Some(n) if n.starts_with(&own) => n[own.len()..].to_owned(),
            Some(n) if !n.starts_with('/') => n.clone(),
            Some(n) => {
                findings.push(error(
                    "CONNECT_NET_NAMED_ELSEWHERE",
                    format!("{} is on {n}, a net named on another sheet; connect it there", c.to),
                ));
                continue;
            }
            None => c.pin.clone(),
        };
        if named.is_none() {
            if input
                .nets
                .iter()
                .any(|n| n.name.trim_start_matches(&own[..]).trim_start_matches('/') == text)
            {
                findings.push(error(
                    "CONNECT_NAME_TAKEN",
                    format!(
                        "a net on this sheet is already called {text}; name {}'s net first (sch_label_plan)",
                        c.to
                    ),
                ));
                continue;
            }
            plan.operations.push(Operation::AddLabel {
                net: text.clone(),
                position: part_at,
                direction: part_dir,
            });
        }
        plan.operations.push(Operation::AddLabel {
            net: text.clone(),
            position: pin_at,
            direction: match side {
                SheetSide::Left => Dir::Left,
                SheetSide::Right => Dir::Right,
                SheetSide::Top => Dir::Up,
                SheetSide::Bottom => Dir::Down,
            },
        });
        // The part's net now runs through the pin into the sheet: it must still hold all its
        // pins, and gains the sub-sheet's net at the hierarchical label of that name (in every
        // instance of a shared file), which the read-back shows; its name is KiCad's choice.
        if let Some(net) = net {
            let key: BTreeSet<String> = net
                .pins
                .iter()
                .filter(|p| !p.reference.starts_with('#'))
                .map(|p| format!("{}.{}", p.reference, p.pin))
                .collect();
            let joins = find(&c.sheet)
                .and_then(child_of)
                .and_then(|ci| input.children.get(&ci.path))
                .is_some_and(|d| d.hier_labels.iter().any(|l| l.text == c.pin));
            for e in plan
                .expected_nets
                .iter_mut()
                .filter(|e| e.pins.iter().any(|p| key.contains(p)))
            {
                e.name_open = true;
                e.at_least = joins;
            }
            // Nets the joined net absorbs (the sub-sheet's) are checked through it.
            if joins {
                findings.push(warn(
                    "CONNECT_JOINS_SHEET",
                    format!("{} joins the net inside '{}' at its label {}", c.to, c.sheet, c.pin),
                ));
                let sub: BTreeSet<String> = find(&c.sheet)
                    .and_then(child_of)
                    .map(|ci| {
                        input
                            .tree
                            .instances()
                            .iter()
                            .filter(|i| i.path.starts_with(&ci.path))
                            .filter_map(|i| input.children.get(&i.path))
                            .flat_map(|d| d.symbols.iter().map(|s| s.reference.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                for e in plan.expected_nets.iter_mut().filter(|e| {
                    e.pins
                        .iter()
                        .all(|p| sub.contains(p.split('.').next().unwrap_or_default()))
                }) {
                    e.at_least = true;
                    e.name_open = true;
                }
            }
        } else {
            findings.push(error("CONNECT_UNKNOWN_PIN", format!("{} is on no net", c.to)));
        }
    }

    if edits
        .iter()
        .any(|e| matches!(e, SheetEdit::Add { new_file: false, .. }))
    {
        // The new instance repeats the references of the first until annotated, so the netlist
        // cannot be compared part by part; the sheets are checked, and sch_annotate_plan follows.
        plan.expected_nets.clear();
        findings.push(warn(
            "SHEET_NEEDS_ANNOTATION",
            "the new instance starts with the references of the sheet it copies; run sch_annotate_plan after applying"
                .into(),
        ));
    }
    if edits.is_empty() && plan.operations.is_empty() && !crate::validation::has_errors(&findings) {
        findings.push(warn("NOTHING_TO_CHANGE", "the plan changes nothing".into()));
    }
    plan.findings = findings;
    plan.sheet_edits = edits;
    plan.target_sheet = if input.parent.is_root() {
        None
    } else {
        let mut t = input.parent.clone();
        t.children.clear();
        Some(t)
    };
    plan
}
