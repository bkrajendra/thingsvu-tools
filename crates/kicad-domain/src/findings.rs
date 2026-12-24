// SPDX-License-Identifier: GPL-3.0-or-later
//! The finding registry and the readiness verdict (Phase 22.1, G1).
//!
//! Every code a tool emits is listed once here with its stage, its weight for the verdict, the
//! tool that fixes it, and whether trying again can help. A unit test reads every crate's source
//! and fails when a code is emitted that the registry does not know, so it cannot drift.
//!
//! The verdict (`ready`, `candidate`, `blocked`, `needs_input`) is built from the findings of the
//! reviews and the checks that ran. It is about these checks only: it lists what was checked and
//! what was not, and never says a design works or is safe (Y1, Y3).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::validation::Severity;

/// Where in the design a finding belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Schematic,
    Parts,
    Placement,
    Routing,
    Rules,
    Fabrication,
    Safety,
}

impl Stage {
    pub const ALL: [Stage; 7] = [
        Stage::Schematic,
        Stage::Parts,
        Stage::Placement,
        Stage::Routing,
        Stage::Rules,
        Stage::Fabrication,
        Stage::Safety,
    ];
}

/// What a finding does to the verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Weight {
    /// The design cannot be ready while it stands.
    Blocks,
    /// Only the user can answer it (a hazard to declare, a value to give).
    Asks,
    /// Fix it or accept it, with a reason.
    Warns,
    /// Listed; never changes the verdict.
    Informs,
}

/// Whether trying again can help.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retry {
    /// A plan fixes it: make it, show it, apply it, review again.
    AfterFix,
    /// It needs a design decision (a move, a reroute) before trying again.
    AfterChange,
    /// Ask the user; nothing changes until they answer.
    AskUser,
}

/// Whether a code is part of a review (and so of a verdict) or said only by a plan about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Review,
    Plan,
}

/// One registered code.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Entry {
    pub code: &'static str,
    pub stage: Stage,
    pub weight: Weight,
    /// The tool that fixes it (or where to look).
    pub fix: &'static str,
    pub retry: Retry,
    pub scope: Scope,
}

use Retry::{AfterChange as C, AfterFix as F, AskUser as U};
use Stage::{
    Fabrication as FAB, Parts as PARTS, Placement as PLACE, Routing as ROUTE, Rules as RULES, Safety as SAFE,
    Schematic as SCH,
};
use Weight::{Asks as ASK, Blocks as BLOCK, Informs as INFO, Warns as WARN};

const fn r(code: &'static str, stage: Stage, weight: Weight, fix: &'static str, retry: Retry) -> Entry {
    Entry {
        code,
        stage,
        weight,
        fix,
        retry,
        scope: Scope::Review,
    }
}

const fn p(code: &'static str, stage: Stage, fix: &'static str) -> Entry {
    Entry {
        code,
        stage,
        weight: Weight::Informs,
        fix,
        retry: Retry::AfterChange,
        scope: Scope::Plan,
    }
}

