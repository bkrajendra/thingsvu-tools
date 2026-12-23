// SPDX-License-Identifier: GPL-3.0-or-later
//! Moving a whole drawing on its page (Phase 27.5), by an offset or to the middle.
//!
//! Everything moves by the same whole number of grid steps, so every connection stays as it is. In
//! a file the coordinates themselves are changed ([`OperationPlan::shift`]), which moves anything a
//! sheet can hold. KiCad's API has no such move: there the parts are moved and the wires, labels,
//! notes, and drawings are drawn again in their new places.

use std::collections::BTreeMap;

use crate::edits::expected_from;
use crate::geometry::{Nm, Point, Rect, GRID};
use crate::hierarchy::LabelScope;
use crate::ids::LibraryId;
use crate::plan::{error, LibrarySymbol, Operation, OperationPlan, Removal, RemovedKind, SymbolMove, MAX_OPERATIONS};
use crate::schematic::{NetInfo, SchematicDesign, ShapeKind};
use crate::tidy::{onto_page, page_for};
use crate::validation::{Finding, Severity};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShiftTo {
    By(Point),
    /// To the middle of the page, clear of the title block.
    Centre,
}

/// The area everything on the sheet covers, part bodies included.
pub fn drawing_area(design: &SchematicDesign, library: &BTreeMap<LibraryId, LibrarySymbol>) -> Option<Rect> {
    design
        .symbols
        .iter()
        .filter_map(|s| {
            let def = LibraryId::parse(&s.library_id).ok().and_then(|id| library.get(&id))?;
            let local = def
                .body
                .into_iter()
                .chain(Rect::from_points(def.pins.iter().map(|p| p.local)))
                .reduce(Rect::union)?;
            Some(local.transformed(s.orientation).translate(s.position))
        })
        .chain(design.drawing_extent())
        .reduce(Rect::union)
}

