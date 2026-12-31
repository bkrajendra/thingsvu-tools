// SPDX-License-Identifier: GPL-3.0-or-later
//! Stable domain model shared by the MCP server and every KiCad backend.
//!
//! Nothing here depends on how KiCad is reached (IPC, files, or CLI). Backends translate between
//! these types and KiCad's own representations.

pub mod annotate;
pub mod area_route;
pub mod arrange;
pub mod board;
pub mod board_detail;
pub mod board_edit;
pub mod bom;
pub mod capability;
pub mod changes;
pub mod circuit;
pub mod connectivity;
pub mod declutter;
pub mod diff_pairs;
pub mod edits;
pub mod estimates;
pub mod fab;
pub mod fab_package;
pub mod findings;
pub mod footprint;
pub mod footprint_edit;
pub mod footprint_update;
pub mod geometry;
pub mod hazards;
pub mod hierarchy;
pub mod identity;
pub mod ids;
pub mod impedance;
pub mod intent;
pub mod jlc;
pub mod layout;
pub mod layout_checks;
pub mod library_import;
pub mod mechanical;
pub mod net_tracks;
pub mod parts;
pub mod pin_net;
pub mod placement;
pub mod plan;
pub mod pockets;
pub mod ratings;
pub mod readability;
pub mod reconnect;
pub mod repair;
pub mod result;
pub mod routing;
pub mod rules;
pub mod schematic;
pub mod sheet;
pub mod sheet_edit;
pub mod shift;
pub mod silkscreen;
pub mod spokes;
pub mod stackup_edit;
pub mod stamp;
pub mod stitching;
pub mod text;
pub mod tidy;
pub mod track_edit;
pub mod validation;
pub mod wiring;
pub mod zone_edit;
pub mod zones;

pub use arrange::{plan_arrange, Mirror, PartEdit};
pub use capability::{Backend, Capability, CapabilitySet, Support};
pub use circuit::{CircuitSpec, ComponentSpec, NetSpec, PinRef};
pub use connectivity::{attach_power_pins, own_power_pins};
pub use declutter::plan_declutter;
pub use edits::{plan_draw, plan_edit_items, plan_labels, DrawItem, LabelAdd, LabelAt, LabelEdits};
pub use footprint::{plan_footprints, FootprintInfo, FootprintPad};
pub use geometry::{Dir, Nm, Orientation, Point, Rect, GRID};
pub use ids::{IdError, Kiid, LibraryId, LogicalId};
pub use layout::{is_ground_name, library_ids_for};
pub use plan::{
    plan_circuit, ExistingDocument, ExpectedNet, LibraryPin, LibrarySymbol, Operation, OperationCounts, OperationPlan,
};
pub use readability::Readability;
pub use result::{ErrorCode, MutationState, Origin, Provenance, ResultState, ToolError};
pub use schematic::{
    DesignJunction, DesignLabel, DesignNoConnect, DesignSymbol, DesignWire, NetInfo, NetPin, PinInfo, PointMm,
    SchematicDesign, SymbolInfo, SymbolPins,
};
pub use tidy::{
    design_library_ids, plan_reconnect, plan_reconnect_on, plan_tidy, plan_tidy_on, plan_tidy_with_hints, tidy_spec,
    LayoutHints, NearHint, PlaceHint, SheetScope,
};
pub use validation::{validate_circuit, Finding, Severity};