/// Every code the tools emit.
pub static REGISTRY: &[Entry] = &[
    // The board review (pcb_review).
    r("NO_FOOTPRINTS", PLACE, BLOCK, "pcb_update_from_schematic_plan", F),
    r("NO_OUTLINE", FAB, BLOCK, "pcb_outline_plan", F),
    r("OUTSIDE_OUTLINE", PLACE, BLOCK, "pcb_move_plan", C),
    r("FOOTPRINTS_OVERLAP", PLACE, WARN, "pcb_move_plan", C),
    r("FOOTPRINT_DIFFERS", PARTS, WARN, "pcb_update_from_schematic_plan", F),
    r(
        "FOOTPRINT_WITHOUT_PART",
        PARTS,
        WARN,
        "pcb_update_from_schematic_plan",
        F,
    ),
    r(
        "NO_FOOTPRINT_FOR_PART",
        PARTS,
        BLOCK,
        "pcb_update_from_schematic_plan",
        F,
    ),
    r("HOLE_LISTED_AS_PART", PARTS, INFO, "pcb_footprint_attrs_plan", F),
    r("PADS_WITHOUT_NET", ROUTE, WARN, "sch_plan_changes", C),
    r("CONNECTOR_FAR_FROM_EDGE", PLACE, WARN, "pcb_move_plan", C),
    r("DECOUPLING_FAR", PLACE, WARN, "pcb_move_plan", C),
    r("PLACEHOLDER_3D_MODEL", FAB, INFO, "lib_import_plan (model_path)", F),
    r("RETURN_PATH_GAP", ROUTE, WARN, "pcb_zone_plan or pcb_route_plan", C),
    r("STITCHING_SPARSE", ROUTE, WARN, "pcb_stitch_plan", F),
    r("NO_RETURN_VIA", ROUTE, WARN, "pcb_stitch_plan", F),
    r("TRACK_TOO_NARROW", ROUTE, WARN, "pcb_track_edit_plan (set_width)", F),
    r(
        "DROP_TOO_HIGH",
        ROUTE,
        WARN,
        "pcb_track_edit_plan (set_width) or pcb_zone_plan",
        C,
    ),
    r("TRACK_HOT", ROUTE, WARN, "pcb_track_edit_plan (set_width)", C),
    r("IMPEDANCE_STEP", ROUTE, WARN, "pcb_track_edit_plan (set_width)", C),
    r(
        "INTENT_WIDTH",
        ROUTE,
        WARN,
        "pcb_repair_plan or pcb_track_edit_plan (set_width)",
        F,
    ),
    r("INTENT_IMPEDANCE", ROUTE, WARN, "pcb_track_edit_plan (set_width)", C),
    r("INTENT_SKEW", ROUTE, WARN, "pcb_length_match_plan", F),
    r("INTENT_UNCOUPLED", ROUTE, WARN, "pcb_diff_pair_plan", C),
    r("INTENT_LENGTH", ROUTE, WARN, "pcb_length_match_plan", C),
    r("INTENT_VIAS", ROUTE, WARN, "pcb_route_plan", C),
    r("NETCLASS_ASSIGNMENT_LOST", RULES, WARN, "pcb_rules_plan", F),
    r("NETCLASS_DIRECT", RULES, INFO, "pcb_rules_plan", F),
    r("INTENT_STALE", RULES, WARN, "pcb_repair_plan or pcb_intent_plan", F),
    // The BOM review (bom_review).
    r(
        "DUPLICATE_REFERENCE",
        SCH,
        BLOCK,
        "sch_repair_plan or sch_annotate_plan",
        F,
    ),
    r(
        "MISSING_FOOTPRINT",
        PARTS,
        BLOCK,
        "sch_repair_plan or sch_footprint_plan",
        F,
    ),
    r("ON_BOARD_NOT_IN_BOM", PARTS, WARN, "sch_set_fields_plan", F),
    r("PLACEHOLDER_VALUE", PARTS, ASK, "sch_set_fields_plan (Value)", U),
    r("STACKED_PARTS", SCH, WARN, "sch_arrange_plan", C),
    r("VALUE_SPELLINGS", PARTS, INFO, "sch_set_fields_plan", F),
    r("MISSING_MPN", PARTS, WARN, "parts_lookup, then sch_set_fields_plan", F),
    r(
        "MISSING_MANUFACTURER",
        PARTS,
        WARN,
        "parts_lookup, then sch_set_fields_plan",
        F,
    ),
    r(
        "MISSING_SUPPLIER_PART",
        PARTS,
        WARN,
        "parts_lookup, then sch_set_fields_plan",
        F,
    ),
    // Part identity and ratings (Phase 22.5).
    r("PART_UNVERIFIED", PARTS, INFO, "lib_import_plan or lib_check", F),
    r(
        "PART_CHANGED",
        PARTS,
        WARN,
        "lib_check, then lib_import_plan (replace) or undo the change",
        C,
    ),
    r(
        "RATING_EXCEEDED",
        PARTS,
        BLOCK,
        "sch_set_fields_plan (a part rated for the rail)",
        C,
    ),
    r(
        "RATING_LOW",
        PARTS,
        WARN,
        "sch_set_fields_plan (a part rated for the rail)",
        C,
    ),
    r(
        "RATING_UNKNOWN",
        PARTS,
        INFO,
        "sch_set_fields_plan (Voltage, Current, Power)",
        F,
    ),
    // Safety (Phase 22.3).
    r(
        "HAZARD_UNDECLARED",
        SAFE,
        ASK,
        "pcb_intent_plan (high_voltage, battery, or low_voltage)",
        U,
    ),
    r(
        "BATTERY_UNPROTECTED",
        SAFE,
        WARN,
        "pcb_intent_plan (battery, protected)",
        U,
    ),
    // The schematic review (sch_review): the hierarchy and the drawing.
    r("GLOBAL_LABEL_SINGLE", SCH, WARN, "sch_label_plan", C),
    r("HIER_LABEL_ON_ROOT", SCH, BLOCK, "sch_edit_items_plan", F),
    r("HIER_LABEL_UNUSED", SCH, WARN, "sch_sheet_plan (sync)", F),
    r("SHEET_PIN_UNMATCHED", SCH, WARN, "sch_sheet_plan (sync)", F),
    r("PORT_NOT_PLACED", SCH, BLOCK, "sch_sheet_plan", C),
    r("SYMBOLS_OVERLAP", SCH, WARN, "sch_arrange_plan or sch_tidy_plan", C),
    r(
        "WIRE_THROUGH_SYMBOL",
        SCH,
        WARN,
        "sch_tidy_plan or sch_reconnect_plan",
        C,
    ),
    r("TEXT_OVERLAP", SCH, INFO, "sch_repair_plan or sch_declutter_plan", F),
    r("LABELLED_POWER_NET", SCH, INFO, "sch_tidy_plan", F),
    // Plans: said by a plan about itself, never part of a verdict.
    p("ANNOTATE_SAME_UNIT_TWICE", SCH, "sch_annotate_plan"),
    p("ARRANGE_AT_AND_BY", SCH, "sch_arrange_plan"),
    p("ARRANGE_BAD_ROTATION", SCH, "sch_arrange_plan"),
    p("ARRANGE_DUPLICATE", SCH, "sch_arrange_plan"),
    p("ARRANGE_UNKNOWN_PART", SCH, "sch_arrange_plan"),
    p("ARRANGE_WIRES_LEFT_BEHIND", SCH, "sch_reconnect_plan"),
    p("COMMENT_NUMBER", SCH, "sch_page_plan"),
    p("CONNECT_JOINS_SHEET", SCH, "sch_sheet_plan"),
    p("CONNECT_NAME_TAKEN", SCH, "sch_sheet_plan"),
    p("CONNECT_NET_NAMED_ELSEWHERE", SCH, "sch_sheet_plan"),
    p("CONNECT_UNKNOWN_PIN", SCH, "sch_sheet_plan"),
    p("CUSTOM_PAGE_NEEDS_BOTH", SCH, "sch_page_plan"),
    p("DRAW_BAD_ANGLE", SCH, "sch_draw_plan"),
    p("DRAW_BAD_TEXT", SCH, "sch_draw_plan"),
    p("DRAW_EMPTY_SHAPE", SCH, "sch_draw_plan"),
    p("DRAW_UNKNOWN_PART", SCH, "sch_draw_plan"),
    p("DUPLICATE_COMPONENT_ID", SCH, "sch_plan_changes"),
    p("DUPLICATE_NET", SCH, "sch_plan_changes"),
    p("DUPLICATE_NO_CONNECT", SCH, "sch_plan_changes"),
    p("EMPTY_NET", SCH, "sch_plan_changes"),
    p("FIELDS_BAD_FIELD", PARTS, "sch_set_fields_plan"),
    p("FIELDS_CONFLICT", SCH, "sch_set_fields_plan"),
    p("FIELDS_TWICE", PARTS, "sch_set_fields_plan"),
    p("FIELDS_UNKNOWN_PART", PARTS, "sch_set_fields_plan"),
    p("FOOTPRINTS_MISSING", PARTS, "sch_footprint_plan"),
    p("FOOTPRINT_EXTRA_PADS", PARTS, "sch_footprint_plan"),
    p("FOOTPRINT_MISSING", PARTS, "sch_footprint_plan"),
    p("FOOTPRINT_NOT_FOUND", PARTS, "sch_footprint_plan"),
    p("FOOTPRINT_PACKAGE_MISMATCH", PARTS, "sch_footprint_plan"),
    p("FOOTPRINT_PADS_MISSING", PARTS, "sch_footprint_plan"),
    p("FOOTPRINT_TWICE", PARTS, "sch_footprint_plan"),
    p("FOOTPRINT_UNKNOWN_PART", PARTS, "sch_footprint_plan"),
    p("FOOTPRINT_NO_COURTYARD", PARTS, "lib_import_plan"),
    p("FOOTPRINT_NO_FAB", PARTS, "lib_import_plan"),
    p("FOOTPRINT_NO_PADS", PARTS, "lib_import_plan"),
    p("FOOTPRINT_NO_PIN_1", PARTS, "lib_import_plan"),
    p("FOOTPRINT_NO_SILK", PARTS, "lib_import_plan"),
    p("PAD_NO_DRILL", PARTS, "lib_import_plan"),
    p("PAD_SIZE_IMPLAUSIBLE", PARTS, "lib_import_plan"),
    p("PAD_WITHOUT_PIN", PARTS, "lib_import_plan"),
    p("PIN_WITHOUT_PAD", PARTS, "lib_import_plan"),
    p("SYMBOL_ALL_PASSIVE", PARTS, "lib_import_plan"),
    p("SYMBOL_NO_PINS", PARTS, "lib_import_plan"),
    p("SYMBOL_PIN_REPEATED", PARTS, "lib_import_plan"),
    p("SYMBOL_PIN_UNTYPED", PARTS, "lib_import_plan"),
    p("NO_3D_MODEL", FAB, "lib_import_plan"),
    p("NO_FOOTPRINT", PARTS, "lib_import_plan"),
    p("PART_EXISTS", PARTS, "lib_import_plan (replace)"),
    p("REPLACING", PARTS, "lib_import_plan"),
    p("INVALID_NET_NAME", SCH, "sch_plan_changes"),
    p("INVALID_PIN_NUMBER", SCH, "sch_plan_changes"),
    p("INVALID_REFERENCE", SCH, "sch_plan_changes"),
    p("INVALID_TEXT", SCH, "sch_plan_changes"),
    p("ITEMS_MAY_CHANGE_NETS", SCH, "sch_edit_items_plan"),
    p("ITEM_CANNOT_MOVE", SCH, "sch_edit_items_plan"),
    p("ITEM_LABEL_LEAVES_NET", SCH, "sch_edit_items_plan"),
    p("ITEM_NOT_FOUND", SCH, "sch_edit_items_plan"),
    p("ITEM_TWICE", SCH, "sch_edit_items_plan"),
    p("LABEL_BAD_TEXT", SCH, "sch_label_plan"),
    p("LABEL_JOINS_NETS", SCH, "sch_label_plan"),
    p("LABEL_NET_ALREADY_NAMED", SCH, "sch_label_plan"),
    p("LABEL_NOT_FOUND", SCH, "sch_label_plan"),
    p("LABEL_NOT_ON_NET", SCH, "sch_label_plan"),
    p("LABEL_OTHERS_KEEP_NAME", SCH, "sch_label_plan"),
    p("LABEL_TWICE", SCH, "sch_label_plan"),
    p("LABEL_UNKNOWN_PIN", SCH, "sch_label_plan"),
    p("LABEL_WOULD_MERGE_NETS", SCH, "sch_label_plan"),
    p("LAYOUT_SHORT", SCH, "sch_plan_changes"),
    p("MULTI_UNIT_UNSUPPORTED", SCH, "sch_plan_changes"),
    p("NEW_NET", SCH, "sch_pin_net_plan"),
    p("NET_DRAWN_WITH_LABELS", SCH, "sch_reconnect_plan"),
    p("NOTHING_TO_CHANGE", SCH, "none"),
    p("NO_CONNECT_PIN_IN_NET", SCH, "sch_plan_changes"),
    p("ORIENTATION_ON_CUSTOM_PAGE", SCH, "sch_page_plan"),
    p("PAGE_SIZE_OUT_OF_RANGE", SCH, "sch_page_plan"),
    p("PARTS_OFF_PAGE", SCH, "sch_arrange_plan"),
    p("PIN_IN_TWO_NETS", SCH, "sch_plan_changes"),
    p("PIN_NET_CHANGE", SCH, "sch_pin_net_plan"),
    p("PLAN_TOO_LARGE", SCH, "split the plan"),
    p("POWER_FLAG_UNKNOWN_NET", SCH, "sch_plan_changes"),
    p("RECONNECT_NETS_FROM", SCH, "sch_reconnect_plan"),
    p("REFERENCE_TAKEN", SCH, "sch_plan_changes"),
    p("SHEET_BAD_FILE", SCH, "sch_sheet_plan"),
    p("SHEET_BAD_NAME", SCH, "sch_sheet_plan"),
    p("SHEET_FILE_SHARED", SCH, "sch_sheet_plan"),
    p("SHEET_GROWN", SCH, "sch_sheet_plan"),
    p("SHEET_IS_ROOT", SCH, "sch_sheet_plan"),
    p("SHEET_LOOP", SCH, "sch_sheet_plan"),
    p("SHEET_NAME_TAKEN", SCH, "sch_sheet_plan"),
    p("SHEET_NEEDS_ANNOTATION", SCH, "sch_annotate_plan"),
    p("SHEET_NETS_NOT_CHECKED", SCH, "sch_sheet_plan"),
    p("SHEET_NOT_FOUND", SCH, "sch_hierarchy"),
    p("SHEET_PINS_IN_SYNC", SCH, "sch_sheet_plan"),
    p("SHEET_PIN_NOT_FOUND", SCH, "sch_sheet_plan"),
    p("SHEET_PIN_TAKEN", SCH, "sch_sheet_plan"),
    p("SHEET_REMOVED", SCH, "sch_sheet_plan"),
    p("SHEET_RENAMED", SCH, "sch_sheet_plan"),
    p("SHEET_SHARES_FILE", SCH, "sch_sheet_plan"),
    p("SHEET_TOO_SMALL", SCH, "sch_sheet_plan"),
    p("SINGLE_PIN_NET", SCH, "sch_plan_changes"),
    p("SIZE_AND_CUSTOM", SCH, "sch_page_plan"),
    p("STACKUP_CHECK_WITH_FAB", RULES, "pcb_stackup_plan"),
    p("STACKUP_COPPER", RULES, "pcb_stackup_plan"),
    p("STACKUP_EPSILON", RULES, "pcb_stackup_plan"),
    p("STACKUP_LAYER_COUNT", RULES, "pcb_stackup_plan"),
    p("STACKUP_LOSS", RULES, "pcb_stackup_plan"),
    p("STACKUP_NOT_SYMMETRIC", RULES, "pcb_stackup_plan"),
    p("STACKUP_NO_DIELECTRIC", RULES, "pcb_stackup_plan"),
    p("STACKUP_THICKNESS", RULES, "pcb_stackup_plan"),
    p("STACKUP_TOTAL", RULES, "pcb_stackup_plan"),
    p("TEXT_NOT_PLACED", SCH, "sch_declutter_plan"),
    p("TEXT_STILL_OVERLAPS", SCH, "sch_declutter_plan"),
    p("TIDY_ANNOTATIONS_STAY", SCH, "sch_tidy_plan"),
    p("TIDY_BAD_LIBRARY_ID", SCH, "sch_tidy_plan"),
    p("TIDY_BAD_REFERENCE", SCH, "sch_tidy_plan"),
    p("TIDY_DUPLICATE_REFERENCE", SCH, "sch_annotate_plan"),
    p("TIDY_GLOBAL_LABEL_NOT_PLACED", SCH, "sch_tidy_plan"),
    p("TIDY_HINT_UNKNOWN_PART", SCH, "sch_tidy_plan"),
    p("TIDY_OFF_PAGE", SCH, "sch_shift_plan"),
    p("TIDY_PAGE_TOO_SMALL", SCH, "sch_page_plan"),
    p("TIDY_PLACED_BELOW_NOTES", SCH, "sch_tidy_plan"),
    p("TIDY_SHARED_SHEET", SCH, "sch_wire_plan"),
    p("TIDY_SHEET_SYMBOLS", SCH, "sch_tidy_plan"),
    p("TIDY_UNSUPPORTED_ITEMS", SCH, "sch_tidy_plan"),
    p("POWER_SYMBOL_ALREADY_THERE", SCH, "sch_wire_plan"),
    p("POWER_SYMBOL_UNKNOWN", SCH, "sch_wire_plan"),
    p("SHIFT_EMPTY_SHEET", SCH, "sch_shift_plan"),
    p("SHIFT_NEEDS_FILE_SESSION", SCH, "session_open"),
    p("SHIFT_NO_PAGE", SCH, "sch_page_plan"),
    p("SHIFT_OFF_PAGE", SCH, "sch_shift_plan"),
    p("SHIFT_ON_GRID", SCH, "sch_shift_plan"),
    p("SHIFT_PAGE_TOO_SMALL", SCH, "sch_page_plan"),
    p("WIRE_AMBIGUOUS_PIN", SCH, "sch_wire_plan"),
    p("WIRE_EMPTY", SCH, "sch_wire_plan"),
    p("WIRE_END_OPEN", SCH, "sch_wire_plan"),
    p("WIRE_JOINS_NETS", SCH, "sch_wire_plan"),
    p("WIRE_NO_PATH", SCH, "sch_label_plan"),
    p("WIRE_THROUGH_PART", SCH, "sch_wire_plan"),
    p("WIRE_TOUCHES_OTHER_NET", SCH, "sch_wire_plan"),
    p("WIRE_UNKNOWN_PIN", SCH, "sch_describe_layout"),
    p("WIRE_WOULD_JOIN_NETS", SCH, "sch_wire_plan"),
    p("TITLE_BLOCK_TEXT_TOO_LONG", SCH, "sch_page_plan"),
    p("TOO_MANY_COMPONENTS", SCH, "sch_plan_changes"),
    p("TOO_MANY_NETS", SCH, "sch_plan_changes"),
    p("UNKNOWN_COMPONENT", SCH, "sch_plan_changes"),
    p("UNKNOWN_LIBRARY_SYMBOL", SCH, "sym_search"),
    p("UNKNOWN_ORIENTATION", SCH, "sch_page_plan"),
    p("UNKNOWN_PAGE_SIZE", SCH, "sch_page_plan"),
    p("UNKNOWN_PIN", SCH, "sym_get"),
    p("UNSUPPORTED_SCHEMA_VERSION", SCH, "sch_plan_changes"),
    p("UNWRITABLE_FIELD", SCH, "sch_plan_changes"),
    p("INTENT_PATTERN_EMPTY", RULES, "pcb_intent_plan"),
    p("INTENT_NO_WIDTH", RULES, "pcb_intent_plan"),
    p("INTENT_BELOW_MINIMUM", RULES, "pcb_intent_plan"),
    p("INTENT_WIDE", RULES, "pcb_zone_plan"),
    p("INTENT_DEFAULT_STACKUP", RULES, "pcb_stackup_plan"),
    p("INTENT_HV_ABOVE_TABLE", SAFE, "pcb_intent_plan"),
    p("REPAIR_NOT_AUTOMATIC", ROUTE, "the tool named with the finding"),
];