/// Plans the move. `in_file` changes coordinates in the file; otherwise the plan is made of moves
/// and redrawn items, and a sheet with anything KiCad's API cannot draw again is refused.
pub fn plan_shift(
    design: &SchematicDesign,
    nets: &[NetInfo],
    library: &BTreeMap<LibraryId, LibrarySymbol>,
    to: ShiftTo,
    page: Option<(f64, f64)>,
    in_file: bool,
) -> OperationPlan {
    let mut plan = OperationPlan {
        circuit: "shift".into(),
        expected_nets: expected_from(nets),
        ..Default::default()
    };
    let warn = |code: &'static str, message: String, objects: Vec<String>| Finding {
        severity: Severity::Warning,
        code,
        message,
        objects,
    };
    let Some(area) = drawing_area(design, library) else {
        plan.findings.push(error(
            "SHIFT_EMPTY_SHEET",
            "the sheet has nothing on it to move".into(),
            vec![],
        ));
        return plan;
    };
    let too_small = |page: (f64, f64)| {
        warn(
            "SHIFT_PAGE_TOO_SMALL",
            format!(
                "the drawing is {:.0} x {:.0} mm and does not fit the {:.0} x {:.0} mm page clear of its frame and title block{}",
                area.width().to_mm(),
                area.height().to_mm(),
                page.0,
                page.1,
                page_for(area).map_or(String::new(), |p| format!("; it fits {p} (sch_page_plan)"))
            ),
            page_for(area).map(str::to_owned).into_iter().collect(),
        )
    };
    let by = match to {
        ShiftTo::By(by) => {
            let on_grid = by.snap(GRID);
            if on_grid != by {
                plan.findings.push(warn(
                    "SHIFT_ON_GRID",
                    format!(
                        "the offset is brought to the 1.27 mm grid: ({:.2}, {:.2}) mm",
                        on_grid.x.to_mm(),
                        on_grid.y.to_mm()
                    ),
                    vec![],
                ));
            }
            on_grid
        }
        ShiftTo::Centre => {
            let Some((w, h)) = page else {
                plan.findings.push(error(
                    "SHIFT_NO_PAGE",
                    "the page size of this sheet is not known; give dx_mm and dy_mm".into(),
                    vec![],
                ));
                return plan;
            };
            let middle = |lo: Nm, hi: Nm, size: f64| Nm(((size * 1e6) as i64 - lo.0 - hi.0) / 2);
            let centre = Point::new(middle(area.min.x, area.max.x, w), middle(area.min.y, area.max.y, h)).snap(GRID);
            // Off the title block when the middle is on it.
            centre + onto_page(area.translate(centre), (w, h)).unwrap_or_default()
        }
    };
    if by == Point::default() {
        plan.findings
            .push(warn("NOTHING_TO_CHANGE", "the drawing is already there".into(), vec![]));
        return plan;
    }
    if let Some(page) = page {
        match onto_page(area.translate(by), page) {
            None => plan.findings.push(too_small(page)),
            Some(rest) if rest != Point::default() => plan.findings.push(warn(
                "SHIFT_OFF_PAGE",
                "part of the drawing ends up off the page or on its title block; use centre to place it".into(),
                vec![],
            )),
            Some(_) => {}
        }
    }
    if in_file {
        plan.shift = Some(by);
        return plan;
    }

    let mut kinds: Vec<String> = design
        .unsupported
        .iter()
        .filter(|(kind, _)| !matches!(kind.as_str(), "global_label" | "hierarchical_label"))
        .map(|(kind, n)| format!("{n} {kind}"))
        .collect();
    let others = design
        .annotations
        .saturating_sub(design.texts.len() + design.shapes.len());
    if others > 0 {
        kinds.push(format!("{others} image, text box, or curve"));
    }
    if !kinds.is_empty() {
        plan.findings.push(error(
            "SHIFT_NEEDS_FILE_SESSION",
            format!(
                "KiCad's API cannot move everything on this sheet ({}); save, close KiCad, and do it in a file session \
                 (session_open with provider file)",
                kinds.join(", ")
            ),
            vec![],
        ));
        return plan;
    }
    plan.moves = design
        .symbols
        .iter()
        .map(|s| SymbolMove {
            id: s.id.clone(),
            reference: s.reference.clone(),
            from: s.position,
            from_orientation: s.orientation,
            to: s.position + by,
            orientation: s.orientation,
        })
        .collect();
    let mut redraw = |kind: RemovedKind, id: &str, what: String, op: Operation| {
        plan.removals.push(Removal {
            kind,
            id: id.to_owned(),
            description: format!("{what} (drawn again, moved)"),
        });
        plan.operations.push(op);
    };
    for w in &design.wires {
        redraw(
            RemovedKind::Wire,
            &w.id,
            "wire".into(),
            Operation::AddWire {
                net: String::new(),
                start: w.start + by,
                end: w.end + by,
            },
        );
    }
    for l in &design.labels {
        redraw(
            RemovedKind::Label,
            &l.id,
            format!("label {}", l.text),
            Operation::AddLabel {
                net: l.text.clone(),
                position: l.position + by,
                direction: l.direction,
            },
        );
    }
    for (kind, scope, labels) in [
        (RemovedKind::GlobalLabel, LabelScope::Global, &design.global_labels),
        (RemovedKind::HierLabel, LabelScope::Hierarchical, &design.hier_labels),
    ] {
        for l in labels {
            redraw(
                kind,
                &l.id,
                format!("label {}", l.text),
                Operation::AddPortLabel {
                    net: l.text.clone(),
                    position: l.position + by,
                    direction: l.direction,
                    scope,
                    shape: l.shape,
                },
            );
        }
    }
    for j in &design.junctions {
        redraw(
            RemovedKind::Junction,
            &j.id,
            "junction".into(),
            Operation::AddJunction {
                position: j.position + by,
            },
        );
    }
    for n in &design.no_connects {
        redraw(
            RemovedKind::NoConnect,
            &n.id,
            "no-connect flag".into(),
            Operation::AddNoConnect {
                position: n.position + by,
            },
        );
    }
    for t in &design.texts {
        redraw(
            RemovedKind::Text,
            &t.id,
            "note".into(),
            Operation::AddText {
                text: t.text.clone(),
                position: t.position + by,
                size: t.size,
                angle_deg: t.angle_deg,
                h: t.h,
                v: t.v,
            },
        );
    }
    for s in &design.shapes {
        redraw(
            RemovedKind::Shape,
            &s.id,
            "drawing".into(),
            Operation::AddShape {
                kind: moved_shape(s.kind, by),
                stroke: s.stroke,
                filled: s.filled,
            },
        );
    }
    let total = plan.operations.len() + plan.moves.len() + plan.removals.len();
    if total > MAX_OPERATIONS {
        plan.findings.push(error(
            "PLAN_TOO_LARGE",
            format!(
                "moving this sheet through KiCad takes {total} operations; the limit is {MAX_OPERATIONS}. In a file \
                 session (session_open with provider file, with KiCad closed) it is one"
            ),
            vec![],
        ));
    }
    plan
}