/// A code's entry. `drc:<type>` and `erc:<type>` (KiCad's own checks) are mapped by their type and
/// severity; other unknown codes get `None`.
pub fn entry(code: &str) -> Option<Entry> {
    REGISTRY.iter().find(|e| e.code == code).copied()
}

fn dyn_entry(stage: Stage, weight: Weight, fix: &'static str, retry: Retry) -> Entry {
    Entry {
        code: "",
        stage,
        weight,
        fix,
        retry,
        scope: Scope::Review,
    }
}

/// A KiCad DRC violation's place in the verdict. `unconnected_items` always blocks; otherwise
/// an error blocks and a warning warns (an excluded one is not passed here).
pub fn drc_entry(kind: &str, severity: &str) -> Entry {
    let weight = if kind == "unconnected_items" || severity == "error" {
        BLOCK
    } else {
        WARN
    };
    let (stage, fix, retry) = match kind {
        "unconnected_items" => (ROUTE, "pcb_autoroute_plan or pcb_route_plan", F),
        k if k.starts_with("silk_") || k.starts_with("text_") => (FAB, "pcb_repair_plan or pcb_silk_tidy_plan", F),
        "lib_footprint_mismatch" | "lib_footprint_issues" => {
            (PARTS, "pcb_repair_plan or pcb_footprint_update_plan (mismatched)", F)
        }
        "courtyards_overlap"
        | "malformed_courtyard"
        | "missing_courtyard"
        | "npth_inside_courtyard"
        | "pth_inside_courtyard" => (PLACE, "pcb_move_plan", C),
        "invalid_outline" | "copper_edge_clearance" | "edge_clearance" => (FAB, "pcb_outline_plan or pcb_move_plan", C),
        "track_dangling" | "via_dangling" | "zero_length_track" => (ROUTE, "pcb_repair_plan or pcb_track_edit_plan", F),
        "duplicate_footprints"
        | "extra_footprint"
        | "missing_footprint"
        | "net_conflict"
        | "footprint_symbol_mismatch"
        | "footprint_filters_mismatch" => (PARTS, "pcb_update_from_schematic_plan", F),
        "starved_thermal" | "isolated_copper" | "zone_has_empty_net" | "zones_intersect" => {
            (ROUTE, "pcb_zone_edit_plan or pcb_zone_plan", C)
        }
        "track_width" | "via_diameter" | "annular_width" | "drill_out_of_range" | "hole_size" => {
            (RULES, "pcb_track_edit_plan or pcb_rules_plan", C)
        }
        _ => (ROUTE, "pcb_track_edit_plan or pcb_route_plan (see the violation)", C),
    };
    dyn_entry(stage, weight, fix, retry)
}

/// A KiCad ERC violation's place in the verdict: an error blocks, a warning warns.
pub fn erc_entry(kind: &str, severity: &str) -> Entry {
    let weight = if severity == "error" { BLOCK } else { WARN };
    let (stage, fix, retry) = match kind {
        "power_pin_not_driven" => (SCH, "sch_plan_changes (power_flags)", F),
        "pin_not_connected" | "unconnected_wire_endpoint" => (SCH, "sch_plan_changes (no_connects) or wire it", C),
        "footprint_link_issues" | "footprint_filter" => (PARTS, "sch_footprint_plan", F),
        "lib_symbol_issues" | "lib_symbol_mismatch" => (PARTS, "the symbol library", C),
        "duplicate_reference" | "unannotated" => (SCH, "sch_annotate_plan", F),
        _ => (SCH, "the schematic plans (see the violation)", C),
    };
    dyn_entry(stage, weight, fix, retry)
}

/// One finding as the verdict sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub code: String,
    pub stage: Stage,
    pub weight: Weight,
    pub fix: String,
    pub retry: Retry,
    pub message: String,
    /// Parts, nets, or other objects it is about.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
}

impl Item {
    fn from_entry(code: &str, e: Entry, message: String, objects: Vec<String>) -> Item {
        Item {
            code: code.to_owned(),
            stage: e.stage,
            weight: e.weight,
            fix: e.fix.to_owned(),
            retry: e.retry,
            message,
            objects,
        }
    }