/// A shape moved by `by`.
pub(crate) fn moved_shape(kind: ShapeKind, by: Point) -> ShapeKind {
    match kind {
        ShapeKind::Rectangle { min, max } => ShapeKind::Rectangle {
            min: min + by,
            max: max + by,
        },
        ShapeKind::Circle { center, radius } => ShapeKind::Circle {
            center: center + by,
            radius,
        },
        ShapeKind::Line { start, end } => ShapeKind::Line {
            start: start + by,
            end: end + by,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::{DesignPortLabel, DesignSymbol, DesignWire, LabelShape};

    fn g(x: i64, y: i64) -> Point {
        Point::new(Nm(x * GRID.0), Nm(y * GRID.0))
    }

    fn sheet() -> SchematicDesign {
        SchematicDesign {
            symbols: vec![DesignSymbol {
                id: "r1".into(),
                reference: "R1".into(),
                library_id: "Device:R".into(),
                position: g(200, 100),
                unit: 1,
                ..Default::default()
            }],
            wires: vec![DesignWire {
                id: "w".into(),
                start: g(200, 97),
                end: g(230, 97),
            }],
            global_labels: vec![DesignPortLabel {
                id: "l".into(),
                text: "VBUS".into(),
                position: g(230, 97),
                direction: crate::geometry::Dir::Right,
                shape: LabelShape::Input,
            }],
            unsupported: BTreeMap::from([("global_label".to_owned(), 1)]),
            ..Default::default()
        }
    }

    #[test]
    fn a_drawing_goes_to_the_middle_of_its_page() {
        let library = crate::plan::tests::library();
        let plan = plan_shift(&sheet(), &[], &library, ShiftTo::Centre, Some((297.0, 210.0)), true);
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        let by = plan.shift.unwrap();
        assert_eq!(by, by.snap(GRID));
        let area = drawing_area(&sheet(), &library).unwrap().translate(by);
        assert!(
            (area.min.x.to_mm() - (297.0 - area.max.x.to_mm())).abs() < 2.6,
            "{area:?}"
        );
        assert!(
            (area.min.y.to_mm() - (210.0 - area.max.y.to_mm())).abs() < 2.6,
            "{area:?}"
        );
        assert!(plan.moves.is_empty() && plan.operations.is_empty());
    }

    #[test]
    fn through_the_api_everything_is_moved_or_drawn_again() {
        let library = crate::plan::tests::library();
        let by = g(-10, 4);
        let plan = plan_shift(&sheet(), &[], &library, ShiftTo::By(by), None, false);
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        assert_eq!(plan.moves[0].to, g(190, 104));
        assert_eq!(plan.removals.len(), 2);
        assert!(plan.operations.iter().any(
            |op| matches!(op, Operation::AddPortLabel { position, scope: LabelScope::Global, .. } if *position == g(220, 101))
        ));
        let mut with_sheet = sheet();
        with_sheet.unsupported.insert("sheet".into(), 1);
        let plan = plan_shift(&with_sheet, &[], &library, ShiftTo::By(by), None, false);
        assert_eq!(plan.findings[0].code, "SHIFT_NEEDS_FILE_SESSION");
        assert!(plan.moves.is_empty());
    }

    #[test]
    fn off_grid_offsets_and_small_pages_are_said() {
        let library = crate::plan::tests::library();
        let off = Point::from_mm(10.0, 0.0).unwrap();
        let plan = plan_shift(&sheet(), &[], &library, ShiftTo::By(off), Some((60.0, 60.0)), true);
        let codes: Vec<_> = plan.findings.iter().map(|f| f.code).collect();
        assert_eq!(codes, ["SHIFT_ON_GRID", "SHIFT_PAGE_TOO_SMALL"]);
        assert_eq!(plan.shift, Some(g(8, 0)));
    }
}