    /// A finding of ours, by its code. A code the registry does not know (a bug the registry
    /// test catches) takes its weight from the severity, in `stage`.
    pub fn new(code: &str, severity: Severity, message: String, objects: Vec<String>, stage: Stage) -> Item {
        let e = entry(code).unwrap_or(Entry {
            code: "",
            stage,
            weight: if severity == Severity::Error { BLOCK } else { WARN },
            fix: "see the finding",
            retry: C,
            scope: Scope::Review,
        });
        Item::from_entry(code, e, message, objects)
    }

    /// A KiCad DRC violation (`kind` as in the report).
    pub fn drc(kind: &str, severity: &str, message: String, objects: Vec<String>) -> Item {
        Item::from_entry(&format!("drc:{kind}"), drc_entry(kind, severity), message, objects)
    }

    /// A KiCad ERC violation.
    pub fn erc(kind: &str, severity: &str, message: String, objects: Vec<String>) -> Item {
        Item::from_entry(&format!("erc:{kind}"), erc_entry(kind, severity), message, objects)
    }
}

/// A check the verdict depends on, and whether it ran.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub stage: Stage,
    pub ran: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Check {
    pub fn ran(name: &str, stage: Stage) -> Check {
        Check {
            name: name.to_owned(),
            stage,
            ran: true,
            note: None,
        }
    }

    pub fn not_run(name: &str, stage: Stage, why: impl Into<String>) -> Check {
        Check {
            name: name.to_owned(),
            stage,
            ran: false,
            note: Some(why.into()),
        }
    }
}

/// A warning the user accepted (Y1): by code and object, with who and why. When the object is
/// known to the review, `fingerprint` is what it was then, and the acceptance lapses when the
/// object changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Acceptance {
    pub code: String,
    /// The part, net, or other object; empty for a finding about no object.
    #[serde(default)]
    pub object: String,
    pub reason: String,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

/// `.thingsvu/accepted.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AcceptedFile {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub accepted: Vec<Acceptance>,
}

fn one() -> u32 {
    1
}

/// The verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Ready,
    Candidate,
    NeedsInput,
    Blocked,
}

/// One stage's verdict.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StageVerdict {
    pub stage: Stage,
    pub verdict: Verdict,
    pub blocks: usize,
    pub asks: usize,
    pub warns: usize,
    pub checks_not_run: usize,
}

/// An accepted warning, with what accepted it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AcceptedItem {
    pub item: Item,
    pub acceptance: Vec<Acceptance>,
}

/// An acceptance that no longer holds because its object changed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Lapsed {
    pub acceptance: Acceptance,
    pub why: String,
}

/// The readiness of a stage set: the verdict, what decides it, and what to do next.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Readiness {
    pub verdict: Verdict,
    pub stages: Vec<StageVerdict>,
    pub blocking: Vec<Item>,
    pub needs_input: Vec<Item>,
    pub warnings: Vec<Item>,
    pub accepted: Vec<AcceptedItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lapsed: Vec<Lapsed>,
    /// Findings that never change the verdict.
    pub informs: Vec<Item>,
    pub checks: Vec<Check>,
    /// The next things to do, at most three, the most pressing first.
    pub next: Vec<String>,
    pub note: &'static str,
}

/// What the verdict covers, said with every verdict.
pub const NOTE: &str = "The verdict covers the checks listed (and only those that ran); it is not a guarantee that the design works, is safe, or meets any standard.";

fn accepted_for<'a>(item: &Item, accepted: &'a [Acceptance]) -> Option<Vec<&'a Acceptance>> {
    let objects: Vec<&str> = if item.objects.is_empty() {
        vec![""]
    } else {
        item.objects.iter().map(String::as_str).collect()
    };
    let mut out = Vec::new();
    for o in objects {
        let a = accepted.iter().find(|a| a.code == item.code && a.object == o)?;
        out.push(a);
    }
    Some(out)
}

/// The verdict from `items` (every finding of the reviews), the `checks` they ran or could not,
/// the user's acceptances, and the current fingerprints of the objects the reviews know.
pub fn assess(
    items: &[Item],
    checks: &[Check],
    accepted: &[Acceptance],
    fingerprints: &BTreeMap<String, String>,
) -> Readiness {
    // Acceptances whose object changed since lapse (Y1).
    let mut valid = Vec::new();
    let mut lapsed = Vec::new();
    for a in accepted {
        match (&a.fingerprint, fingerprints.get(&a.object)) {
            (Some(then), Some(now)) if then != now => lapsed.push(Lapsed {
                acceptance: a.clone(),
                why: format!("{} changed after the warning was accepted; look at it again", a.object),
            }),
            _ => valid.push(a.clone()),
        }
    }
    let mut seen = BTreeSet::new();
    let (mut blocking, mut asks, mut warns, mut informs, mut ok) = (vec![], vec![], vec![], vec![], vec![]);
    for i in items {
        if !seen.insert((i.code.clone(), i.objects.clone(), i.message.clone())) {
            continue;
        }
        match i.weight {
            Weight::Blocks => blocking.push(i.clone()),
            Weight::Asks => asks.push(i.clone()),
            Weight::Informs => informs.push(i.clone()),
            Weight::Warns => match accepted_for(i, &valid) {
                Some(by) => ok.push(AcceptedItem {
                    item: i.clone(),
                    acceptance: by.into_iter().cloned().collect(),
                }),
                None => warns.push(i.clone()),
            },
        }
    }
    let verdict_of = |b: usize, a: usize, w: usize, n: usize| {
        if b > 0 {
            Verdict::Blocked
        } else if a > 0 {
            Verdict::NeedsInput
        } else if w > 0 || n > 0 {
            Verdict::Candidate
        } else {
            Verdict::Ready
        }
    };
    let mut stages = Vec::new();
    for s in Stage::ALL {
        let b = blocking.iter().filter(|i| i.stage == s).count();
        let a = asks.iter().filter(|i| i.stage == s).count();
        let w = warns.iter().filter(|i| i.stage == s).count();
        let n = checks.iter().filter(|c| c.stage == s && !c.ran).count();
        let any = b + a + w + n > 0
            || checks.iter().any(|c| c.stage == s)
            || items.iter().any(|i| i.stage == s)
            || ok.iter().any(|i| i.item.stage == s);
        if any {
            stages.push(StageVerdict {
                stage: s,
                verdict: verdict_of(b, a, w, n),
                blocks: b,
                asks: a,
                warns: w,
                checks_not_run: n,
            });
        }
    }
    let not_run = checks.iter().filter(|c| !c.ran).count();
    let verdict = verdict_of(blocking.len(), asks.len(), warns.len(), not_run);
    let mut next = Vec::new();
    let say = |i: &Item| {
        let on = if i.objects.is_empty() {
            String::new()
        } else {
            let mut o: Vec<&str> = i.objects.iter().map(String::as_str).take(4).collect();
            if i.objects.len() > 4 {
                o.push("…");
            }
            format!(" ({})", o.join(", "))
        };
        match i.retry {
            Retry::AskUser => format!("{}{on}: ask the user, then {}", i.code, i.fix),
            _ => format!("{}{on}: {}", i.code, i.fix),
        }
    };
    for i in blocking.iter().chain(&asks).chain(&warns) {
        let s = say(i);
        if !next.contains(&s) {
            next.push(s);
        }
        if next.len() == 3 {
            break;
        }
    }
    if next.len() < 3 {
        for c in checks.iter().filter(|c| !c.ran) {
            next.push(format!(
                "{} did not run: {}",
                c.name,
                c.note.clone().unwrap_or_default()
            ));
            if next.len() == 3 {
                break;
            }
        }
    }
    Readiness {
        verdict,
        stages,
        blocking,
        needs_input: asks,
        warnings: warns,
        accepted: ok,
        lapsed,
        informs,
        checks: checks.to_vec(),
        next,
        note: NOTE,
    }
}

/// A stable fingerprint of an object's state from its parts.
pub fn fingerprint(parts: &[&str]) -> String {
    crate::stamp::fnv64(&parts.join("\u{1f}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(code: &str, objects: &[&str]) -> Item {
        Item::new(
            code,
            Severity::Warning,
            format!("{code} test"),
            objects.iter().map(|s| s.to_string()).collect(),
            Stage::Routing,
        )
    }

    #[test]
    fn verdict_follows_the_worst_finding() {
        let none = BTreeMap::new();
        let ran = [Check::ran("drc", Stage::Routing)];
        assert_eq!(assess(&[], &ran, &[], &none).verdict, Verdict::Ready);
        let warn = [item("DECOUPLING_FAR", &["C3"])];
        let r = assess(&warn, &ran, &[], &none);
        assert_eq!(r.verdict, Verdict::Candidate);
        assert_eq!(r.next, vec!["DECOUPLING_FAR (C3): pcb_move_plan".to_owned()]);
        // A check that could not run keeps it a candidate, never ready.
        let not_run = [Check::not_run("layout checks", Stage::Routing, "needs a live session")];
        assert_eq!(assess(&[], &not_run, &[], &none).verdict, Verdict::Candidate);
        // Needs input outranks warnings; blockers outrank both.
        let hazard = item("HAZARD_UNDECLARED", &["AC_L"]);
        let mut all = warn.to_vec();
        all.push(hazard.clone());
        assert_eq!(assess(&all, &ran, &[], &none).verdict, Verdict::NeedsInput);
        all.push(Item::drc("unconnected_items", "error", "unrouted".into(), vec![]));
        let r = assess(&all, &ran, &[], &none);
        assert_eq!(r.verdict, Verdict::Blocked);
        assert!(r.next[0].starts_with("drc:unconnected_items"), "{:?}", r.next);
        assert!(r.next[1].contains("ask the user"), "{:?}", r.next);
        let routing = r.stages.iter().find(|s| s.stage == Stage::Routing).unwrap();
        assert_eq!(routing.verdict, Verdict::Blocked);
        let safety = r.stages.iter().find(|s| s.stage == Stage::Safety).unwrap();
        assert_eq!(safety.verdict, Verdict::NeedsInput);
        // Informs never change it; registry weights override a finding's severity.
        let info = [item("RATING_UNKNOWN", &["C1"])];
        assert_eq!(assess(&info, &ran, &[], &none).verdict, Verdict::Ready);
        let no_outline = Item::new("NO_OUTLINE", Severity::Warning, "x".into(), vec![], Stage::Placement);
        assert_eq!(no_outline.weight, Weight::Blocks);
    }

    #[test]
    fn accepted_warnings_lapse_when_their_object_changes() {
        let warn = [item("DECOUPLING_FAR", &["C3"])];
        let ran = [Check::ran("review", Stage::Placement)];
        let a = Acceptance {
            code: "DECOUPLING_FAR".into(),
            object: "C3".into(),
            reason: "the regulator's own capacitor sits beside it".into(),
            by: "owner".into(),
            at: "2026-12-01T00:00:00Z".into(),
            fingerprint: Some("aaa".into()),
        };
        let mut fp = BTreeMap::new();
        fp.insert("C3".to_owned(), "aaa".to_owned());
        let r = assess(&warn, &ran, std::slice::from_ref(&a), &fp);
        assert_eq!(r.verdict, Verdict::Ready);
        assert_eq!(r.accepted.len(), 1);
        fp.insert("C3".to_owned(), "bbb".to_owned());
        let r = assess(&warn, &ran, std::slice::from_ref(&a), &fp);
        assert_eq!(r.verdict, Verdict::Candidate);
        assert_eq!(r.lapsed.len(), 1);
        // A blocker cannot be accepted.
        let b = Acceptance {
            code: "NO_OUTLINE".into(),
            object: String::new(),
            ..a
        };
        let blocked = [Item::new(
            "NO_OUTLINE",
            Severity::Warning,
            "x".into(),
            vec![],
            Stage::Placement,
        )];
        assert_eq!(assess(&blocked, &ran, &[b], &fp).verdict, Verdict::Blocked);
    }

    #[test]
    fn kicad_checks_are_mapped_by_type() {
        assert_eq!(
            drc_entry("silk_over_copper", "warning").fix,
            "pcb_repair_plan or pcb_silk_tidy_plan"
        );
        assert_eq!(drc_entry("silk_over_copper", "warning").weight, Weight::Warns);
        assert_eq!(drc_entry("clearance", "error").weight, Weight::Blocks);
        assert_eq!(drc_entry("unconnected_items", "warning").weight, Weight::Blocks);
        assert_eq!(erc_entry("power_pin_not_driven", "error").stage, Stage::Schematic);
    }

    /// Names that look like codes but are not findings: environment variables, symbol and
    /// footprint names in examples, and error codes.
    const NOT_FINDINGS: &[&str] = &[
        "CARGO_PKG_NAME",
        "CARGO_PKG_VERSION",
        "CARGO_MANIFEST_DIR",
        "OUT_DIR",
        "KICAD_API_SOCKET",
        "KICAD_API_TOKEN",
        "KICAD_HOME",
        "KICAD_SYMBOL_DIR",
        "KICAD_FOOTPRINT_DIR",
        "KICAD_LIVE",
        "JAVA_HOME",
        "XDG_STATE_HOME",
        "THINGSVU_CONFIG",
        "THINGSVU_FREEROUTING",
        "THINGSVU_FREEROUTING_JAR",
        "THINGSVU_JAVA",
        "THINGSVU_LOG_DIR",
        "THINGSVU_NO_DIALOG",
        "THINGSVU_REGISTRY_DIR",
        "THINGSVU_JOURNAL",
        "THINGSVU_VIEWER",
        "TAMRA_VIEWERS_DIR",
        "FEATURE_UNAVAILABLE",
        "SCREAMING_SNAKE_CASE",
        "PWR_FLAG",
        "USB_P",
        "USB_N",
        "USB_A",
        "USB_C",
        "LED_PWR",
        "LDO_SOT",
        "JST_PH",
        "JST_PH_S",
        "JST_GH_SM",
        "SW_SPST_B3",
        "JST_SH",
        "JST_XH",
        "SW_SPST",
        "GND_1_1",
        "ESP32_S3_WROOM",
        "D_SMA",
        "D_SMB",
        "D_SMC",
        "AC_L",
        "AC_N",
        "BAT_P",
        "HV_BUS",
    ];

    fn sources(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                sources(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    out.push((p.display().to_string(), t));
                }
            }
        }
    }

    /// Every code any tool emits is in the registry, and every registered code is emitted
    /// somewhere: the registry cannot drift from the tools.
    #[test]
    fn registry_knows_every_emitted_code() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        for c in std::fs::read_dir(&crates).unwrap().flatten() {
            sources(&c.path().join("src"), &mut files);
        }
        assert!(files.len() > 50, "found {} source files", files.len());
        let mut emitted: BTreeMap<String, String> = BTreeMap::new();
        for (path, text) in &files {
            // This file's own tables and tests are not emitters.
            if path.ends_with("findings.rs") {
                continue;
            }
            // Test modules use codes in assertions; the code under test emits them.
            let body = text.split("#[cfg(test)]").next().unwrap_or(text);
            let bytes = body.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    let start = i + 1;
                    let mut j = start;
                    while j < bytes.len()
                        && (bytes[j].is_ascii_uppercase() || bytes[j].is_ascii_digit() || bytes[j] == b'_')
                    {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'"' && j > start {
                        let word = &body[start..j];
                        if word.contains('_')
                            && word.as_bytes()[0].is_ascii_uppercase()
                            && !word.starts_with('_')
                            && !word.ends_with('_')
                        {
                            emitted.entry(word.to_owned()).or_insert_with(|| path.clone());
                        }
                    }
                    i = j.max(i + 1);
                } else {
                    i += 1;
                }
            }
        }
        let unknown: Vec<String> = emitted
            .iter()
            .filter(|(c, _)| entry(c).is_none() && !NOT_FINDINGS.contains(&c.as_str()))
            .map(|(c, p)| format!("{c} (in {p})"))
            .collect();
        assert!(
            unknown.is_empty(),
            "codes emitted but not in findings::REGISTRY (add them, with stage, weight, and fix tool): {unknown:?}"
        );
        let unused: Vec<&str> = REGISTRY
            .iter()
            .map(|e| e.code)
            .filter(|c| c.contains('_') && !emitted.contains_key(*c))
            .collect();
        assert!(unused.is_empty(), "registered codes no tool emits: {unused:?}");
        let mut codes = BTreeSet::new();
        for e in REGISTRY {
            assert!(codes.insert(e.code), "{} is registered twice", e.code);
        }
    }
}
