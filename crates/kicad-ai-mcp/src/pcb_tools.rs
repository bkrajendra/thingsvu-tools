// SPDX-License-Identifier: GPL-3.0-or-later
//! The `pcb_*` tools: board sessions, reading, DRC, a render, a review, and updating the board from
//! the schematic (Phase 11).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kicad_domain::board::{place_rect, Board};
use kicad_domain::board_edit::{self, BoardEditPlan, BoardOp, HolePlacement, MoveRequest, OutlineRequest};
use kicad_domain::placement::{self, NearHint, PinnedPlace, PlaceHints, PlaceOptions};
use kicad_domain::{
    footprint_edit, footprint_update, routing, rules, silkscreen, spokes, stitching, track_edit, zone_edit, zones,
};
use kicad_domain::{ErrorCode, Origin, Point, Provenance, Rect, ToolError};
use kicad_session::{BoardSession, Provider};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, RoleServer};
use schemars::JsonSchema;
use serde::Deserialize;

use super::apply_tools::{bring_library_tables, drc_check, Target, Then};
use super::{envelope, provider_name, round2, KicadAiServer, ProviderArg};

#[path = "intent_tools.rs"]
pub(super) mod intent_tools;

#[path = "estimate_tools.rs"]
pub(super) mod estimate_tools;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbOpenArgs {
    /// Absolute path of the .kicad_pcb file. Required for headless and file; for gui it selects
    /// the board when the PCB editor has more than one open.
    #[serde(default)]
    pub pcb_path: Option<String>,
    /// headless: a private KiCad 11 server opens the board (reading, DRC, updating from the
    /// schematic). file: the file itself is read, KiCad 10 or 11 (reading, DRC, render, exports).
    /// gui: the PCB editor the user has open, after pressing "KiCad AI: connect" there.
    #[serde(default)]
    pub provider: ProviderArg,
    /// File provider only: the board's editor may have it open; nothing is written to the board or
    /// its project by this session.
    #[serde(default)]
    pub read_only: bool,
    /// Headless only: make an empty two-layer board at pcb_path (its folder must exist, and no
    /// board may be there), with a project of the same name when there is none, and open it.
    #[serde(default)]
    pub create: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbSaveArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Fill every pour again first, so the saved file has fresh copper (default false).
    #[serde(default)]
    pub refill_zones: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbSessionArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbCloseArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Close even if the board has unsaved changes (they are lost).
    #[serde(default)]
    pub discard_unsaved: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbFootprintsArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Include every pad (number, kind, place, net) of each footprint.
    #[serde(default)]
    pub include_pads: bool,
    /// `summary` (default) or `full`: every pad's shape, size, drill, and turn, the courtyard
    /// outline, and the footprint's text and fields with layer, size, place, and visibility.
    #[serde(default)]
    pub detail: Option<String>,
    /// Only these references (a full listing of a whole board is long).
    #[serde(default)]
    pub references: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbFootprintArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The footprint's reference, e.g. U1.
    pub reference: String,
    /// `summary` (default) or `full`, as in pcb_list_footprints.
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbDrawingsArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Only these layers, e.g. Edge.Cuts or F.SilkS.
    #[serde(default)]
    pub layers: Vec<String>,
    /// Only these kinds: line, rect, circle, arc, polygon, bezier, or text.
    #[serde(default)]
    pub kinds: Vec<String>,
    /// How many items to return (default 200, at most 1000).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbTracksArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Only items on this net.
    #[serde(default)]
    pub net: Option<String>,
    /// Only items on these nets; each also gets a line in by_net (track length, vias, layers,
    /// loose ends).
    #[serde(default)]
    pub nets: Vec<String>,
    /// Give only by_net, without the items: for the named nets, or for every net of the board.
    #[serde(default)]
    pub summary_only: bool,
    /// How many tracks to return (default 200, at most 1000).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbDrcArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Run in the background (Phase 19.10): returns a job at once; follow it with job_wait or
    /// job_status, stop it with job_cancel. For big boards and clients with short request timeouts.
    #[serde(default)]
    pub background: bool,
    /// Also compare the board with its schematic (parts, footprints, and nets that differ).
    #[serde(default)]
    pub schematic_parity: bool,
    /// Counts only (by type and severity), no violation list.
    #[serde(default)]
    pub summary_only: bool,
    /// List only this severity: error, warning, or exclusion.
    #[serde(default)]
    pub severity: Option<String>,
    /// List only these violation types, like `clearance` or `shorting_items`.
    #[serde(default)]
    pub types: Option<Vec<String>>,
    /// Most violations to list (default 100, at most 1000).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Refill the zones first, in the copy that is checked (default true), so stale fills do not
    /// show as clearance errors. The board in the editor is not changed.
    #[serde(default)]
    pub refill_zones: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbRenderArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Run in the background (Phase 19.10): returns a job at once; follow it with job_wait or
    /// job_status, stop it with job_cancel. For big boards and clients with short request timeouts.
    #[serde(default)]
    pub background: bool,
    /// top (default), bottom, left, right, front, or back.
    #[serde(default)]
    pub side: Option<String>,
    /// Image size in pixels (default 1600 x 900, at most 3200 x 2400).
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// "isometric" turns the board to -45, 0, 45 degrees in perspective; a quick angled look.
    #[serde(default)]
    pub view: Option<String>,
    /// Perspective instead of a flat (orthographic) view.
    #[serde(default)]
    pub perspective: Option<bool>,
    /// Turn the board about x, y, z, degrees (each -360 to 360), e.g. [-45, 0, 45].
    #[serde(default)]
    pub rotate: Option<Vec<f64>>,
    /// Camera zoom, 0.1 to 10 (default 1).
    #[serde(default)]
    pub zoom: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbReviewArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The board's schematic, to compare the two. Defaults to the .kicad_sch with the board's name
    /// next to it.
    #[serde(default)]
    pub schematic_path: Option<String>,
    /// Currents some nets carry, to check their track widths (IPC-2221).
    #[serde(default)]
    pub currents: Vec<CurrentArg>,
    /// The square size for the stitching check, mm (default 10).
    #[serde(default)]
    pub stitch_cell_mm: Option<f64>,
    /// How near a signal's layer change a via of the pour's net must be, mm (default 2).
    #[serde(default)]
    pub return_via_mm: Option<f64>,
    /// Keep the review's verdict in the project's journal.
    #[serde(default)]
    pub record: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CurrentArg {
    pub net: String,
    pub amps: f64,
    /// The temperature rise allowed, °C (default 10).
    #[serde(default)]
    pub temperature_rise_c: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbUpdateArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The schematic to update from. Defaults to the .kicad_sch with the board's name next to it.
    /// The file on disk is used, so save the schematic first.
    #[serde(default)]
    pub schematic_path: Option<String>,
    /// Also replace placed footprints whose schematic part names another footprint (default false:
    /// they are only listed in footprints_differ). Place, turn, side, lock, fields, and flags stay;
    /// tracks are not moved, so routing to a part with other pads may need redoing.
    #[serde(default)]
    pub swap_footprints: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbApplyArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    pub plan_id: String,
    /// Must be true: the user has reviewed the plan.
    pub confirm: bool,
    /// A new value per intended apply (8-128 characters).
    pub idempotency_key: String,
    /// Keep a board change that fails its read-back or makes DRC worse, to look at it. By default
    /// such a change is rolled back. (Not used for an update from the schematic.)
    #[serde(default)]
    pub keep_if_unverified: bool,
    /// Take a checkpoint of the project first, with this label (see checkpoint_create), so the
    /// change can be taken back with checkpoint_restore. Use it for anything that deletes.
    #[serde(default)]
    pub checkpoint: Option<String>,
    /// Save the board when the plan was applied and verified, its pours filled first.
    #[serde(default)]
    pub save: bool,
    /// Return the DRC violations that are new, for every kind of plan.
    #[serde(default)]
    pub check: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceArg {
    pub reference: String,
    pub x_mm: f64,
    pub y_mm: f64,
    /// Keeps its turn when left out.
    #[serde(default)]
    pub rotation_deg: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NearArg {
    pub reference: String,
    /// The footprint it should be near.
    pub target: String,
    /// Distance between the two anchors that is close enough, mm (default 5).
    #[serde(default)]
    pub max_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EdgeArg {
    pub reference: String,
    /// left, right, top, or bottom.
    pub edge: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SideArg {
    pub reference: String,
    /// front or back.
    pub side: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbPlaceArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Footprints that stay where they are (locked footprints and mounting holes always do).
    #[serde(default)]
    pub keep: Vec<String>,
    /// Footprints put exactly here (snapped to the grid), then left alone.
    #[serde(default)]
    pub place: Vec<PlaceArg>,
    /// Footprints that belong close to another one.
    #[serde(default)]
    pub near: Vec<NearArg>,
    /// Footprints that belong on one edge (connectors go to the nearest edge without a hint).
    #[serde(default)]
    pub edge: Vec<EdgeArg>,
    /// Footprints kept together, e.g. [["U2", "C7", "L1"]].
    #[serde(default)]
    pub groups: Vec<Vec<String>>,
    /// Footprints placed on the back (or front).
    #[serde(default)]
    pub side: Vec<SideArg>,
    /// Place only these; every other footprint stays where it is.
    #[serde(default)]
    pub only: Option<Vec<String>>,
    /// Also keep together the parts inside each rectangle drawn on the schematic (default true).
    #[serde(default)]
    pub use_schematic_blocks: Option<bool>,
    /// The board's schematic, for the blocks. Defaults to the .kicad_sch next to the board.
    #[serde(default)]
    pub schematic_path: Option<String>,
    /// Grid the places snap to, mm (default 0.5).
    #[serde(default)]
    pub grid_mm: Option<f64>,
    /// Space between a courtyard and the outline, mm (default 0.25; connectors may reach it).
    #[serde(default)]
    pub edge_clearance_mm: Option<f64>,
    /// Space kept between courtyards, mm (default 1), for reference text and routing.
    #[serde(default)]
    pub spacing_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutePointArg {
    /// A pad, REF.PAD (e.g. U1.2). Or give x_mm and y_mm.
    #[serde(default)]
    pub pad: Option<String>,
    #[serde(default)]
    pub x_mm: Option<f64>,
    #[serde(default)]
    pub y_mm: Option<f64>,
    /// The layer of the segment that leaves this point (F.Cu, B.Cu, ...). A change of layer puts a
    /// via here (none at a through-hole pad). On the last point it is the layer to end on: another
    /// layer than the track arrives on puts a via there.
    #[serde(default)]
    pub layer: Option<String>,
    /// Tie this point to the net's pour on another layer: puts a via here (none at a through-hole
    /// pad). The name of the pour's net, e.g. GND; it must be the route's net. Refused when no pour
    /// of the net covers the point. For a pad: two points, the pad and a place beside it with this.
    #[serde(default)]
    pub to_plane: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteArg {
    /// The net; taken from the pads when left out.
    #[serde(default)]
    pub net: Option<String>,
    /// Two or more points. With two and no layers on them, a path is found: straight, a 45°
    /// dogleg, or an L, on the asked layer or either outer layer.
    pub points: Vec<RoutePointArg>,
    /// The layer to route on (default: the pads' common layer, front first).
    #[serde(default)]
    pub layer: Option<String>,
    /// Track width, mm (default: the net class's).
    #[serde(default)]
    pub width_mm: Option<f64>,
    /// Diameter and drill of the vias of this route, mm (default: the net class's, each on its own).
    #[serde(default)]
    pub via_diameter_mm: Option<f64>,
    #[serde(default)]
    pub via_drill_mm: Option<f64>,
    /// Lock the tracks and vias this route makes, so a later rip-up (pcb_track_edit_plan) or
    /// autoroute keeps them.
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbRouteArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    pub routes: Vec<RouteArg>,
    /// What to do with a route that cannot keep its clearance: refuse (default) refuses the whole
    /// plan; skip plans the others and lists it under refused with the item in its way.
    #[serde(default)]
    pub on_conflict: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RectMm {
    pub min: XyMm,
    pub max: XyMm,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ZoneArg {
    /// The net to pour, e.g. GND.
    pub net: String,
    /// Copper layers (default: every copper layer of the board).
    #[serde(default)]
    pub layers: Option<Vec<String>>,
    /// An area other than the whole board: a rectangle in mm.
    #[serde(default)]
    pub rect: Option<RectMm>,
    /// Or a polygon, three or more corners in mm.
    #[serde(default)]
    pub polygon: Option<Vec<XyMm>>,
    /// Clearance to other nets, mm (default: the net class's).
    #[serde(default)]
    pub clearance_mm: Option<f64>,
    /// Thinnest copper the fill keeps, mm (default 0.25).
    #[serde(default)]
    pub min_width_mm: Option<f64>,
    /// How pads of the net connect: thermal (default), solid, none, or pth_thermal (thermal for
    /// through-hole pads, solid for the others).
    #[serde(default)]
    pub pad_connection: Option<String>,
    /// Thermal relief gap and spoke width, mm (default 0.5 each).
    #[serde(default)]
    pub thermal_gap_mm: Option<f64>,
    #[serde(default)]
    pub spoke_width_mm: Option<f64>,
    /// Higher fills first where zones of different nets overlap (default 0).
    #[serde(default)]
    pub priority: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    /// Replace the zones this net already has on these layers.
    #[serde(default)]
    pub replace: bool,
    /// What a refill does with pieces of the pour that connect to nothing: "remove" (default),
    /// "keep", or remove those below `islands_below_mm2`.
    #[serde(default)]
    pub islands: Option<String>,
    #[serde(default)]
    pub islands_below_mm2: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbZoneArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    #[serde(default)]
    pub zones: Vec<ZoneArg>,
    /// How pours connect to single pads, overriding the pour's own setting: inherited (the pour's),
    /// none, thermal, full, or pth_thermal (thermal only for through-hole pads). Applied with the
    /// pours, as pcb_footprint_edit_plan's zone_connection.
    #[serde(default)]
    pub pad_connections: Vec<PadConnectionArg>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PadConnectionArg {
    /// The pad as REF.PAD, e.g. U1.2 (every pad with that number).
    pub pad: String,
    #[serde(default)]
    pub connection: Option<String>,
    /// The turn of the pad's thermal spokes, degrees: 45 gives an X, 90 a +.
    #[serde(default)]
    pub spoke_angle_deg: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ZoneEditArg {
    /// The pour's name or id (pcb_zone_edit_plan without zones lists them), or its net when the net
    /// has only one pour.
    pub zone: String,
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// The copper layers it is on from now on.
    #[serde(default)]
    pub layers: Option<Vec<String>>,
    /// A new outline: a rectangle in mm.
    #[serde(default)]
    pub rect: Option<RectMm>,
    /// Or a polygon, three or more corners in mm.
    #[serde(default)]
    pub polygon: Option<Vec<XyMm>>,
    /// Or the whole board.
    #[serde(default)]
    pub whole_board: bool,
    #[serde(default)]
    pub clearance_mm: Option<f64>,
    #[serde(default)]
    pub min_width_mm: Option<f64>,
    /// thermal, solid, none, or pth_thermal.
    #[serde(default)]
    pub pad_connection: Option<String>,
    #[serde(default)]
    pub thermal_gap_mm: Option<f64>,
    #[serde(default)]
    pub spoke_width_mm: Option<f64>,
    #[serde(default)]
    pub priority: Option<u32>,
    /// remove, keep, or below_area with islands_below_mm2.
    #[serde(default)]
    pub islands: Option<String>,
    #[serde(default)]
    pub islands_below_mm2: Option<f64>,
    /// Change it although it is locked.
    #[serde(default)]
    pub allow_locked: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbZoneEditArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The pours to change; only what is given changes. Left out, the pours are listed with their
    /// settings and nothing is planned.
    #[serde(default)]
    pub zones: Vec<ZoneEditArg>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbAutorouteArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Run in the background (Phase 19.8): returns a job at once, whose progress (the routing pass
    /// and connections left) job_status and job_wait show; job_wait returns the plan when it is
    /// done, and job_cancel ends the router. Without it, the call waits for the router and reports
    /// progress to clients that ask for it (an MCP progress token); a client's cancel ends the router.
    #[serde(default)]
    pub background: bool,
    /// Route by the board's intent (Phase 20.4, pcb_intent_plan): every differential pair with
    /// intent must already be routed (pcb_diff_pair_plan) and locked, or the plan is refused with
    /// the pairs to route; pairs and plane nets are left alone, the rest routed at its classes'
    /// widths; length classes are named for pcb_length_match_plan afterwards.
    #[serde(default)]
    pub by_intent: bool,
    /// Most routing passes (default 20, 1 to 200).
    #[serde(default)]
    pub passes: Option<u32>,
    /// Stop the router after this many seconds (default 120, 10 to 900). It then writes what it has
    /// routed, which can take up to 45 s more; the plan is marked partial and lists the connections
    /// left. A router that does not stop by then is ended with everything it started.
    #[serde(default)]
    pub time_limit_s: Option<u64>,
    /// Run Freerouting's optimizer after the routing passes (default false). It shortens and
    /// straightens tracks but takes long on dense boards; the time limit ends it too.
    #[serde(default)]
    pub optimize: Option<bool>,
    /// Route only these nets; every other net is left as it is (its tracks stay, its pads are
    /// obstacles). Default: every net.
    #[serde(default)]
    pub nets: Vec<String>,
    /// Do not route these nets (they stay as they are).
    #[serde(default)]
    pub exclude_nets: Vec<String>,
    /// Tracks and vias already on the board stay as they are and the router routes what is left
    /// (default true). With false the router starts the nets it routes from nothing: their
    /// unlocked tracks and vias are ripped up and drawn again (locked ones always stay).
    #[serde(default)]
    pub keep_existing: Option<bool>,
    /// Reroute only this rectangle, mm: the router may draw only inside it, and everything outside
    /// stays the very item it was. It first keeps the tracks that are there; if that leaves
    /// something open, the unlocked tracks (both ends inside) and vias in it are taken out and drawn
    /// again in a second run, each run with its own time_limit_s. For the last open connections of a
    /// board: the plan is refused unless it leaves fewer open than there are now. nets and exclude_nets narrow which nets it may take out and route
    /// (exclude a net that a pour connects, such as GND).
    #[serde(default)]
    pub area: Option<RectMm>,
}

/// A routed session waiting to be imported.
#[derive(Clone)]
pub struct PendingSession {
    pub ses: PathBuf,
    pub dir: PathBuf,
    /// Nets the session routes.
    pub nets: Vec<String>,
    /// For a reroute of one rectangle: it, and the change to make instead of the import.
    pub area: Option<(Rect, Box<BoardEditPlan>)>,
}

/// What a pending board plan does.
pub enum PendingWork {
    /// An update of the board from the schematic.
    Update {
        netlist: PathBuf,
        schematic: PathBuf,
        /// Replace placed footprints the schematic names differently.
        swap: bool,
    },
    /// An outline or moves (Phase 12).
    Edit(Box<BoardEditPlan>),
    /// A routed Specctra session (12.7).
    Autoroute(PendingSession),
    /// Changes to the design rules (14.3).
    Rules(Box<rules::RulesPlan>),
    /// A new stackup (19.2).
    Stackup(Box<kicad_domain::stackup_edit::StackupTarget>),
    /// Intent and the rules it implies (20.2).
    Intent(Box<intent_tools::IntentPending>),
}

/// A board plan waiting to be applied.
pub struct PendingUpdate {
    pub session_id: String,
    pub fingerprint: String,
    pub applied_with: Option<String>,
    pub work: PendingWork,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StackupPresetArg {
    /// KiCad's default: 1 oz copper on a 1.51 mm FR-4 core.
    #[serde(rename = "two_layer_1_6")]
    TwoLayer1_6,
    /// 1 oz outer, 0.5 oz inner, two 0.21 mm 7628 prepregs around a 1.065 mm core.
    #[serde(rename = "four_layer_1_6")]
    FourLayer1_6,
    /// 1 oz outer, 0.5 oz inner, 0.1 mm prepregs and two cores.
    #[serde(rename = "six_layer_1_6")]
    SixLayer1_6,
}

impl From<StackupPresetArg> for kicad_domain::stackup_edit::Preset {
    fn from(p: StackupPresetArg) -> Self {
        match p {
            StackupPresetArg::TwoLayer1_6 => Self::TwoLayer1_6,
            StackupPresetArg::FourLayer1_6 => Self::FourLayer1_6,
            StackupPresetArg::SixLayer1_6 => Self::SixLayer1_6,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DielectricArgs {
    /// Which dielectric, counted from 0 at the top (between F.Cu and the next copper).
    pub index: usize,
    #[serde(default)]
    pub thickness_mm: Option<f64>,
    #[serde(default)]
    pub epsilon_r: Option<f64>,
    #[serde(default)]
    pub loss_tangent: Option<f64>,
    #[serde(default)]
    pub material: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbStackupArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Start from a preset instead of the board's stackup.
    #[serde(default)]
    pub preset: Option<StackupPresetArg>,
    /// The number of copper layers (even, 2 to 32).
    #[serde(default)]
    pub copper_layers: Option<usize>,
    #[serde(default)]
    pub outer_copper_oz: Option<f64>,
    #[serde(default)]
    pub inner_copper_oz: Option<f64>,
    #[serde(default)]
    pub dielectrics: Vec<DielectricArgs>,
    /// The copper finish, e.g. ENIG, HAL SnPb, HAL lead-free, Immersion tin, OSP.
    #[serde(default)]
    pub finish: Option<String>,
    /// The finished board thickness to check the layers against.
    #[serde(default)]
    pub target_thickness_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct XyMm {
    pub x_mm: f64,
    pub y_mm: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbOutlineArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Board width and height in mm. Leave both out to fit the outline around the footprints.
    #[serde(default)]
    pub width_mm: Option<f64>,
    #[serde(default)]
    pub height_mm: Option<f64>,
    /// Top-left corner of a sized outline, in mm. Default: centred on the footprints.
    #[serde(default)]
    pub origin: Option<XyMm>,
    /// Margin around the footprints for a fitted outline (default 2 mm).
    #[serde(default)]
    pub margin_mm: Option<f64>,
    /// Corner radius in mm (default 0, square corners).
    #[serde(default)]
    pub corner_radius_mm: Option<f64>,
    /// Replace the outline the board already has (its Edge.Cuts drawings are deleted).
    #[serde(default)]
    pub replace: bool,
    /// Mounting holes: "none" (default) or "corners" (one in each corner, hole_inset_mm from both
    /// edges). Or give hole_positions instead.
    #[serde(default)]
    pub mounting_holes: Option<String>,
    /// Hole centres in mm, inside the outline.
    #[serde(default)]
    pub hole_positions: Option<Vec<XyMm>>,
    /// How far a corner hole's centre is from both edges (default 4 mm).
    #[serde(default)]
    pub hole_inset_mm: Option<f64>,
    /// The hole footprint, Library:Name (default MountingHole:MountingHole_3.2mm_M3).
    #[serde(default)]
    pub hole_footprint: Option<String>,
    /// Grid the corners and holes snap to, in mm (default 0.5; 0 for none).
    #[serde(default)]
    pub grid_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveArg {
    /// The footprint's reference, e.g. U1.
    pub reference: String,
    /// Absolute place of the footprint's anchor, in mm.
    #[serde(default)]
    pub x_mm: Option<f64>,
    #[serde(default)]
    pub y_mm: Option<f64>,
    /// Or an offset from where it is, in mm.
    #[serde(default)]
    pub dx_mm: Option<f64>,
    #[serde(default)]
    pub dy_mm: Option<f64>,
    /// Absolute turn in degrees, counter-clockwise on screen.
    #[serde(default)]
    pub rotation_deg: Option<f64>,
    /// Or a turn added to the current one.
    #[serde(default)]
    pub rotate_by_deg: Option<f64>,
    /// "front" or "back"; a change flips the footprint as KiCad does.
    #[serde(default)]
    pub side: Option<String>,
    /// Lock (true) or unlock (false) the footprint.
    #[serde(default)]
    pub lock: Option<bool>,
    /// Move it although it is locked. Locked footprints are refused otherwise.
    #[serde(default)]
    pub allow_locked: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttributeArg {
    /// The footprint's reference, e.g. H1.
    pub reference: String,
    /// Do not populate: kept off the assembly.
    #[serde(default)]
    pub dnp: Option<bool>,
    /// Left out of the BOM.
    #[serde(default)]
    pub exclude_from_bom: Option<bool>,
    /// Left out of the position (pick-and-place) file.
    #[serde(default)]
    pub exclude_from_pos: Option<bool>,
    /// Has no part in the schematic.
    #[serde(default)]
    pub board_only: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbAttributesArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Footprints to change; an attribute left out stays as it is.
    #[serde(default)]
    pub footprints: Vec<AttributeArg>,
    /// Also mark every mounting hole as board only and left out of the BOM and the position file.
    #[serde(default)]
    pub mounting_holes: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PadEditArg {
    /// The pad's number, e.g. "1". Every pad of the footprint with that number is changed.
    pub number: String,
    /// The hole's diameter, mm (a through-hole pad only). With drill_height_mm the hole is a slot.
    #[serde(default)]
    pub drill_mm: Option<f64>,
    /// A slot's height, mm; needs drill_mm as its width.
    #[serde(default)]
    pub drill_height_mm: Option<f64>,
    /// The copper's width and height before the pad is turned, mm (give both).
    #[serde(default)]
    pub width_mm: Option<f64>,
    #[serde(default)]
    pub height_mm: Option<f64>,
    /// How a zone connects: inherited, none, thermal, full, or pth_thermal.
    #[serde(default)]
    pub zone_connection: Option<String>,
    /// The turn of the pad's thermal spokes, degrees: 45 gives an X, 90 a +.
    #[serde(default)]
    pub spoke_angle_deg: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelActionArg {
    #[default]
    Set,
    Add,
    Remove,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelEditArg {
    /// set (default: change a model, or add one to a footprint that has none), add, or remove.
    #[serde(default)]
    pub action: ModelActionArg,
    /// Which of the footprint's models, from 1 (pcb_list_footprints detail: full lists them). Only
    /// needed when it has more than one.
    #[serde(default)]
    pub index: Option<usize>,
    /// The model file, .step or .wrl, best as ${KIPRJMOD}/... for a file in the project.
    #[serde(default)]
    pub file: Option<String>,
    /// From the footprint's origin, mm: x right, y up (KiCad's 3D axes), z away from the board.
    #[serde(default)]
    pub offset_mm: Option<[f64; 3]>,
    /// Turn around x, y, and z, degrees.
    #[serde(default)]
    pub rotation_deg: Option<[f64; 3]>,
    #[serde(default)]
    pub scale: Option<[f64; 3]>,
    #[serde(default)]
    pub visible: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextEditArg {
    /// "reference" or "value".
    pub field: String,
    /// F.SilkS, B.SilkS, F.Fab, B.Fab, F.CrtYd, B.CrtYd, F.Adhes, B.Adhes, F.Cu, or B.Cu.
    #[serde(default)]
    pub layer: Option<String>,
    /// Character height, mm (the width follows).
    #[serde(default)]
    pub height_mm: Option<f64>,
    /// Stroke width, mm.
    #[serde(default)]
    pub thickness_mm: Option<f64>,
    /// Absolute place on the board, mm (give both).
    #[serde(default)]
    pub x_mm: Option<f64>,
    #[serde(default)]
    pub y_mm: Option<f64>,
    /// Or an offset from where it is, mm (one alone is fine; the other is 0).
    #[serde(default)]
    pub dx_mm: Option<f64>,
    #[serde(default)]
    pub dy_mm: Option<f64>,
    /// Turn on the board, degrees counter-clockwise on screen.
    #[serde(default)]
    pub angle_deg: Option<f64>,
    /// Show (true) or hide (false) it.
    #[serde(default)]
    pub visible: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintEditArg {
    /// The footprint's reference, e.g. J1.
    pub reference: String,
    #[serde(default)]
    pub pads: Vec<PadEditArg>,
    #[serde(default)]
    pub texts: Vec<TextEditArg>,
    /// Its 3D models: file, offset, rotation, scale, visibility; add or remove one.
    #[serde(default)]
    pub models: Vec<ModelEditArg>,
    /// Edit it although it is locked.
    #[serde(default)]
    pub allow_locked: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbFootprintEditArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    pub footprints: Vec<FootprintEditArg>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintUpdateArg {
    /// The footprint's reference, e.g. J1.
    pub reference: String,
    /// Another library footprint to put in its place, as Library:Name (from fp_search). Left out,
    /// the footprint takes its own library copy again.
    #[serde(default)]
    pub footprint: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbFootprintUpdateArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    #[serde(default)]
    pub footprints: Vec<FootprintUpdateArg>,
    /// Also every footprint DRC finds different from its library copy (lib_footprint_mismatch).
    #[serde(default)]
    pub mismatched: bool,
    /// Update locked footprints too.
    #[serde(default)]
    pub allow_locked: bool,
    /// Go ahead when a pad on a net has no pad of its number in the new footprint (that connection
    /// is lost).
    #[serde(default)]
    pub allow_removed_pads: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SilkTextArg {
    /// One line of text, e.g. "V1.0" or "GND".
    pub text: String,
    /// The text's centre on the board, mm.
    pub x_mm: f64,
    pub y_mm: f64,
    /// F.SilkS (default), B.SilkS, F.Cu, B.Cu, F.Fab, or B.Fab. Back-side text is mirrored.
    #[serde(default)]
    pub layer: Option<String>,
    /// Character height, mm (default 1.0).
    #[serde(default)]
    pub height_mm: Option<f64>,
    /// Stroke width, mm (default 0.15).
    #[serde(default)]
    pub thickness_mm: Option<f64>,
    /// Turn, degrees counter-clockwise on screen (default 0).
    #[serde(default)]
    pub angle_deg: Option<f64>,
    /// Copper text only: cut the text out of a filled box.
    #[serde(default)]
    pub knockout: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbSilkArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Text to add.
    #[serde(default)]
    pub add: Vec<SilkTextArg>,
    /// Board text to remove, by id (pcb_list_drawings with kinds: ["text"]).
    #[serde(default)]
    pub remove: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbSilkTidyArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Only these footprints' text (default: every footprint).
    #[serde(default)]
    pub references: Vec<String>,
    /// Place every reference again, not only those with a problem.
    #[serde(default)]
    pub all: bool,
    /// Space kept to pads, other text, and the board edge, mm (default 0.2).
    #[serde(default)]
    pub gap_mm: Option<f64>,
    /// Also move values that are on the silkscreen (default true).
    #[serde(default)]
    pub values: Option<bool>,
    /// Move text of locked footprints too.
    #[serde(default)]
    pub allow_locked: bool,
    /// Also try each text turned by a quarter (default false).
    #[serde(default)]
    pub turn: bool,
    /// Where a text fits nowhere at its size, make it smaller, down to this height (default: sizes
    /// stay). Most fabs print 0.8 mm and more.
    #[serde(default)]
    pub min_height_mm: Option<f64>,
    /// Hide text that has a problem and fits nowhere (default false: it stays and is listed).
    #[serde(default)]
    pub hide_unplaced: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbStitchArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The net to stitch (default GND).
    #[serde(default)]
    pub net: Option<String>,
    /// "grid" (default) or "edge".
    #[serde(default)]
    pub pattern: Option<String>,
    /// Distance between vias, mm (default 5).
    #[serde(default)]
    pub pitch_mm: Option<f64>,
    /// Edge pattern: how far in from the board edge the row runs, mm (default 1).
    #[serde(default)]
    pub inset_mm: Option<f64>,
    /// Only inside this rectangle (default: the whole board).
    #[serde(default)]
    pub area: Option<RectMm>,
    #[serde(default)]
    pub via_diameter_mm: Option<f64>,
    #[serde(default)]
    pub via_drill_mm: Option<f64>,
    /// Vias may go under parts (inside courtyards).
    #[serde(default)]
    pub under_parts: bool,
    /// Lock the vias, so a rip-up or autoroute keeps them.
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbConnectivityArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Only these nets (default: every net with copper).
    #[serde(default)]
    pub nets: Vec<String>,
    /// List every net, not only those that fall apart.
    #[serde(default)]
    pub all: bool,
    /// Also count the thermal spokes of the pads (of these nets, when nets are given).
    #[serde(default)]
    pub spokes: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClassTargetArg {
    /// A net class name (pcb_rules lists them).
    pub net_class: String,
    /// The single-ended impedance its tracks should have, ohms.
    #[serde(default)]
    pub single_ended_ohms: Option<f64>,
    /// The differential impedance its pairs should have (its diff pair width and gap), ohms.
    #[serde(default)]
    pub differential_ohms: Option<f64>,
    /// How far off still passes, percent (default 10).
    #[serde(default)]
    pub tolerance_pct: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbImpedanceArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Copper layers to work on (default every copper layer).
    #[serde(default)]
    pub layers: Vec<String>,
    /// A track width to evaluate, mm.
    #[serde(default)]
    pub width_mm: Option<f64>,
    /// The gap of a pair, mm (with width_mm: its differential impedance; with diff_target_ohms:
    /// the width that gives it).
    #[serde(default)]
    pub gap_mm: Option<f64>,
    /// The width that gives this single-ended impedance, per layer.
    #[serde(default)]
    pub target_ohms: Option<f64>,
    /// The width (at gap_mm, default 0.2) or, with width_mm, the gap that gives this differential
    /// impedance, per layer.
    #[serde(default)]
    pub diff_target_ohms: Option<f64>,
    /// Check net classes against targets.
    #[serde(default)]
    pub targets: Vec<ClassTargetArg>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbDiffPairsArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Only these pairs (a base name like /USB_D, or either net); default every pair.
    #[serde(default)]
    pub pairs: Vec<String>,
    /// The length mismatch allowed, mm (default 0.15).
    #[serde(default)]
    pub max_skew_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PairThroughArg {
    /// The part in the P side: "R29" for a part with two pads, or "L1.1.4" for the way through one
    /// with more (in at pad 1, out at pad 4).
    pub p: String,
    /// The part in the N side, the same way.
    pub n: String,
    /// Points the centre line passes through after these parts, mm (see through).
    #[serde(default)]
    pub waypoints: Vec<XyMm>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbDiffPairPlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The pair: a base name like /USB_D, or either net.
    pub pair: String,
    /// The pads the pair starts at, as [P pad, N pad], e.g. ["J1.2", "J1.3"].
    pub start: Vec<String>,
    /// The pads it ends at, as [P pad, N pad] (after series parts, on the nets those lead to).
    pub end: Vec<String>,
    /// Points the centre line passes through between the two ends, mm (turns of 90° or less). With
    /// through, the points before the first series parts.
    #[serde(default)]
    pub waypoints: Vec<XyMm>,
    /// Series parts the pair goes through on its way, in order (termination resistors, coupling
    /// capacitors, a common-mode choke), e.g. [{"p": "R29", "n": "R30"}]. Each section between them
    /// is routed as a pair, on the nets the parts lead to, and the lengths are matched over the
    /// whole path: a meander makes up a difference above max_skew_mm. With two or more waypoints a
    /// section runs together exactly from the first to the last of them, and each pad is joined to
    /// its end of that run by its own short lead, which may pass between the pads of the other
    /// side's part: end the run beside the parts.
    #[serde(default)]
    pub through: Vec<PairThroughArg>,
    /// The length difference allowed between the two sides, mm (default 0.15).
    #[serde(default)]
    pub max_skew_mm: Option<f64>,
    /// The layer (default F.Cu). The pair stays on it.
    #[serde(default)]
    pub layer: Option<String>,
    /// Track width and gap, mm (default the net class's diff pair width and gap).
    #[serde(default)]
    pub width_mm: Option<f64>,
    #[serde(default)]
    pub gap_mm: Option<f64>,
    /// Lock the tracks, so an autoroute keeps them.
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbLengthMatchArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// A pair to match its two sides (a base name or either net).
    #[serde(default)]
    pub pair: Option<String>,
    /// Or one net, brought up to target_length_mm.
    #[serde(default)]
    pub net: Option<String>,
    #[serde(default)]
    pub target_length_mm: Option<f64>,
    /// The tallest bump, mm (default 1.0).
    #[serde(default)]
    pub max_amplitude_mm: Option<f64>,
    /// The length of each bump's top and gap, mm (default three track widths, at least 0.3).
    #[serde(default)]
    pub pitch_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackSelectArg {
    /// Only these nets.
    #[serde(default)]
    pub nets: Vec<String>,
    /// Only these copper layers (vias are on every layer, so a layer does not narrow them).
    #[serde(default)]
    pub layers: Vec<String>,
    /// Only items inside this rectangle (a track when both its ends are).
    #[serde(default)]
    pub area: Option<RectMm>,
    /// Only these tracks and vias, by id (from pcb_list_tracks). A locked item is deleted or
    /// re-widened only when it is named here.
    #[serde(default)]
    pub ids: Vec<String>,
    /// Include tracks (default true).
    #[serde(default)]
    pub tracks: Option<bool>,
    /// Include vias (default true).
    #[serde(default)]
    pub vias: Option<bool>,
    /// Every track and via on the board, as an explicit choice.
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbTrackEditArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Which tracks and vias. Needed with an action.
    #[serde(default)]
    pub select: Option<TrackSelectArg>,
    /// delete, set_width (with width_mm), lock, or unlock.
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub width_mm: Option<f64>,
    /// Clean-ups, on the whole board and never on locked items: any of `dangling_vias`,
    /// `zero_length`, `duplicates`.
    #[serde(default)]
    pub cleanup: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbRulesArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetClassArg {
    /// The class name. A class that does not exist is created (give at least one value); `Default` is
    /// changed in place.
    pub name: String,
    #[serde(default)]
    pub clearance_mm: Option<f64>,
    #[serde(default)]
    pub track_width_mm: Option<f64>,
    #[serde(default)]
    pub via_diameter_mm: Option<f64>,
    #[serde(default)]
    pub via_drill_mm: Option<f64>,
    #[serde(default)]
    pub diff_pair_width_mm: Option<f64>,
    #[serde(default)]
    pub diff_pair_gap_mm: Option<f64>,
    /// Lower numbers win when a net is in more than one class.
    #[serde(default)]
    pub priority: Option<i32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssignArg {
    /// A net on the board, e.g. GND or /VBUS. Or a pattern, not both.
    #[serde(default)]
    pub net: Option<String>,
    /// A wildcard pattern over net names: `*` for any run, `?` for one character (e.g. `/VBUS*`).
    #[serde(default)]
    pub pattern: Option<String>,
    /// The net class they go in.
    pub class: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MinimumsArg {
    #[serde(default)]
    pub clearance_mm: Option<f64>,
    #[serde(default)]
    pub track_width_mm: Option<f64>,
    /// Smallest via (copper) diameter.
    #[serde(default)]
    pub via_diameter_mm: Option<f64>,
    /// Smallest via ring: (diameter - drill) / 2.
    #[serde(default)]
    pub via_annular_mm: Option<f64>,
    /// Smallest drilled hole.
    #[serde(default)]
    pub through_hole_mm: Option<f64>,
    #[serde(default)]
    pub hole_to_hole_mm: Option<f64>,
    /// Copper to the board edge.
    #[serde(default)]
    pub copper_edge_mm: Option<f64>,
    /// Copper to a hole.
    #[serde(default)]
    pub hole_clearance_mm: Option<f64>,
    #[serde(default)]
    pub silk_clearance_mm: Option<f64>,
    /// Fewest thermal spokes a pad gets from a pour, 0 to 4 (DRC: starved_thermal).
    #[serde(default)]
    pub thermal_spokes: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaskPasteArg {
    /// How far the solder mask opening reaches past a pad.
    #[serde(default)]
    pub mask_expansion_mm: Option<f64>,
    /// The narrowest mask web between two openings.
    #[serde(default)]
    pub mask_min_width_mm: Option<f64>,
    #[serde(default)]
    pub mask_to_copper_mm: Option<f64>,
    /// Paste margin (negative shrinks the stencil opening).
    #[serde(default)]
    pub paste_margin_mm: Option<f64>,
    /// Paste margin as a fraction of the pad (-0.1 is 10 % smaller).
    #[serde(default)]
    pub paste_margin_ratio: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbRulesPlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Net classes to create or change (only the values given change).
    #[serde(default)]
    pub net_classes: Vec<NetClassArg>,
    /// Net classes to remove (their assignments go with them). Not `Default`.
    #[serde(default)]
    pub remove_net_classes: Vec<String>,
    /// Which nets go in which class, by name or by pattern.
    #[serde(default)]
    pub assign: Vec<AssignArg>,
    /// Nets or patterns whose assignment is removed.
    #[serde(default)]
    pub unassign: Vec<String>,
    /// The board's minimums (what DRC enforces whatever the classes say).
    #[serde(default)]
    pub minimums: Option<MinimumsArg>,
    /// Solder mask and paste margins (live sessions only).
    #[serde(default)]
    pub mask_paste: Option<MaskPasteArg>,
    /// Custom DRC rules (.kicad_dru), added or put in place of the rule of the same name.
    #[serde(default)]
    pub custom_rules: Vec<CustomRuleArg>,
    /// Names of custom rules to remove.
    #[serde(default)]
    pub remove_custom_rules: Vec<String>,
    /// DRC check (as DRC reports it, e.g. silk_edge_clearance) → error, warning, or ignore.
    #[serde(default)]
    pub severities: BTreeMap<String, String>,
    /// Predefined track widths to offer in the editor, in mm.
    #[serde(default)]
    pub track_sizes_mm: Vec<f64>,
    /// Predefined vias to offer in the editor.
    #[serde(default)]
    pub via_sizes: Vec<ViaSizeArg>,
    /// Copper layer → signal, power, mixed, or jumper, e.g. {"In1.Cu": "power"}: a router keeps
    /// signals off a power layer. Not in a gui session; the board must have no unsaved changes, and
    /// applying saves it.
    #[serde(default)]
    pub layer_types: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CustomRuleArg {
    /// The rule's name; rules the tools derive start with `thingsvu:`.
    pub name: String,
    /// KiCad's rule condition, strings in single quotes, e.g. `A.NetClass == 'Power'` or
    /// `A.NetName == '/USB_D+'`. KiCad checks it; one it cannot parse is refused.
    pub condition: String,
    /// `outer`, `inner`, or a layer name such as `F.Cu`; default every layer.
    #[serde(default)]
    pub layer: Option<String>,
    pub constraints: Vec<RuleConstraintArg>,
    /// error, warning, or ignore; default the check's own severity.
    #[serde(default)]
    pub severity: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleConstraintArg {
    /// clearance, track_width, length, skew, diff_pair_gap, diff_pair_uncoupled, via_count,
    /// via_diameter, hole_size, hole_clearance, edge_clearance, annular_width, connection_width,
    /// silk_clearance, or courtyard_clearance.
    pub kind: String,
    /// In mm (a via_count is a plain number).
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub opt: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViaSizeArg {
    pub diameter_mm: f64,
    pub drill_mm: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbMoveArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    pub moves: Vec<MoveArg>,
    /// Grid absolute places snap to, in mm (default 0.5; 0 for none). Offsets are not snapped.
    #[serde(default)]
    pub grid_mm: Option<f64>,
}

fn mm(v: i64) -> f64 {
    round2(v as f64 / 1e6)
}

fn pt(p: Point) -> serde_json::Value {
    serde_json::json!({ "x": mm(p.x.0), "y": mm(p.y.0) })
}

fn rect(r: Rect) -> serde_json::Value {
    serde_json::json!({ "min": pt(r.min), "max": pt(r.max), "width": mm(r.width().0), "height": mm(r.height().0) })
}

pub(super) fn board_provenance(board: &BoardSession) -> Vec<Provenance> {
    vec![Provenance {
        origin: match board.provider() {
            Provider::File => Origin::ProjectFile,
            _ => Origin::KicadIpc,
        },
        kicad_version: Some(board.kicad_version().to_owned()),
        provider: Some(provider_name(board.provider()).into()),
        document: Some(board.document_path().display().to_string()),
        revision: None,
    }]
}

/// A fingerprint of what is on the board, so a plan made earlier can be told from a stale one.
fn fingerprint(board: &Board) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for f in &board.footprints {
        (
            &f.reference,
            &f.lib_id,
            f.position.x.0,
            f.position.y.0,
            f.layer.as_str(),
            (f.rotation_deg * 1000.0).round() as i64,
            f.locked,
            (f.dnp, f.exclude_from_bom, f.exclude_from_pos, f.board_only),
        )
            .hash(&mut h);
        for p in &f.pads {
            (&p.number, &p.net).hash(&mut h);
        }
    }
    board.tracks.len().hash(&mut h);
    board.vias.len().hash(&mut h);
    for t in &board.tracks {
        (&t.id, t.width.0, t.locked).hash(&mut h);
    }
    for v in &board.vias {
        (&v.id, v.locked).hash(&mut h);
    }
    board.zones.len().hash(&mut h);
    for e in &board.edges {
        (&e.id, e.locked).hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// A copy of a snapshot whose 3D models are found: `${KIPRJMOD}` in a model's path means the folder
/// of the project, and a snapshot lies elsewhere, so the real folder is written in. In a folder of
/// its own beside `copy`, with the project file; not for DRC, which compares footprints with their
/// library.
pub(super) fn with_project_models(copy: &Path, document: &Path) -> Result<PathBuf, ToolError> {
    let failed = |e: std::io::Error| ToolError::new(ErrorCode::KicadError, format!("cannot copy the board: {e}"));
    let text = std::fs::read_to_string(copy).map_err(failed)?;
    let (Some(project), Some(dir), Some(name)) = (document.parent(), copy.parent(), copy.file_name()) else {
        return Ok(copy.to_path_buf());
    };
    let Some(text) = project_models_in(&text, project) else {
        return Ok(copy.to_path_buf());
    };
    let dir = dir.join("with-models");
    std::fs::create_dir_all(&dir).map_err(failed)?;
    let target = dir.join(name);
    std::fs::write(&target, text).map_err(failed)?;
    let settings = copy.with_extension("kicad_pro");
    if settings.is_file() {
        std::fs::copy(&settings, target.with_extension("kicad_pro")).map_err(failed)?;
    }
    Ok(target)
}

/// `text` with the project folder in place of `${KIPRJMOD}` in every `(model "...")`; none when no
/// model has it.
fn project_models_in(text: &str, project: &Path) -> Option<String> {
    let folder = project.display().to_string().replace('\\', "/").replace('"', "\\\"");
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut rest = text;
    while let Some(i) = rest.find("(model \"") {
        let start = i + "(model \"".len();
        let end = start + rest[start..].find('"')?;
        let path = &rest[start..end];
        out.push_str(&rest[..start]);
        changed |= path.contains("${KIPRJMOD}");
        out.push_str(&path.replace("${KIPRJMOD}", &folder));
        rest = &rest[end..];
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// The schematic next to a board (same name), or the one given.
pub(super) fn schematic_for(board: &BoardSession, given: Option<&str>) -> Result<PathBuf, ToolError> {
    if let Some(p) = given {
        let p = PathBuf::from(p);
        if !p.is_absolute() || p.extension().and_then(|e| e.to_str()) != Some("kicad_sch") || !p.is_file() {
            return Err(ToolError::new(
                ErrorCode::InvalidArgument,
                "schematic_path must be the absolute path of an existing .kicad_sch file",
            ));
        }
        return Ok(p);
    }
    let sibling = board.document_path().with_extension("kicad_sch");
    if sibling.is_file() {
        Ok(sibling)
    } else {
        Err(ToolError::new(
            ErrorCode::InvalidArgument,
            format!("no schematic found at {}; pass schematic_path", sibling.display()),
        ))
    }
}

/// A placed footprint that is not the one its schematic part names.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
struct FootprintDiffers {
    reference: String,
    board: String,
    schematic: String,
    locked: bool,
}

/// Placed footprints whose schematic part names another footprint now. KiCad's netlist import leaves
/// them without a word when it is not told to replace footprints.
fn footprints_that_differ(board: &Board, netlist: &kicad_cli_runner::netlist::Netlist) -> Vec<FootprintDiffers> {
    netlist
        .components
        .iter()
        .filter(|c| !c.footprint.is_empty())
        .flat_map(|c| {
            board
                .footprints
                .iter()
                .filter(move |f| f.reference == c.reference && f.lib_id != c.footprint)
                .map(move |f| FootprintDiffers {
                    reference: c.reference.clone(),
                    board: f.lib_id.clone(),
                    schematic: c.footprint.clone(),
                    locked: f.locked,
                })
        })
        .collect()
}

/// The plan that replaces them (locked ones stay).
fn plan_swap(
    board: &Board,
    differ: &[FootprintDiffers],
    libs: &kicad_session::footprints::FootprintLibraries,
) -> Result<BoardEditPlan, ToolError> {
    let requests: Vec<_> = differ
        .iter()
        .filter(|d| !d.locked)
        .map(|d| footprint_update::UpdateRequest {
            reference: d.reference.clone(),
            footprint: Some(d.schematic.clone()),
        })
        .collect();
    let find = |id: &str| libs.get(id);
    footprint_update::plan_footprint_updates(
        board,
        &requests,
        false,
        &footprint_update::LibraryCheck::NotRun,
        &find,
        &footprint_update::UpdateOptions::default(),
    )
    .map_err(|e| {
        ToolError::new(
            e.code,
            format!(
                "swapping the footprints: {} (pcb_footprint_update_plan swaps chosen footprints, with options)",
                e.message
            ),
        )
    })
}

/// The flags an import would change on placed footprints, in words.
fn flag_changes_by_import(board: &Board, netlist: &kicad_cli_runner::netlist::Netlist) -> Vec<String> {
    let mut out = Vec::new();
    for c in &netlist.components {
        for f in board.footprints.iter().filter(|f| f.reference == c.reference) {
            for (name, was, now) in [
                ("do not populate", f.dnp, c.dnp),
                ("exclude from BOM", f.exclude_from_bom, c.exclude_from_bom),
                ("exclude from position files", f.exclude_from_pos, c.exclude_from_pos),
            ] {
                if was != now {
                    out.push(format!(
                        "{}: '{name}' {}",
                        c.reference,
                        if now { "set" } else { "cleared" }
                    ));
                }
            }
        }
    }
    out
}

/// Whether the schematic marks a part do not populate: its files' word, or else the netlist's.
fn schematic_dnp(
    netlist: &kicad_cli_runner::netlist::Netlist,
    design: Option<&kicad_domain::SchematicDesign>,
    reference: &str,
) -> bool {
    let mut units = design
        .into_iter()
        .flat_map(|d| d.symbols.iter().filter(|s| s.reference == reference))
        .peekable();
    if units.peek().is_some() {
        units.any(|s| s.dnp)
    } else {
        netlist.components.iter().any(|c| c.reference == reference && c.dnp)
    }
}

/// Placed footprints an import marked do not populate although the schematic does not.
fn marked_dnp_by_import(
    before: &Board,
    after: &Board,
    netlist: &kicad_cli_runner::netlist::Netlist,
    design: Option<&kicad_domain::SchematicDesign>,
) -> Vec<String> {
    after
        .footprints
        .iter()
        .filter(|f| f.dnp && !f.reference.is_empty())
        .filter(|f| before.footprints.iter().any(|b| b.id == f.id && !b.dnp))
        .filter(|f| !schematic_dnp(netlist, design, &f.reference))
        .map(|f| f.reference.clone())
        .collect()
}

/// Flags an import changed to something the schematic does not say. A flag may stay as it was or
/// become the schematic's; `design` is the schematic as its files have it (none: the netlist's word
/// is taken).
fn unexpected_import_flags(
    before: &Board,
    after: &Board,
    netlist: &kicad_cli_runner::netlist::Netlist,
    design: Option<&kicad_domain::SchematicDesign>,
) -> Vec<String> {
    board_edit::unplanned_flag_changes(before, after, &|now, was| {
        let Some(c) = netlist.components.iter().find(|c| c.reference == now.reference) else {
            return was;
        };
        let units: Vec<_> = design
            .into_iter()
            .flat_map(|d| d.symbols.iter().filter(|s| s.reference == now.reference))
            .collect();
        let (dnp, bom) = if units.is_empty() {
            (c.dnp, c.exclude_from_bom)
        } else {
            (units.iter().any(|s| s.dnp), units.iter().any(|s| s.exclude_from_bom))
        };
        let either = |is: bool, was: bool, says: bool| if is == says { says } else { was };
        board_edit::FootprintFlags {
            dnp: either(now.dnp, was.dnp, dnp),
            exclude_from_bom: either(now.exclude_from_bom, was.exclude_from_bom, bom),
            exclude_from_pos: either(now.exclude_from_pos, was.exclude_from_pos, c.exclude_from_pos),
            // A part of the schematic is no longer 'not in schematic'.
            board_only: was.board_only && now.board_only,
        }
    })
}

/// The tools that come after an update from the schematic.
fn after_update(new_footprints: usize, differ: bool) -> Vec<&'static str> {
    let mut next = Vec::new();
    if new_footprints > 0 {
        next.push("place the new footprints: pcb_place_plan (by itself) or pcb_move_plan (where you say)");
        next.push("route their nets: pcb_route_plan or pcb_autoroute_plan");
        next.push("references that lie on pads or other parts: pcb_silk_tidy_plan");
    }
    if differ {
        next.push("footprints that are not the ones the schematic names: pcb_footprint_update_plan");
    }
    next.push("check with pcb_run_drc, then save with pcb_save (refill_zones: true when there are pours)");
    next
}

/// Courtyards from the footprint libraries for footprints whose own shapes are not known.
fn fill_courtyards(board: &mut Board, libs: &kicad_session::footprints::FootprintLibraries) {
    let mut cache: BTreeMap<String, Option<Rect>> = BTreeMap::new();
    for f in board.footprints.iter_mut().filter(|f| f.courtyard.is_none()) {
        let local = cache
            .entry(f.lib_id.clone())
            .or_insert_with(|| libs.get(&f.lib_id).and_then(|fp| fp.courtyard))
            .to_owned();
        if let Some(mut local) = local {
            if f.is_back() {
                local = Rect {
                    min: Point::new(kicad_domain::Nm(-local.max.x.0), local.min.y),
                    max: Point::new(kicad_domain::Nm(-local.min.x.0), local.max.y),
                };
            }
            f.courtyard = Some(place_rect(f.position, f.rotation_deg, local));
            f.courtyard_local = Some(local);
        }
    }
}

#[tool_router(router = pcb_router, vis = "pub(super)")]
impl KicadAiServer {
    #[tool(
        name = "pcb_open",
        description = "Open a board (.kicad_pcb) in a new board session. headless: a private KiCad 11 \nserver reads it and can update it from the schematic; file: the file itself is read (KiCad 10 or 11: \nreading, DRC, render); gui: the PCB editor the user has open, after they pressed \"KiCad AI: connect\" \nin it. create: true (headless) makes an empty board at pcb_path, with a project when there is none, and \nopens it. Returns the session id. Board sessions use the pcb_* tools; schematic tools need a schematic \nsession from session_open."
    )]
    pub async fn pcb_open(&self, Parameters(args): Parameters<PcbOpenArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let path = args.pcb_path.as_ref().map(PathBuf::from);
        if path.as_ref().is_some_and(|p| !p.is_absolute()) {
            return envelope::error(
                &cid,
                &ToolError::new(ErrorCode::InvalidArgument, "pcb_path must be an absolute path"),
            );
        }
        if args.read_only && !matches!(args.provider, ProviderArg::File) {
            return envelope::error(
                &cid,
                &ToolError::new(ErrorCode::InvalidArgument, "read_only is for the file provider"),
            );
        }
        if args.create {
            if !matches!(args.provider, ProviderArg::Headless) {
                return envelope::error(
                    &cid,
                    &bad_arg("create makes a board with KiCad's own headless server; use provider headless"),
                );
            }
            if let Err(e) = self.refuse_if_read_only() {
                return envelope::error(&cid, &e);
            }
        }
        let installs = self.installs().await.to_vec();
        let opened = match args.provider {
            ProviderArg::Headless | ProviderArg::File => {
                let Some(path) = path else {
                    return envelope::error(
                        &cid,
                        &ToolError::new(
                            ErrorCode::InvalidArgument,
                            "pcb_path is required for headless and file sessions",
                        ),
                    );
                };
                if matches!(args.provider, ProviderArg::File) {
                    BoardSession::open_file(&installs, &path)
                        .await
                        .map(|b| b.with_read_only(args.read_only))
                } else if args.create {
                    BoardSession::create_headless(&self.state.options.session, &installs, &path).await
                } else {
                    BoardSession::open_headless(&self.state.options.session, &installs, &path).await
                }
            }
            ProviderArg::Gui => match self.pick_pcb_registration(path.as_deref()).await {
                Ok(registration) => {
                    BoardSession::open_gui(&self.state.options.session, &installs, &registration, path.as_deref()).await
                }
                Err(e) => Err(e),
            },
        };
        match opened {
            Ok(board) => {
                let board = Arc::new(board);
                let status = board.status().await;
                let prov = board_provenance(&board);
                self.state.boards.lock().await.insert(board.id().to_owned(), board);
                if !args.create {
                    return envelope::ok(&cid, status, prov, vec![]);
                }
                let mut body = serde_json::to_value(status).unwrap_or_default();
                body["created"] = serde_json::json!(true);
                body["next"] = serde_json::json!(
                    "The empty board is saved. pcb_stackup_plan sets its layers, pcb_update_from_schematic_plan brings in the schematic's parts, and pcb_outline_plan gives it an outline."
                );
                envelope::ok(&cid, body, prov, vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_close",
        description = "Close a board session and stop its KiCad server. Refuses while the board has \nunsaved changes unless discard_unsaved is true. A gui session only disconnects."
    )]
    pub async fn pcb_close(&self, Parameters(args): Parameters<PcbCloseArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        // Jobs on this board end with it.
        self.state.jobs.cancel_session(&args.session_id);
        match board.close(args.discard_unsaved).await {
            Ok(discarded) => {
                self.state.boards.lock().await.remove(&args.session_id);
                self.forget_applies(&args.session_id).await;
                self.state
                    .pending_updates
                    .lock()
                    .await
                    .retain(|_, p| p.session_id != args.session_id);
                envelope::ok(
                    &cid,
                    serde_json::json!({ "session_id": args.session_id, "closed": true, "discarded_unsaved_changes": discarded }),
                    vec![],
                    vec![],
                )
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_reload",
        description = "Read the board from its file again: after another program, a version control checkout, or the \\neditor's own save changed the file, or to drop changes made in the open board. pcb_info and \\nsession_status say when the file changed (file_changed_on_disk). With unsaved changes it refuses and \\nlists what would be lost; pass discard_unsaved: true to go ahead. Plans made before the reload are \\ndropped. A file session reads the file each time. Not saved: the file is never written."
    )]
    pub async fn pcb_reload(&self, Parameters(args): Parameters<PcbCloseArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        match board.reload(args.discard_unsaved).await {
            Ok(report) => {
                self.state
                    .pending_updates
                    .lock()
                    .await
                    .retain(|_, p| p.session_id != args.session_id);
                envelope::ok(&cid, report, board_provenance(&board), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_save",
        description = "Save the board of a live session to its file. refill_zones: true fills every pour again first, so the \nfile has fresh copper and a DRC on it needs no refill."
    )]
    pub async fn pcb_save(&self, Parameters(args): Parameters<PcbSaveArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        match self.save_board(&board, args.refill_zones).await {
            Ok(warnings) => envelope::ok(
                &cid,
                serde_json::json!({
                    "saved": board.document_path().display().to_string(),
                    "zones_refilled": args.refill_zones,
                }),
                board_provenance(&board),
                warnings,
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_info",
        description = "The board at a glance: counts of footprints, pads, tracks, vias, zones, and nets; \\nthe copper layers; the outline's box and size in mm (none if the board has no outline yet); and the \\nsession's status. Read-only."
    )]
    pub async fn pcb_info(&self, Parameters(args): Parameters<PcbSessionArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        match board.read().await {
            Ok(data) => envelope::ok(
                &cid,
                serde_json::json!({
                    "status": board.status().await,
                    "counts": data.counts(),
                    "copper_layers": data.copper_layers,
                    "outline": data.outline.map(rect),
                    "units": "mm; x grows right, y grows down",
                }),
                board_provenance(&board),
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_list_footprints",
        description = "Every footprint on the board: reference, value, library id, side, position (mm), \\nrotation, locked, do-not-populate, pad count, and courtyard size; optionally every pad with its place \\nand net. With detail: full, also each pad's shape, size, drill, and turn, the courtyard outline, and the \\ntext and fields with layer, size, place, and visibility (narrow it with references). Read-only."
    )]
    pub async fn pcb_list_footprints(&self, Parameters(args): Parameters<PcbFootprintsArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let full = detail_wanted(args.detail.as_deref())?;
            let mut data = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            let detail = if full { Some(board.read_detail().await?) } else { None };
            Ok::<_, ToolError>((data, detail))
        }
        .await;
        match result {
            Ok((data, detail)) => {
                let mut footprints: Vec<_> = data
                    .footprints
                    .iter()
                    .filter(|f| args.references.is_empty() || args.references.contains(&f.reference))
                    .collect();
                footprints.sort_by_key(|f| kicad_domain::bom::natural(&f.reference));
                let rows: Vec<_> = footprints
                    .iter()
                    .map(|f| {
                        let mut row = footprint_json(f, args.include_pads);
                        if let Some(d) = detail.as_ref().and_then(|d| d.footprint(&f.reference)) {
                            row["detail"] = footprint_detail_json(d);
                        }
                        row
                    })
                    .collect();
                envelope::ok(
                    &cid,
                    serde_json::json!({ "count": rows.len(), "footprints": rows }),
                    board_provenance(&board),
                    vec![],
                )
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_get_footprint",
        description = "One footprint with all its pads (number, kind, place in mm, net) and its courtyard; with detail: full, also each pad's shape, size, drill, and turn, the courtyard outline, and the text and fields. Read-only."
    )]
    pub async fn pcb_get_footprint(&self, Parameters(args): Parameters<PcbFootprintArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let full = detail_wanted(args.detail.as_deref())?;
            let mut data = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            let detail = if full { Some(board.read_detail().await?) } else { None };
            Ok::<_, ToolError>((data, detail))
        }
        .await;
        match result {
            Ok((data, detail)) => match data.footprints.iter().find(|f| f.reference == args.reference) {
                Some(f) => {
                    let mut row = footprint_json(f, true);
                    if let Some(d) = detail.as_ref().and_then(|d| d.footprint(&f.reference)) {
                        row["detail"] = footprint_detail_json(d);
                    }
                    envelope::ok(&cid, row, board_provenance(&board), vec![])
                }
                None => envelope::error(
                    &cid,
                    &ToolError::new(
                        ErrorCode::SymbolNotFound,
                        format!("no footprint {} on the board (use pcb_list_footprints)", args.reference),
                    ),
                ),
            },
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_list_drawings",
        description = "The drawings and text on the board itself (not in footprints): lines, rectangles, circles, arcs, \\npolygons, and text, each with its layer, points in mm, line width, fill, and lock, and text with its size and \\nturn. Narrow by layers (e.g. Edge.Cuts, F.SilkS) and kinds; the counts per layer cover everything. \\nRead-only."
    )]
    pub async fn pcb_list_drawings(&self, Parameters(args): Parameters<PcbDrawingsArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        match board.read_detail().await {
            Ok(d) => {
                let limit = args.limit.unwrap_or(200).clamp(1, 1000);
                let layer_ok = |l: &str| args.layers.is_empty() || args.layers.iter().any(|x| x == l);
                let kind_ok = |k: &str| args.kinds.is_empty() || args.kinds.iter().any(|x| x == k);
                let mut by_layer: BTreeMap<String, usize> = BTreeMap::new();
                for s in &d.shapes {
                    *by_layer.entry(s.layer.clone()).or_default() += 1;
                }
                for t in &d.texts {
                    *by_layer.entry(t.layer.clone()).or_default() += 1;
                }
                let shapes: Vec<_> = d
                    .shapes
                    .iter()
                    .filter(|s| layer_ok(&s.layer) && kind_ok(s.kind))
                    .collect();
                let texts: Vec<_> = d
                    .texts
                    .iter()
                    .filter(|t| layer_ok(&t.layer) && kind_ok("text"))
                    .collect();
                envelope::ok(
                    &cid,
                    serde_json::json!({
                        "counts_by_layer": by_layer,
                        "shapes": shapes.iter().take(limit).map(|s| shape_detail_json(s)).collect::<Vec<_>>(),
                        "texts": texts.iter().take(limit).map(|t| text_detail_json(t)).collect::<Vec<_>>(),
                        "shapes_matching": shapes.len(),
                        "texts_matching": texts.len(),
                        "units": "mm; x grows right, y grows down",
                    }),
                    board_provenance(&board),
                    vec![],
                )
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_list_nets",
        description = "Every net with the pads on it (REF.PAD), and how many tracks, vias, and zones \\ncarry it. Read-only."
    )]
    pub async fn pcb_list_nets(&self, Parameters(args): Parameters<PcbSessionArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        match board.read().await {
            Ok(data) => {
                let mut nets: BTreeMap<&str, serde_json::Value> = BTreeMap::new();
                for name in &data.nets {
                    let pads: Vec<String> = data
                        .footprints
                        .iter()
                        .flat_map(|f| {
                            f.pads
                                .iter()
                                .filter(|p| &p.net == name)
                                .map(move |p| format!("{}.{}", f.reference, p.number))
                        })
                        .collect();
                    nets.insert(
                        name,
                        serde_json::json!({
                            "pads": pads,
                            "tracks": data.tracks.iter().filter(|t| &t.net == name).count(),
                            "vias": data.vias.iter().filter(|v| &v.net == name).count(),
                            "zones": data.zones.iter().filter(|z| &z.net == name).count(),
                        }),
                    );
                }
                envelope::ok(
                    &cid,
                    serde_json::json!({ "count": nets.len(), "nets": nets }),
                    board_provenance(&board),
                    vec![],
                )
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_list_tracks",
        description = "Tracks (start, end, width, layer, net), vias, and zones of the board, optionally \nfor one net or several (nets). With nets or summary_only, by_net gives each net's track length, vias, layers, and \nloose ends (track ends on nothing of the net); summary_only leaves the items out, and without nets covers every net \nof the board in one call. Read-only."
    )]
    pub async fn pcb_list_tracks(&self, Parameters(args): Parameters<PcbTracksArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        match board.read().await {
            Ok(data) => {
                let limit = args.limit.unwrap_or(200).clamp(1, 1000);
                let names: Vec<String> = args.net.iter().chain(&args.nets).cloned().collect();
                let by_net = if args.nets.is_empty() && !args.summary_only {
                    None
                } else {
                    if let Some(n) = names.iter().find(|n| !data.nets.contains(n)) {
                        return envelope::error(
                            &cid,
                            &bad_arg(format!("the board has no net '{n}' (use pcb_list_nets)")),
                        );
                    }
                    let fills = if board.is_live() {
                        match board.zone_fills().await {
                            Ok(f) => f,
                            Err(e) => return envelope::error(&cid, &e),
                        }
                    } else {
                        Vec::new()
                    };
                    Some(kicad_domain::net_tracks::summarize(&data, &fills, &names))
                };
                if args.summary_only {
                    let by_net = by_net.unwrap_or_default();
                    return envelope::ok(
                        &cid,
                        serde_json::json!({
                            "nets": by_net.len(),
                            "nets_with_loose_ends": by_net.iter().filter(|n| !n.loose_ends.is_empty()).count(),
                            "by_net": by_net,
                        }),
                        board_provenance(&board),
                        vec![],
                    );
                }
                let keep = |net: &str| names.is_empty() || names.iter().any(|n| n == net);
                let tracks: Vec<_> = data.tracks.iter().filter(|t| keep(&t.net)).collect();
                let rows: Vec<_> = tracks
                    .iter()
                    .take(limit)
                    .map(|t| {
                        serde_json::json!({
                            "id": t.id, "from": pt(t.start), "to": pt(t.end), "width": mm(t.width.0),
                            "layer": t.layer, "net": t.net, "locked": t.locked,
                        })
                    })
                    .collect();
                let vias: Vec<_> = data
                    .vias
                    .iter()
                    .filter(|v| keep(&v.net))
                    .map(|v| {
                        serde_json::json!({
                            "id": v.id, "at": pt(v.at), "diameter": mm(v.diameter.0), "drill": mm(v.drill.0), "net": v.net,
                            "locked": v.locked,
                        })
                    })
                    .collect();
                let zones: Vec<_> = data
                    .zones
                    .iter()
                    .filter(|z| keep(&z.net))
                    .map(|z| {
                        serde_json::json!({
                            "id": z.id, "name": z.name, "layers": z.layers, "net": z.net, "priority": z.priority, "locked": z.locked,
                        })
                    })
                    .collect();
                let mut body = serde_json::json!({
                    "track_count": tracks.len(), "tracks": rows, "vias": vias, "zones": zones,
                    "truncated": tracks.len() > limit,
                });
                if let Some(by_net) = by_net {
                    body["by_net"] = serde_json::json!(by_net);
                }
                envelope::ok(&cid, body, board_provenance(&board), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_run_drc",
        description = "Run the design rules check on the board as it is now (through kicad-cli, on a \\nsnapshot of a live board, with the zones refilled first unless refill_zones is false) and return the \\ncounts by type and severity, the violations, and the missing connections (unrouted). A big board can \\nhave hundreds of violations: summary_only gives the counts alone, and severity, types, and limit narrow \\nthe list (the counts stay whole and say how many were left out). With schematic_parity, also the \\ndifferences from the schematic. The board's own rules are used. Read-only."
    )]
    pub async fn pcb_run_drc(&self, Parameters(args): Parameters<PcbDrcArgs>) -> CallToolResult {
        if args.background {
            let session = args.session_id.clone();
            return self
                .start_job("pcb_run_drc", &session, false, move |server, job| {
                    job.progress("running DRC", None);
                    Box::pin(async move {
                        let mut a = args;
                        a.background = false;
                        server.pcb_run_drc(Parameters(a)).await
                    })
                })
                .await;
        }
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let view = DrcView {
            summary_only: args.summary_only,
            severity: args.severity.clone(),
            types: args.types.clone().unwrap_or_default(),
            limit: args.limit.unwrap_or(100).min(1000),
        };
        match self
            .run_drc(&cid, &board, args.schematic_parity, args.refill_zones.unwrap_or(true))
            .await
        {
            Ok(report) => envelope::ok(
                &cid,
                self.hinted(drc_json_view(&report, &view)),
                board_provenance(&board),
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_render",
        description = "Render the board as it is now in 3D to a PNG and return the image, so placement can \\nbe checked visually: side top (default), bottom, left, right, front, back; view: isometric for an angled \\nlook; perspective, rotate [x, y, z] degrees, and zoom for any other. Needs a KiCad 11 kicad-cli."
    )]
    pub async fn pcb_render(&self, Parameters(args): Parameters<PcbRenderArgs>) -> CallToolResult {
        use base64::Engine;
        if args.background {
            let session = args.session_id.clone();
            return self
                .start_job("pcb_render", &session, false, move |server, job| {
                    job.progress("rendering", None);
                    Box::pin(async move {
                        let mut a = args;
                        a.background = false;
                        server.pcb_render(Parameters(a)).await
                    })
                })
                .await;
        }
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let side = args.side.clone().unwrap_or_else(|| "top".into());
        if !["top", "bottom", "left", "right", "front", "back"].contains(&side.as_str()) {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::InvalidArgument,
                    "side is top, bottom, left, right, front, or back",
                ),
            );
        }
        let mut view = kicad_cli_runner::pcb::RenderView::side(&side);
        match args.view.as_deref() {
            None => {}
            Some("isometric") => {
                view.perspective = true;
                view.rotate = Some((-45.0, 0.0, 45.0));
            }
            Some(other) => {
                return envelope::error(
                    &cid,
                    &ToolError::new(ErrorCode::InvalidArgument, format!("view is isometric, not '{other}'")),
                )
            }
        }
        if let Some(p) = args.perspective {
            view.perspective = p;
        }
        if let Some(r) = &args.rotate {
            if r.len() != 3 || r.iter().any(|a| !a.is_finite() || a.abs() > 360.0) {
                return envelope::error(
                    &cid,
                    &ToolError::new(
                        ErrorCode::InvalidArgument,
                        "rotate is [x, y, z], each -360 to 360 degrees",
                    ),
                );
            }
            view.rotate = Some((r[0], r[1], r[2]));
        }
        if let Some(z) = args.zoom {
            if !(0.1..=10.0).contains(&z) {
                return envelope::error(&cid, &ToolError::new(ErrorCode::InvalidArgument, "zoom is 0.1 to 10"));
            }
            view.zoom = Some(z);
        }
        let (width, height) = (args.width.unwrap_or(1600), args.height.unwrap_or(900));
        if !(200..=3200).contains(&width) || !(200..=2400).contains(&height) {
            return envelope::error(
                &cid,
                &ToolError::new(ErrorCode::InvalidArgument, "width is 200-3200 and height 200-2400"),
            );
        }
        let Some(cli) = board.render_cli().cloned() else {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::FeatureUnavailable,
                    "no kicad-cli that can render a board (KiCad 10's cannot); install KiCad 11 or the 10.99 nightly",
                ),
            );
        };
        let dir = match self.scratch_dir(board.id(), "pcb-render", &cid) {
            Ok(d) => d,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let copy = board.save_copy(&dir).await?;
            let copy = with_project_models(&copy, board.document_path())?;
            let png = dir.join("board.png");
            kicad_cli_runner::pcb::render_png(&cli, &copy, &png, &view, width, height, Duration::from_secs(180))
                .await
                .map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?;
            std::fs::read(&png).map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))
        }
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        match result {
            Ok(bytes) => {
                let mut r = envelope::ok(
                    &cid,
                    serde_json::json!({ "format": "png", "side": side, "bytes": bytes.len(),
                        // The image's own size: kicad-cli renders slightly smaller than asked
                        // (784 x 592 for 800 x 600, seen live).
                        "width": png_size(&bytes).map_or(width, |s| s.0),
                        "height": png_size(&bytes).map_or(height, |s| s.1),
                        "requested": { "width": width, "height": height },
                        "perspective": view.perspective, "rotate": view.rotate.map(|(x, y, z)| [x, y, z]), "zoom": view.zoom }),
                    board_provenance(&board),
                    vec![],
                );
                r.content.push(rmcp::model::ContentBlock::image(
                    base64::engine::general_purpose::STANDARD.encode(&bytes),
                    "image/png",
                ));
                r
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_review",
        description = "Review the board: DRC results and unrouted connections, footprints that overlap or \\nreach outside the outline, a missing outline, parts and footprints that the schematic and the board do not \\nshare (the schematic next to the board, or schematic_path), connectors far from the edge, decoupling \\ncapacitors far from the IC they serve, and pads on no net. Courtyards come from the footprints \\n(estimated when unknown). Layout checks (live sessions, from the pours' fill): signals running over a gap in \\nthe pour next to their layer (RETURN_PATH_GAP), squares inside both outer pours of a net with no via of it \\n(STITCHING_SPARSE, stitch_cell_mm), and signal layer changes with no via of a poured net within return_via_mm \\n(NO_RETURN_VIA). currents [{net, amps, temperature_rise_c}] checks those nets' track widths (TRACK_TOO_NARROW, \\nIPC-2221 with the stackup's copper). Nets and parts that look like mains, high voltage, or a battery and are \nnot declared in the intent give HAZARD_UNDECLARED (hazards block). A readiness block gives the board's verdict \n(ready, candidate, blocked, needs_input) with each finding's stage, fix tool, and whether retrying helps; \nrecord: true keeps it in the project's journal. Findings are warnings to look at, not proof a board is wrong. Read-only."
    )]
    pub async fn pcb_review(&self, Parameters(args): Parameters<PcbReviewArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let mut data = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            let schematic = match schematic_for(&board, args.schematic_path.as_deref()) {
                Ok(path) => {
                    let text = std::fs::read_to_string(&path).map_err(|e| {
                        ToolError::new(ErrorCode::KicadError, format!("cannot read {}: {e}", path.display()))
                    })?;
                    // Every sheet's parts, each instance with its references (Phase 17).
                    let whole = kicad_sexpr::hierarchy::load(&path).ok().map(|s| s.project_design());
                    whole
                        .or_else(|| kicad_sexpr::Document::parse(text).ok().map(|d| d.design()))
                        .map(|d| (path, d))
                }
                Err(e) if args.schematic_path.is_some() => return Err(e),
                Err(_) => None,
            };
            let mut issues = kicad_domain::board::review(&data, schematic.as_ref().map(|(_, d)| d));
            // Parts whose 3D model is a placeholder box made by an import (Phase 18).
            let placeholders: Vec<String> = data
                .footprints
                .iter()
                .filter(|f| {
                    libs.text(&f.lib_id)
                        .is_some_and(|t| t.contains("-placeholder.wrl"))
                })
                .map(|f| f.reference.clone())
                .collect();
            if !placeholders.is_empty() {
                issues.push(kicad_domain::board::BoardIssue {
                    code: "PLACEHOLDER_3D_MODEL",
                    severity: kicad_domain::Severity::Warning,
                    message: format!(
                        "{} show a placeholder box in 3D (made at import from the courtyard and height), not the real part; add the real model before a mechanical check",
                        placeholders.join(", ")
                    ),
                    references: placeholders,
                });
            }
            // Layout checks (Phase 16.3).
            use kicad_domain::layout_checks as lc;
            let mut limits = Vec::new();
            for c in &args.currents {
                if !data.nets.contains(&c.net) {
                    return Err(bad_arg(format!("the board has no net '{}' (use pcb_list_nets)", c.net)));
                }
                let rise = c.temperature_rise_c.unwrap_or(10.0);
                if !(c.amps > 0.0 && c.amps <= 100.0) || !(1.0..=100.0).contains(&rise) {
                    return Err(bad_arg(format!(
                        "{}: amps is above 0 and at most 100, temperature_rise_c 1 to 100",
                        c.net
                    )));
                }
                limits.push(lc::CurrentLimit {
                    net: c.net.clone(),
                    amps: c.amps,
                    temperature_rise_c: rise,
                });
            }
            let options = lc::LayoutOptions {
                cell: nm_arg("stitch_cell_mm", args.stitch_cell_mm.unwrap_or(10.0))?,
                return_via_radius: nm_arg("return_via_mm", args.return_via_mm.unwrap_or(2.0))?,
            };
            if options.cell.0 < 2_000_000 {
                return Err(bad_arg("stitch_cell_mm is 2 or more"));
            }
            let mut summary = lc::LayoutSummary::default();
            let layout = if board.is_live() {
                let fills = board.zone_fills().await?;
                issues.extend(lc::return_path(&data, &fills, &mut summary));
                issues.extend(lc::stitching(&data, &fills, &options, &mut summary));
                serde_json::json!({ "ran": true, "summary": summary })
            } else {
                serde_json::json!({
                    "ran": false,
                    "note": "the return path and stitching checks need the pours' fill: open the board headless",
                })
            };
            if !limits.is_empty() {
                let stackup = board.stackup().await?;
                let copper = |l: &str| stackup.copper_thickness_mm(l).unwrap_or(0.035);
                issues.extend(lc::current(&data, &limits, &copper));
            }
            // Checks by intent (Phase 20.5).
            let intent_checked = match self.intent_findings(&board, &data).await? {
                Some(found) => {
                    issues.extend(found);
                    true
                }
                None => false,
            };
            let layout = {
                let mut l = layout;
                l["intent_checked"] = intent_checked.into();
                l
            };
            // Estimates for the nets with intent (Phase 21.5).
            let estimates = match self.review_estimates(&board, &data).await? {
                Some((summary, found)) => {
                    issues.extend(found);
                    summary
                }
                None => serde_json::json!({ "ran": false, "note": "no intent: pcb_estimate takes rails in the call" }),
            };
            // Net-class assignments KiCad dropped, or would (Phase 24).
            if let Ok(now) = board.read_rules().await {
                issues.extend(net_class_issues(&lost_net_classes(&board, &now), &now));
            }
            // Mains, high voltage, and batteries (Phase 22.3).
            let dir = super::readiness_tools::project_dir(board.document_path());
            let (found, hazards) = super::readiness_tools::board_hazards(&dir, &data);
            issues.extend(found);
            let drc = self.run_drc(&cid, &board, false, true).await.ok();
            Ok::<_, ToolError>((data, issues, drc, schematic.map(|(p, _)| p), layout, estimates, hazards, dir))
        }
        .await;
        match result {
            Ok((data, issues, drc, schematic, layout, estimates, hazards, dir)) => {
                let mut body = serde_json::json!({
                    "footprints": data.footprints.len(),
                    "outline": data.outline.map(rect),
                    "schematic_compared": schematic.map(|p| p.display().to_string()),
                    "issues": issues,
                    "drc": drc.as_ref().map(|d| self.hinted(drc_json(d))),
                    "drc_note": if drc.is_none() { Some("DRC could not be run on this board") } else { None },
                    "layout_checks": layout,
                    "estimates": estimates,
                    "hazards": hazards,
                });
                body["readiness"] = super::readiness_tools::board_readiness(
                    &dir,
                    &body,
                    &super::readiness_tools::board_fingerprints(&data),
                );
                envelope::ok(&cid, body, board_provenance(&board), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_update_from_schematic_plan",
        description = "Plan updating the board from its schematic: KiCad's own netlist import is run as a \\ndry run, so nothing changes, and its report says which footprints would be added, which fields and nets \\nwould change. New footprints arrive stacked near the origin, as in KiCad; placing them is a later step. \\nThe schematic file on disk is used (save it first). A placed footprint stays even when the schematic names \nanother one now (0603 to 0805): footprints_differ lists those, and swap_footprints: true replaces them in \nplace after the import, as pcb_footprint_update_plan does. Needs a live KiCad 11 session (headless or gui). \nReturns a plan_id for pcb_apply_plan."
    )]
    pub async fn pcb_update_from_schematic_plan(&self, Parameters(args): Parameters<PcbUpdateArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            if !board.is_live() {
                return Err(ToolError::new(
                    ErrorCode::FeatureUnavailable,
                    "updating from the schematic needs a live KiCad 11 session; open the board with provider headless or gui",
                ));
            }
            let schematic = schematic_for(&board, args.schematic_path.as_deref())?;
            let cli = self
                .installs()
                .await
                .iter()
                .filter(|i| i.version.series() >= 11)
                .max_by_key(|i| (i.version.major, i.version.minor, i.version.patch))
                .cloned()
                .ok_or_else(|| ToolError::new(ErrorCode::KicadNotFound, "no KiCad 11 kicad-cli was found"))?;
            let dir = self.scratch_dir(board.id(), "pcb-update", &cid)?;
            let netlist = dir.join("update.net");
            let wanted = kicad_cli_runner::netlist::export_netlist(&cli, &schematic, &netlist, Duration::from_secs(180))
                .await
                .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot export the netlist: {e}")))?;
            let dry = board.import_netlist(&netlist, true).await?;
            let mut data = board.read().await?;
            let fp = fingerprint(&data);
            // KiCad's import leaves a placed footprint as it is, whatever the schematic names now.
            let differ = footprints_that_differ(&data, &wanted);
            let mut swap_warnings = Vec::new();
            if args.swap_footprints && differ.iter().any(|d| !d.locked) {
                // Planned now so that what would be refused is known before anything changes.
                let libs = self.footprint_libraries_in(board.document_path().parent()).await;
                fill_courtyards(&mut data, &libs);
                swap_warnings = plan_swap(&data, &differ, &libs)?.warnings;
            }
            let flags = flag_changes_by_import(&data, &wanted);
            Ok((schematic, netlist, dry, fp, differ, swap_warnings, flags))
        }
        .await;
        match result {
            Ok((schematic, netlist, dry, fp, differ, mut warnings, flags)) => {
                if !flags.is_empty() {
                    warnings.push(
                        "the import changes flags such as 'do not populate' (flag_changes): show them to the user before applying"
                            .to_owned(),
                    );
                }
                let locked: Vec<&str> = differ
                    .iter()
                    .filter(|d| d.locked)
                    .map(|d| d.reference.as_str())
                    .collect();
                if args.swap_footprints && !locked.is_empty() {
                    warnings.push(format!(
                        "locked, so not swapped: {}; use pcb_footprint_update_plan with allow_locked: true",
                        locked.join(", ")
                    ));
                }
                if !differ.is_empty() && !args.swap_footprints {
                    warnings.push(format!(
                        "{} placed footprint(s) are not the one the schematic names (footprints_differ), and this update leaves them: \
                         plan again with swap_footprints: true, or replace them with pcb_footprint_update_plan",
                        differ.len()
                    ));
                }
                let plan_id = self.next_pcb_plan_id();
                self.state.pending_updates.lock().await.insert(
                    plan_id.clone(),
                    PendingUpdate {
                        session_id: board.id().to_owned(),
                        fingerprint: fp,
                        applied_with: None,
                        work: PendingWork::Update {
                            netlist,
                            schematic: schematic.clone(),
                            swap: args.swap_footprints,
                        },
                    },
                );
                let can_apply = dry.errors == 0;
                envelope::ok(
                    &cid,
                    serde_json::json!({
                        "plan_id": plan_id,
                        "circuit": "update-from-schematic",
                        "can_apply": can_apply,
                        "schematic": schematic.display().to_string(),
                        "new_footprints": dry.new_footprints,
                        "errors": dry.errors,
                        "warnings": dry.warnings,
                        "report": dry.report,
                        "footprints_differ": differ,
                        "swap_footprints": args.swap_footprints,
                        "flag_changes": flags,
                        "note": "Nothing has changed. Apply with pcb_apply_plan after the user confirms, then pcb_save.",
                    }),
                    board_provenance(&board),
                    vec![],
                )
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_outline_plan",
        description = "Plan a board outline on Edge.Cuts: a rectangle (rounded with corner_radius_mm), of \\nwidth_mm x height_mm at origin (default centred on the parts), or fitted around the footprints with \\nmargin_mm (default 2 mm). Optional mounting holes in the corners (mounting_holes: \"corners\") or at \\nhole_positions, named H1, H2, ... A board that has an outline is refused unless replace is true. Corners \\nand holes snap to grid_mm (0.5). The plan shows the outline, the holes, and footprints outside the new \\noutline or hit by a hole. Needs a live KiCad 11 session. Apply with pcb_apply_plan."
    )]
    pub async fn pcb_outline_plan(&self, Parameters(args): Parameters<PcbOutlineArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let mut data = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            let size = match (args.width_mm, args.height_mm) {
                (Some(w), Some(h)) => Some((nm_arg("width_mm", w)?, nm_arg("height_mm", h)?)),
                (None, None) => None,
                _ => {
                    return Err(bad_arg(
                        "give both width_mm and height_mm, or neither to fit the outline",
                    ))
                }
            };
            let hole_footprint = args
                .hole_footprint
                .clone()
                .unwrap_or_else(|| board_edit::DEFAULT_HOLE_FOOTPRINT.to_owned());
            let holes = match (args.mounting_holes.as_deref(), &args.hole_positions) {
                (Some(_), Some(_)) => return Err(bad_arg("give mounting_holes or hole_positions, not both")),
                (None | Some("none"), None) => HolePlacement::None,
                (Some("corners"), None) => HolePlacement::Corners {
                    inset: nm_arg(
                        "hole_inset_mm",
                        args.hole_inset_mm.unwrap_or(board_edit::DEFAULT_HOLE_INSET_MM),
                    )?,
                },
                (Some(other), None) => return Err(bad_arg(format!("mounting_holes is none or corners, not {other}"))),
                (None, Some(points)) => HolePlacement::At(
                    points
                        .iter()
                        .map(|p| point_arg(p.x_mm, p.y_mm))
                        .collect::<Result<_, _>>()?,
                ),
            };
            let hole_courtyard = if matches!(holes, HolePlacement::None) {
                None
            } else {
                let fp = libs.get(&hole_footprint).ok_or_else(|| {
                    ToolError::new(
                        ErrorCode::SymbolNotFound,
                        format!("no footprint {hole_footprint} in the libraries (use fp_search)"),
                    )
                })?;
                fp.courtyard
            };
            let request = OutlineRequest {
                size,
                origin: args.origin.as_ref().map(|o| point_arg(o.x_mm, o.y_mm)).transpose()?,
                margin: nm_arg("margin_mm", args.margin_mm.unwrap_or(board_edit::DEFAULT_FIT_MARGIN_MM))?,
                corner_radius: nm_arg("corner_radius_mm", args.corner_radius_mm.unwrap_or(0.0))?,
                replace: args.replace,
                holes,
                hole_footprint,
                hole_courtyard,
                grid_mm: args.grid_mm.unwrap_or(board_edit::DEFAULT_GRID_MM),
            };
            let plan = board_edit::plan_outline(&data, &request)?;
            Ok::<_, ToolError>((plan, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, fp)) => self.store_edit_plan(&cid, &board, plan, fp).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_footprint_attrs_plan",
        description = "Plan changing footprint attributes: dnp (do not populate), exclude_from_bom, exclude_from_pos 
(left out of the position file), and board_only (no part in the schematic), on named footprints 
(an attribute left out stays as it is), and with mounting_holes: true on every mounting hole, so holes from 
boards made with v0.7.0 stop appearing as parts to place. Nothing moves. Needs a live KiCad 11 session. 
Apply with pcb_apply_plan; the attributes are read back."
    )]
    pub async fn pcb_footprint_attrs_plan(&self, Parameters(args): Parameters<PcbAttributesArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let data = board.read().await?;
            let requests: Vec<_> = args
                .footprints
                .iter()
                .map(|a| board_edit::AttributeRequest {
                    reference: a.reference.clone(),
                    dnp: a.dnp,
                    exclude_from_bom: a.exclude_from_bom,
                    exclude_from_pos: a.exclude_from_pos,
                    board_only: a.board_only,
                })
                .collect();
            let plan = board_edit::plan_attributes(&data, &requests, args.mounting_holes)?;
            Ok::<_, ToolError>((plan, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, fp)) => self.store_edit_plan(&cid, &board, plan, fp).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_footprint_edit_plan",
        description = "Plan changing a placed footprint's pads, text, and 3D models without touching the library: a pad's hole \n(drill_mm, or a slot with drill_height_mm), copper size (width_mm and height_mm), and zone connection \n(inherited, none, thermal, full, pth_thermal) and the turn of its thermal spokes (spoke_angle_deg); its 3D \nmodels (models: file, offset_mm, rotation_deg, scale, visible; action add or remove); and the reference or value text's layer (silkscreen, fab, \ncourtyard), height, stroke, place (x_mm and y_mm, or dx_mm and dy_mm from where it is), turn, and visibility. \nA pad is named by number and every pad with that number changes. The plan refuses a hole on a surface-mount \npad, a hole as large as the copper, and unequal sides on a round pad, and warns about a thin annular ring, \nsilkscreen too small to print, and text on the other side from its part. Footprints are not moved (use \npcb_move_plan) and nets are not changed. Needs a live KiCad 11 session. Apply with pcb_apply_plan: one change \n(one undo step in the editor), zones refilled, every pad and text read back, DRC before and after (a worse DRC \nrolls the change back)."
    )]
    pub async fn pcb_footprint_edit_plan(&self, Parameters(args): Parameters<PcbFootprintEditArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let data = board.read().await?;
            let detail = board.read_detail().await?;
            let requests = args
                .footprints
                .iter()
                .map(footprint_edit_request)
                .collect::<Result<Vec<_>, ToolError>>()?;
            let mut plan = footprint_edit::plan_footprint_edits(&data, &detail, &requests)?;
            plan.warnings
                .extend(model_file_warnings(&plan, board.document_path().parent()));
            Ok::<_, ToolError>((plan, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, fp)) => self.store_edit_plan(&cid, &board, plan, fp).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_footprint_update_plan",
        description = "Plan replacing placed footprints from the library: each named footprint takes its library copy \nagain (after the library changed or after a hand edit), or another library footprint (footprint: \n\"Library:Name\", from fp_search), and mismatched: true adds every footprint DRC finds different from its \nlibrary copy (lib_footprint_mismatch). The place, turn, side, lock, reference, value, fields (MPN and the \nlike), and attributes stay, and each new pad takes the net of the old pad of its number. The plan lists per \nfootprint the pads unchanged, changed (size, place, kind), added (no net), and removed; a removed pad that is \non a net is refused unless allow_removed_pads: true, a locked footprint unless allow_locked: true. It warns \nabout a new courtyard overlap and, for another footprint, that the schematic still names the old one \n(sch_footprint_plan). To change only a pad or text, use pcb_footprint_edit_plan. Needs a live KiCad 11 session. \nApply with pcb_apply_plan: one change (one undo step in the editor), zones refilled, every pad read back (place, \nsize, net), DRC before and after (a worse DRC rolls the change back)."
    )]
    pub async fn pcb_footprint_update_plan(
        &self,
        Parameters(args): Parameters<PcbFootprintUpdateArgs>,
    ) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let mut data = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            // DRC says which footprints differ from their library copy, drawings included.
            let check = match self.run_drc(&cid, &board, false, false).await {
                Ok(report) => {
                    let ids: Vec<String> = report
                        .violations
                        .iter()
                        .filter(|v| v.kind == "lib_footprint_mismatch")
                        .flat_map(|v| v.items.iter().map(|i| i.uuid.clone()))
                        .collect();
                    footprint_update::LibraryCheck::Ran(footprint_update::mismatched_references(&data, &ids))
                }
                Err(_) => footprint_update::LibraryCheck::NotRun,
            };
            let requests: Vec<_> = args
                .footprints
                .iter()
                .map(|a| footprint_update::UpdateRequest {
                    reference: a.reference.clone(),
                    footprint: a.footprint.clone(),
                })
                .collect();
            let find = |id: &str| libs.get(id);
            let plan = footprint_update::plan_footprint_updates(
                &data,
                &requests,
                args.mismatched,
                &check,
                &find,
                &footprint_update::UpdateOptions {
                    allow_locked: args.allow_locked,
                    allow_removed_pads: args.allow_removed_pads,
                },
            )?;
            let library_check = match &check {
                footprint_update::LibraryCheck::Ran(d) => serde_json::json!({
                    "ran": true, "differ_from_library": d.iter().collect::<Vec<_>>(),
                }),
                footprint_update::LibraryCheck::NotRun => serde_json::json!({
                    "ran": false,
                    "note": "DRC could not run, so differences beyond the pads (drawings, courtyard, 3D model) are not known",
                }),
            };
            Ok::<_, ToolError>((plan, fingerprint(&data), library_check))
        }
        .await;
        match result {
            Ok((plan, fp, library_check)) => {
                self.store_edit_plan_extras(
                    &cid,
                    &board,
                    plan,
                    fp,
                    Some(serde_json::json!({ "library_check": library_check })),
                )
                .await
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_silk_plan",
        description = "Plan adding board text (a version, header pin labels, a logo word) on silkscreen (F.SilkS, B.SilkS, \nmirrored on the back), fabrication, or copper (F.Cu, B.Cu, with knockout for text cut out of copper), and \nremoving board text by id (pcb_list_drawings with kinds: [\"text\"]). Each text is centred on x_mm, y_mm and \nmeasured as KiCad draws it; the plan warns about text past the board edge, on pads, over other text, or too \nsmall to print, and refuses copper text that touches a pad, track, or via (it has no net, so that is a short). \nFootprint references are moved with pcb_silk_tidy_plan or pcb_footprint_edit_plan, not here. Needs a live KiCad \n11 session. Apply with pcb_apply_plan: one change (one undo step in the editor), read back, DRC before and \nafter."
    )]
    pub async fn pcb_silk_plan(&self, Parameters(args): Parameters<PcbSilkArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let data = board.read().await?;
            let detail = board.read_detail().await?;
            let mut requests = Vec::new();
            for a in &args.add {
                let r = silkscreen::TextRequest {
                    text: a.text.clone(),
                    layer: a.layer.clone().unwrap_or_else(|| "F.SilkS".to_owned()),
                    at: point_arg(a.x_mm, a.y_mm)?,
                    height: nm_arg("height_mm", a.height_mm.unwrap_or(1.0))?,
                    thickness: nm_arg("thickness_mm", a.thickness_mm.unwrap_or(0.15))?,
                    angle_deg: a.angle_deg.unwrap_or(0.0),
                    knockout: a.knockout,
                };
                if !r.angle_deg.is_finite() {
                    return Err(bad_arg("angle_deg must be a number"));
                }
                let mirrored = silkscreen::check_text_request(&r)?;
                requests.push((r, mirrored));
            }
            let new: Vec<kicad_session::board::silk::NewText> = requests
                .iter()
                .map(|(r, mirrored)| kicad_session::board::silk::NewText {
                    text: r.text.trim().to_owned(),
                    at: r.at,
                    height: r.height,
                    thickness: r.thickness,
                    angle_deg: r.angle_deg,
                    mirrored: *mirrored,
                })
                .collect();
            let inks = board.measure_new_texts(&new).await?;
            let existing = board.measure_texts().await?;
            let add: Vec<_> = requests.into_iter().map(|(r, _)| r).zip(inks).collect();
            let plan = silkscreen::plan_board_text(&data, &detail, &existing, &add, &args.remove)?;
            Ok::<_, ToolError>((plan, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, fp)) => self.store_edit_plan(&cid, &board, plan, fp).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_silk_tidy_plan",
        description = "Plan tidying the silkscreen: finds every visible silkscreen text that is off the board, on pads, over \nanother part's courtyard, or touching other text (measured as KiCad draws it, not estimated), and moves the \nfootprint references (and values on silkscreen) with a problem to the nearest free place around their part \n(above, below, beside, at a corner), keeping gap_mm (default 0.2) to pads, text, and the edge. all: true places \nevery reference again; references limits it to some parts. turn: true also tries the text turned by a \nquarter, and min_height_mm lets it shrink down to that height where it fits nowhere. Text that cannot be placed \nstays and is listed as unplaced, or is hidden with hide_unplaced: true. The plan shows the findings before and \nafter. The layer is not changed, nor the size and turn unless asked (pcb_footprint_edit_plan does that). Needs a live KiCad 11 session. Apply with pcb_apply_plan: one change (one \nundo step in the editor), every text read back, DRC before and after (silk_overlap and silk_over_copper are \nits silkscreen warnings)."
    )]
    pub async fn pcb_silk_tidy_plan(&self, Parameters(args): Parameters<PcbSilkTidyArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let mut data = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            let detail = board.read_detail().await?;
            let ink = board.measure_texts().await?;
            let options = silkscreen::TidyOptions {
                references: args.references.clone(),
                all: args.all,
                gap: nm_arg("gap_mm", args.gap_mm.unwrap_or(silkscreen::DEFAULT_GAP_MM))?,
                allow_locked: args.allow_locked,
                values: args.values.unwrap_or(true),
                turn: args.turn,
                min_height: args.min_height_mm.map(|h| nm_arg("min_height_mm", h)).transpose()?,
                hide_unplaced: args.hide_unplaced,
            };
            let (plan, report) = silkscreen::plan_tidy(&data, &detail, &ink, &options)?;
            Ok::<_, ToolError>((plan, fingerprint(&data), report))
        }
        .await;
        match result {
            Ok((plan, fp, report)) => {
                let extras = serde_json::json!({
                    "findings_before": report.findings_before,
                    "moved": report.moved.iter().map(|m| serde_json::json!({
                        "reference": m.owner, "field": m.field.to_lowercase(), "was": m.was, "place": m.place,
                        "to": m.to.map(pt), "height": m.height.map(|h| mm(h.0)), "turned": m.turned,
                    })).collect::<Vec<_>>(),
                    "hidden": report.hidden.iter().map(|m| serde_json::json!({
                        "reference": m.owner, "field": m.field.to_lowercase(), "was": m.was,
                    })).collect::<Vec<_>>(),
                    "unplaced": report.unplaced.iter().map(|m| serde_json::json!({
                        "reference": m.owner, "field": m.field.to_lowercase(), "was": m.was, "why": m.place,
                    })).collect::<Vec<_>>(),
                    "findings_after": report.findings_after,
                });
                self.store_edit_plan_extras(&cid, &board, plan, fp, Some(extras)).await
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_track_edit_plan",
        description = "Plan editing the copper already on the board: delete (rip up) tracks and vias, give tracks a new \\nwidth, or lock and unlock them. select picks what: nets, layers, an area (rect in mm), ids (from \\npcb_list_tracks), tracks/vias (both by default), or all: true. Locked items are safe: a delete or width \\nchange skips them (the plan lists which) unless they are named in ids. cleanup (any of dangling_vias, \\nzero_length, duplicates) removes what a router leaves behind, on the whole board, never touching locked \\nitems. The plan lists every item touched and a count per net. Needs a live KiCad 11 session. Apply with \\npcb_apply_plan: one change (one undo step in the editor), read back, with DRC before and after; \\ndeleting tracks shows up as new unrouted connections. Routes can be made locked with pcb_route_plan."
    )]
    pub async fn pcb_track_edit_plan(&self, Parameters(args): Parameters<PcbTrackEditArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let data = board.read().await?;
            let select = match &args.select {
                Some(s) => track_selector(s)?,
                None => track_edit::Selector::default(),
            };
            let action = match (args.action.as_deref(), args.width_mm) {
                (None, None) => None,
                (None, Some(_)) => return Err(bad_arg("width_mm needs action: set_width")),
                (Some("delete"), None) => Some(track_edit::Action::Delete),
                (Some("lock"), None) => Some(track_edit::Action::Lock),
                (Some("unlock"), None) => Some(track_edit::Action::Unlock),
                (Some("set_width"), Some(w)) => Some(track_edit::Action::SetWidth(nm_arg("width_mm", w)?)),
                (Some("set_width"), None) => return Err(bad_arg("set_width needs width_mm")),
                (Some(a @ ("delete" | "lock" | "unlock")), Some(_)) => {
                    return Err(bad_arg(format!("{a} does not take width_mm")))
                }
                (Some(other), _) => {
                    return Err(bad_arg(format!(
                        "action is delete, set_width, lock, or unlock, not '{other}'"
                    )))
                }
            };
            let mut cleanup = track_edit::Cleanup::default();
            for c in &args.cleanup {
                match c.as_str() {
                    "dangling_vias" => cleanup.dangling_vias = true,
                    "zero_length" => cleanup.zero_length = true,
                    "duplicates" => cleanup.duplicates = true,
                    other => {
                        return Err(bad_arg(format!(
                            "cleanup is dangling_vias, zero_length, or duplicates, not '{other}'"
                        )))
                    }
                }
            }
            let (plan, notes) = track_edit::plan_track_edit(&data, &select, action, cleanup)?;
            let deletes = plan
                .operations
                .iter()
                .any(|o| matches!(o, BoardOp::RemoveTrack { .. } | BoardOp::RemoveVia { .. }));
            let extras = serde_json::json!({
                "per_net": per_net(&plan),
                "skipped_locked": notes.skipped_locked,
                "already_as_asked": notes.unchanged,
                "checkpoint": if deletes {
                    Some("this deletes copper: apply with checkpoint: \"before the rip-up\" (or call checkpoint_create) to be able to take it back with checkpoint_restore")
                } else { None },
            });
            Ok::<_, ToolError>((plan, extras, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, extras, fp)) => self.store_edit_plan_extras(&cid, &board, plan, fp, Some(extras)).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_rules",
        description = "Read the board's design rules: the net classes (clearance, track width, via diameter and drill, \\ndifferential pair width and gap, priority), which nets are in which class (direct assignments, then \\npatterns, else Default), the board minimums (clearance, track width, via size and ring, hole, hole to \\nhole, copper to edge and to hole, silk), the solder mask and paste margins (live sessions), and the \\nstackup (layers, thickness, material; live sessions). Read-only. Change them with pcb_rules_plan."
    )]
    pub async fn pcb_rules(&self, Parameters(args): Parameters<PcbRulesArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let state = board.read_rules().await?;
            let data = board.read().await?;
            let stackup = board.read_stackup().await?;
            Ok::<_, ToolError>((state, data.nets, stackup))
        }
        .await;
        match result {
            Ok((state, nets, stackup)) => envelope::ok(
                &cid,
                serde_json::json!({
                    "net_classes": state.classes.iter().map(|c| serde_json::json!({
                        "name": c.name, "priority": c.priority,
                        "values_mm": c.values.iter().map(|(f, v)| (rules::field_name(*f).replace(' ', "_"), mm(v.0))).collect::<BTreeMap<_, _>>(),
                        "nets": nets_in_class(&state, &nets, &c.name),
                    })).collect::<Vec<_>>(),
                    "assignments": state.assignments,
                    "patterns": state.patterns.iter().map(|(p, k)| serde_json::json!({ "pattern": p, "class": k })).collect::<Vec<_>>(),
                    "minimums_mm": state.minimums.iter().map(|(f, v)| (rules::min_name(*f).replace(' ', "_"), mm(v.0))).collect::<BTreeMap<_, _>>(),
                    "custom_rules": state.custom_rules.iter().map(|r| serde_json::json!({
                        "name": r.name, "condition": r.condition, "layer": r.layer, "severity": r.severity,
                        "constraints": r.constraints.iter().map(|c| {
                            let v = |x: Option<i64>| x.map(|x| if c.kind.is_count() { serde_json::json!(x) } else { serde_json::json!(mm(x)) });
                            serde_json::json!({ "kind": c.kind.keyword(), "min": v(c.min), "opt": v(c.opt), "max": v(c.max) })
                        }).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                    "fewest_thermal_spokes": state.min_spokes,
                    "layer_types": state.layer_types,
                    "severities": state.severities,
                    "track_sizes_mm": state.track_sizes.iter().map(|w| mm(w.0)).collect::<Vec<_>>(),
                    "via_sizes_mm": state.via_sizes.iter().map(|(d, h)| serde_json::json!({ "diameter": mm(d.0), "drill": mm(h.0) })).collect::<Vec<_>>(),
                    "mask_paste_mm": if board.is_file_session() { serde_json::Value::Null } else {
                        serde_json::json!({
                            "values": state.mask.iter().map(|(f, v)| (rules::mask_name(*f).replace(' ', "_"), mm(v.0))).collect::<BTreeMap<_, _>>(),
                            "paste_margin_ratio": state.paste_ratio,
                        })
                    },
                    "stackup": stackup,
                    "note": "Change with pcb_rules_plan.",
                }),
                board_provenance(&board),
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_rules_plan",
        description = "Plan changes to the design rules. Custom DRC rules (custom_rules: a name, a KiCad condition such as A.NetClass == 'Power', an optional layer, constraints such as track_width, length, skew, diff_pair_gap, via_count with min/opt/max in mm; remove_custom_rules), DRC severities (severities: check name to error, warning, or ignore), and the editor's predefined sizes (track_sizes_mm, via_sizes) are written over the API live and into .kicad_dru and .kicad_pro in a file session; KiCad checks every condition. Also: net_classes (create or change values: clearance_mm, track_width_mm, \\nvia_diameter_mm, via_drill_mm, diff_pair_width_mm, diff_pair_gap_mm, priority), remove_net_classes, \\nassign (a net or a wildcard pattern to a class), unassign, minimums (clearance, track width, via size \\nand ring, hole sizes, copper to edge, thermal_spokes per pad), layer_types (a copper layer as signal, power, \\nmixed, or jumper; written into the board file, so not in a gui session, and applying saves the board), and mask_paste (solder mask and paste margins). The plan lists \\neach change with the value it replaces, and warns when a class is below a board minimum (DRC would flag \\nevery track made with it). Apply with pcb_apply_plan: in a live session the rules change in the open \\nboard (pcb_save writes them to the project); with no editor, a file session edits only these keys of \\nthe .kicad_pro file after kicad-cli has accepted a copy, and keeps a .thingsvu-bak copy. Rules are \\nread back; DRC before and after is reported, not judged. Mask and paste margins need a live session."
    )]
    pub async fn pcb_rules_plan(&self, Parameters(args): Parameters<PcbRulesPlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let current = board.read_rules().await?;
            let data = board.read().await?;
            let request = rules_request(&args)?;
            if board.is_file_session() && (!request.mask.is_empty() || request.paste_ratio.is_some()) {
                return Err(ToolError::new(
                    ErrorCode::FeatureUnavailable,
                    "solder mask and paste margins are stored in the board file; open the board with a live KiCad 11 session to change them",
                ));
            }
            if board.provider() == Provider::Gui && !request.layer_types.is_empty() {
                return Err(ToolError::new(
                    ErrorCode::FeatureUnavailable,
                    "KiCad's API has no layer type, so it is written into the board file and the board reloaded, which would drop the editor's unsaved work; set it in the editor (Board Setup > Board Editor Layers), or close the editor and use a headless session",
                ));
            }
            let plan = rules::plan_rules(&current, &data.nets, &request)?;
            Ok::<_, ToolError>((plan, rules_fingerprint(&current)))
        }
        .await;
        match result {
            Ok((plan, fp)) => {
                let plan_id = self.next_pcb_plan_id();
                let warnings = plan.warnings.clone();
                let body = serde_json::json!({
                    "plan_id": plan_id,
                    "kind": "rules",
                    "can_apply": true,
                    "changes": plan.changes.iter().map(rule_change_json).collect::<Vec<_>>(),
                    "warnings": plan.warnings,
                    "via": if board.is_file_session() { "the .kicad_pro file (a backup is kept)" } else { "the open board; pcb_save writes the project" },
                    "note": "Nothing has changed. Apply with pcb_apply_plan after the user confirms.",
                });
                self.state.pending_updates.lock().await.insert(
                    plan_id,
                    PendingUpdate {
                        session_id: board.id().to_owned(),
                        fingerprint: fp,
                        applied_with: None,
                        work: PendingWork::Rules(Box::new(plan)),
                    },
                );
                envelope::ok(&cid, body, board_provenance(&board), warnings)
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_stackup_plan",
        description = "Plan the board's physical stackup: a preset (two_layer_1_6, four_layer_1_6, six_layer_1_6; nominal \
builds, check them against your fab's), the number of copper layers (an even number; new inner layers get a \
generic build), copper weights (outer_copper_oz, inner_copper_oz), dielectrics by index from the top (thickness_mm, \
epsilon_r, loss_tangent, material), the finish, and a target thickness to check against. The plan lists each \
layer's change, the checks (symmetry, total thickness, plausible values), and the 50 ohm track width on each \
layer before and after (net classes sized for impedance need a new look after a change). Applying (pcb_apply_plan) \
takes a checkpoint, changes the layer count over the API, writes the stackup into the board file (KiCad 11's API \
cannot write it), and reloads the board: a live board must be saved first; copper layers that go away must be \
empty; the KiCad editor's board is refused (use Board Setup there). A file session can change values but not the \
layer count. The stackup is read back and compared."
    )]
    pub async fn pcb_stackup_plan(&self, Parameters(args): Parameters<PcbStackupArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let current = board.stackup().await?;
            let finish = board.finish().await?;
            let request = kicad_domain::stackup_edit::StackupRequest {
                preset: args.preset.map(Into::into),
                copper_layers: args.copper_layers,
                outer_copper_oz: args.outer_copper_oz,
                inner_copper_oz: args.inner_copper_oz,
                dielectrics: args
                    .dielectrics
                    .iter()
                    .map(|d| kicad_domain::stackup_edit::DielectricChange {
                        index: d.index,
                        thickness_mm: d.thickness_mm,
                        epsilon_r: d.epsilon_r,
                        loss_tangent: d.loss_tangent,
                        material: d.material.clone(),
                    })
                    .collect(),
                finish: args.finish.clone(),
                target_thickness_mm: args.target_thickness_mm,
            };
            let (target, changes, findings) =
                kicad_domain::stackup_edit::plan_stackup(&current, finish.as_deref(), &request);
            Ok::<_, ToolError>((current, target, changes, findings))
        }
        .await;
        match result {
            Ok((current, target, changes, findings)) => {
                let can_apply = !kicad_domain::validation::has_errors(&findings) && !changes.is_empty();
                let plan_id = self.next_pcb_plan_id();
                let body = serde_json::json!({
                    "plan_id": plan_id,
                    "kind": "stackup",
                    "can_apply": can_apply,
                    "changes": changes,
                    "findings": findings,
                    "stackup": target.stackup,
                    "finish": target.finish,
                    "thickness_mm": kicad_domain::impedance::um(target.stackup.thickness_mm()),
                    "width_50_ohm_mm": {
                        "before": kicad_domain::stackup_edit::widths_50_ohm(&current),
                        "after": kicad_domain::stackup_edit::widths_50_ohm(&target.stackup),
                    },
                    "note": if changes.is_empty() { "the stackup is already this; nothing to apply" } else {
                        "Nothing has changed. Apply with pcb_apply_plan after the user confirms; a checkpoint is taken first."
                    },
                });
                if can_apply {
                    self.state.pending_updates.lock().await.insert(
                        plan_id,
                        PendingUpdate {
                            session_id: board.id().to_owned(),
                            fingerprint: stackup_fingerprint(&current),
                            applied_with: None,
                            work: PendingWork::Stackup(Box::new(target)),
                        },
                    );
                }
                envelope::ok(&cid, body, board_provenance(&board), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_move_plan",
        description = "Plan moving named footprints: each entry gives a reference and an absolute place \n(x_mm, y_mm) or an offset (dx_mm, dy_mm), a turn (rotation_deg, or rotate_by_deg), a side (front or \nback; a flip as in KiCad), and lock true or false. Absolute places snap to grid_mm (0.5; 0 for none); \noffsets are exact. Locked footprints are refused unless allow_locked is true. The plan lists every move \nwith the overlaps and footprints outside the outline before and after. Needs a live KiCad 11 session. \nApply with pcb_apply_plan; every pad is read back."
    )]
    pub async fn pcb_move_plan(&self, Parameters(args): Parameters<PcbMoveArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let mut data = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            let requests = args.moves.iter().map(move_request).collect::<Result<Vec<_>, _>>()?;
            let plan = board_edit::plan_moves(&data, &requests, args.grid_mm.unwrap_or(board_edit::DEFAULT_GRID_MM))?;
            Ok::<_, ToolError>((plan, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, fp)) => self.store_edit_plan(&cid, &board, plan, fp).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_place_plan",
        description = "Plan placing the footprints inside the board outline: the IC with the most pads in \\nthe middle, connectors on the nearest edge (or the one an edge hint names), decoupling capacitors beside \\nthe IC pin on their supply, the other parts near what they connect to; then an improvement loop on \\nestimated wire length with overlaps and parts outside the outline heavily penalised. Deterministic. \\nLocked footprints and mounting holes stay; hints: keep, place (exact), near, edge, groups, side, only. Parts \\ninside a rectangle drawn on the schematic are kept together. The plan lists every move and the measured \\nresult before and after (wire length, overlaps, outside, decoupling distances, connector edge distances). \\nNeeds an outline (pcb_outline_plan) and a live KiCad 11 session. Apply with pcb_apply_plan; adjust with \\npcb_move_plan."
    )]
    pub async fn pcb_place_plan(&self, Parameters(args): Parameters<PcbPlaceArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let mut data = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            let mut groups = args.groups.clone();
            if args.use_schematic_blocks.unwrap_or(true) {
                let schematic = match schematic_for(&board, args.schematic_path.as_deref()) {
                    Ok(p) => Some(p),
                    Err(e) if args.schematic_path.is_some() => return Err(e),
                    Err(_) => None,
                };
                if let Some(path) = schematic {
                    if let Ok(sheets) = kicad_sexpr::hierarchy::load(&path) {
                        let on_board: std::collections::BTreeSet<&str> =
                            data.footprints.iter().map(|f| f.reference.as_str()).collect();
                        // Sheet by sheet: the drawings of different sheets overlap.
                        for block in sheets.designs().values().flat_map(placement::schematic_blocks) {
                            let block: Vec<String> =
                                block.into_iter().filter(|r| on_board.contains(r.as_str())).collect();
                            if block.len() >= 2 && !groups.contains(&block) {
                                groups.push(block);
                            }
                        }
                    }
                }
            }
            let hints = PlaceHints {
                keep: args.keep.clone(),
                place: args
                    .place
                    .iter()
                    .map(|p| {
                        Ok(PinnedPlace {
                            reference: p.reference.clone(),
                            at: point_arg(p.x_mm, p.y_mm)?,
                            rotation_deg: p.rotation_deg,
                        })
                    })
                    .collect::<Result<_, ToolError>>()?,
                near: args
                    .near
                    .iter()
                    .map(|n| NearHint {
                        reference: n.reference.clone(),
                        target: n.target.clone(),
                        max_mm: n.max_mm.unwrap_or(5.0),
                    })
                    .collect(),
                edge: args
                    .edge
                    .iter()
                    .map(|e| {
                        placement::Edge::parse(&e.edge)
                            .map(|edge| (e.reference.clone(), edge))
                            .ok_or_else(|| bad_arg(format!("{}: edge is left, right, top, or bottom", e.reference)))
                    })
                    .collect::<Result<_, _>>()?,
                groups,
                side: args
                    .side
                    .iter()
                    .map(|s| match s.side.as_str() {
                        "front" => Ok((s.reference.clone(), false)),
                        "back" => Ok((s.reference.clone(), true)),
                        other => Err(bad_arg(format!("{}: side is front or back, not {other}", s.reference))),
                    })
                    .collect::<Result<_, _>>()?,
                only: args.only.clone(),
            };
            let defaults = PlaceOptions::default();
            let options = PlaceOptions {
                grid_mm: args.grid_mm.unwrap_or(defaults.grid_mm),
                edge_clearance_mm: args.edge_clearance_mm.unwrap_or(defaults.edge_clearance_mm),
                spacing_mm: args.spacing_mm.unwrap_or(defaults.spacing_mm),
                ..defaults
            };
            let (plan, report) = placement::plan_placement(&data, &hints, &options)?;
            Ok::<_, ToolError>((plan, report, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, report, fp)) => {
                let extra = serde_json::to_value(&report).unwrap_or_default();
                self.store_edit_plan_with(&cid, &board, plan, fp, Some(extra)).await
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_route_plan",
        description = "Plan tracks and vias for named nets. Each route is a list of points (pads as \\nREF.PAD, or x_mm/y_mm); a point's layer applies to the segment leaving it, and a change of layer puts a \\nvia there from the net class (none at a through-hole pad). A route of two points with no layers is given \\na path: straight if clear, else a 45° dogleg or an L, on the asked layer or either outer layer, the \\nshortest that keeps clearance. Widths, clearances, and vias come from the board's net classes and \\nminimums. Every segment and via is checked against other nets' pads, tracks, vias, and holes and the \\nboard edge; a route that cannot keep clearance refuses the whole plan with the reason, or with on_conflict: skip is left \nout and listed under refused with the item in its way while the others are planned. Pads are checked by KiCad's \nexact outline. to_plane: GND on a point ties it to that net's pour on another layer with a via \n(a pad to an inner plane: the pad, then a place beside it with to_plane). Zones are not \\nchecked (a pour is refilled around tracks). Needs a live KiCad 11 session. Apply with pcb_apply_plan, \\nwhich runs DRC before and after. \\nUse it for deliberate tracks: power, short links, fixed paths. It finds only simple paths. For nets with many pads or routes that must find their way around parts, use pcb_autoroute_plan (Freerouting); the route plan then places only what you name. To change tracks that are already on the board (rip up, widen, lock), use pcb_track_edit_plan; to see them, pcb_list_tracks."
    )]
    pub async fn pcb_route_plan(&self, Parameters(args): Parameters<PcbRouteArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let skip = match args.on_conflict.as_deref() {
                None | Some("refuse") => false,
                Some("skip") => true,
                Some(other) => return Err(bad_arg(format!("on_conflict is refuse or skip, not '{other}'"))),
            };
            let (data, pad_shapes) = read_for_routing(&board).await?;
            let rules = board.routing_rules(&data.nets).await?;
            let fills = if args.routes.iter().flat_map(|r| &r.points).any(|p| p.to_plane.is_some()) {
                board.zone_fills().await?
            } else {
                Vec::new()
            };
            let requests = args
                .routes
                .iter()
                .enumerate()
                .map(|(i, r)| route_request(i, r))
                .collect::<Result<Vec<_>, _>>()?;
            let planned = routing::plan_routes_with(&data, &rules, &fills, &requests, skip).map_err(|mut e| {
                if e.message.contains("cannot keep their clearance") {
                    e.message = format!(
                        "{} - pcb_route_plan only finds simple paths. {}",
                        e.message,
                        self.autoroute_hint()
                    );
                }
                e
            })?;
            let (plan, summaries, refused) = (planned.plan, planned.routes, planned.refused);
            let used: BTreeMap<&str, serde_json::Value> = summaries
                .iter()
                .map(|s| {
                    let r = rules.of(&s.net);
                    (
                        s.net.as_str(),
                        serde_json::json!({
                            "clearance": mm(r.clearance.0), "track_width": mm(r.track_width.0),
                            "via_diameter": mm(r.via_diameter.0), "via_drill": mm(r.via_drill.0),
                        }),
                    )
                })
                .collect();
            let measured = serde_json::json!({
                "routes": summaries,
                "pad_shapes": pad_shapes,
                "rules": used,
                "copper_edge_clearance": mm(rules.copper_edge_clearance.0),
            });
            Ok::<_, ToolError>((plan, measured, refused, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, measured, refused, fp)) => {
                // What the server chose for the user (Phase 22.2), kept in the journal.
                let extras = serde_json::json!({
                    "measured": measured,
                    "refused": refused,
                    "assumed": ["where a width, clearance, or via was not given, each net's class gave it (listed under measured.rules)"],
                });
                self.store_edit_plan_extras(&cid, &board, plan, fp, Some(extras)).await
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_zone_plan",
        description = "Plan copper pours: for each zone a net (ground first), its copper layers (default \\nall), and the whole board or a rect or polygon in mm; clearance (default the net class's), minimum width \\n(0.25), pad connection thermal (default), solid, none, or pth_thermal, thermal gap and spoke width (0.5), priority, \\nname. A net that already has a zone on those layers is refused unless replace is true; a locked zone is \\nnever deleted. The plan lists each zone, its area, the pads of the net inside it, and warnings (a pour \\nthat reaches no pad, overlapping pours of two nets with the same priority). Needs a live KiCad 11 \\nsession. Apply with pcb_apply_plan: the zones are created in one commit, then every zone is refilled \\n(a second undo step in the editor), read back, and checked with DRC before and after. \\nislands: remove (default), keep, or below_area with islands_below_mm2 says what a refill does with copper \\nthat connects to nothing; every apply that refills reports each pour's pieces and islands per layer, and \\nthe thermal spokes each pad got. pcb_zone_edit_plan changes a pour that is there. \\npad_connections [{pad: U1.2, connection: none|thermal|full|pth_thermal|inherited}] overrides how pours \\nmeet single pads (also without zones), and spoke_angle_deg turns a pad's thermal spokes (KiCad keeps the \\nangle on the pad, not on the pour). Stitching vias between the layers: pcb_stitch_plan."
    )]
    pub async fn pcb_zone_plan(&self, Parameters(args): Parameters<PcbZoneArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let data = board.read().await?;
            let rules = board.routing_rules(&data.nets).await?;
            let requests = args
                .zones
                .iter()
                .enumerate()
                .map(|(i, z)| zone_request(i, z, &data.copper_layers))
                .collect::<Result<Vec<_>, _>>()?;
            if requests.is_empty() && args.pad_connections.is_empty() {
                return Err(bad_arg("nothing to do; give zones, pad_connections, or both"));
            }
            // Per-pad overrides are 15.2's pad edits, applied in the same change as the pours.
            let pad_plan = if args.pad_connections.is_empty() {
                None
            } else {
                let mut by_ref: Vec<footprint_edit::FootprintEditRequest> = Vec::new();
                for c in &args.pad_connections {
                    let (reference, number) = c
                        .pad
                        .split_once('.')
                        .ok_or_else(|| bad_arg(format!("pad '{}' is REF.PAD, like U1.2", c.pad)))?;
                    let edit = footprint_edit::PadEdit {
                        number: number.to_owned(),
                        zone_connection: c.connection.clone(),
                        spoke_angle_deg: c.spoke_angle_deg,
                        ..Default::default()
                    };
                    match by_ref.iter_mut().find(|r| r.reference == reference) {
                        Some(r) => r.pads.push(edit),
                        None => by_ref.push(footprint_edit::FootprintEditRequest {
                            reference: reference.to_owned(),
                            pads: vec![edit],
                            ..Default::default()
                        }),
                    }
                }
                let detail = board.read_detail().await?;
                Some(footprint_edit::plan_footprint_edits(&data, &detail, &by_ref)?)
            };
            let (plan, summaries) = match (requests.is_empty(), pad_plan) {
                (true, Some(pads)) => (pads, Vec::new()),
                (false, pads) => {
                    let (mut plan, summaries) = zones::plan_zones(&data, &rules, &requests)?;
                    if let Some(pads) = pads {
                        plan.operations.extend(pads.operations);
                        plan.warnings.extend(pads.warnings);
                    }
                    (plan, summaries)
                }
                (true, None) => unreachable!("checked above"),
            };
            let measured = serde_json::json!({ "zones": summaries });
            Ok::<_, ToolError>((plan, measured, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, measured, fp)) => self.store_edit_plan_with(&cid, &board, plan, fp, Some(measured)).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_stitch_plan",
        description = "Plan stitching vias on one net (default GND) that tie its pours on the outer layers together: \npattern grid (rows and columns pitch_mm apart over the board or an area rect) or edge (a row along each board \nedge, inset_mm in from it). Vias take the net class's size unless via_diameter_mm and via_drill_mm are given. \nEach place is checked as a routed via is (other nets' pads, tracks, vias, and holes at the clearance, the board \nedge), kept off the net's own pads and vias, out of courtyards unless under_parts: true, and used only where the \nnet's pour is filled on both outer layers, so no via dangles; the plan counts the places left out, by reason. Pour \nthe net first (pcb_zone_plan). Needs a live KiCad 11 session. Apply with pcb_apply_plan: one change, the zones \nrefilled, every via read back, DRC before and after, the pours' pieces and islands reported."
    )]
    pub async fn pcb_stitch_plan(&self, Parameters(args): Parameters<PcbStitchArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let (mut data, pad_shapes) = read_for_routing(&board).await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut data, &libs);
            let rules = board.routing_rules(&data.nets).await?;
            let fills = board.zone_fills().await?;
            let pitch = nm_arg("pitch_mm", args.pitch_mm.unwrap_or(5.0))?;
            let pattern = match args.pattern.as_deref().unwrap_or("grid") {
                "grid" => stitching::Pattern::Grid { pitch },
                "edge" => stitching::Pattern::Edge {
                    pitch,
                    inset: nm_arg("inset_mm", args.inset_mm.unwrap_or(1.0))?,
                },
                other => return Err(bad_arg(format!("pattern is grid or edge, not '{other}'"))),
            };
            if args.inset_mm.is_some() && matches!(pattern, stitching::Pattern::Grid { .. }) {
                return Err(bad_arg("inset_mm goes with pattern: edge"));
            }
            let via = match (args.via_diameter_mm, args.via_drill_mm) {
                (None, None) => None,
                (Some(d), Some(h)) => Some((nm_arg("via_diameter_mm", d)?, nm_arg("via_drill_mm", h)?)),
                _ => return Err(bad_arg("give via_diameter_mm and via_drill_mm together")),
            };
            let area = args
                .area
                .as_ref()
                .map(|r| {
                    Ok::<_, ToolError>(
                        Rect::from_points([point_arg(r.min.x_mm, r.min.y_mm)?, point_arg(r.max.x_mm, r.max.y_mm)?])
                            .expect("two corners"),
                    )
                })
                .transpose()?;
            let request = stitching::StitchRequest {
                net: args.net.clone().unwrap_or_else(|| "GND".to_owned()),
                pattern,
                area,
                via,
                under_parts: args.under_parts,
                locked: args.locked,
            };
            let (plan, summary) = stitching::plan_stitching(&data, &rules, &fills, &request)?;
            Ok::<_, ToolError>((plan, summary, pad_shapes, fingerprint(&data)))
        }
        .await;
        match result {
            Ok((plan, summary, pad_shapes, fp)) => {
                self.store_edit_plan_extras(
                    &cid,
                    &board,
                    plan,
                    fp,
                    Some(serde_json::json!({ "stitching": summary, "pad_shapes": pad_shapes })),
                )
                .await
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_zone_edit_plan",
        description = "Plan changing copper pours that are on the board, keeping each pour's identity and every setting not \nnamed: clearance, minimum width, pad connection (thermal, solid, none, pth_thermal), thermal gap, spoke width, \npriority, islands, name, layers, and the outline (rect, polygon, or whole_board). Name a pour by its name, id, \nor net (when the net has one pour). Without zones it lists the pours with their settings and plans nothing. The \nplan shows each pour before and after, and warns about pads a new outline leaves out, a clearance below the net \nclass's, and overlaps at one priority; spokes thinner than the minimum width are refused, as the fill drops \nthem. Needs a live KiCad 11 session. Apply with pcb_apply_plan: one change, every zone refilled, every pour \nread back setting by setting, the thermal spokes each pad got, DRC before and after (a worse DRC rolls the \nchange back). New pours: pcb_zone_plan. Single pads and the turn of their spokes: pad_connections there."
    )]
    pub async fn pcb_zone_edit_plan(&self, Parameters(args): Parameters<PcbZoneEditArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let pours = board.pours().await?;
            if args.zones.is_empty() {
                return Ok((pours, None));
            }
            let data = board.read().await?;
            let rules = board.routing_rules(&data.nets).await?;
            let requests = args
                .zones
                .iter()
                .map(zone_edit_request)
                .collect::<Result<Vec<_>, _>>()?;
            let plan = zone_edit::plan_zone_edits(&data, &rules, &pours, &requests)?;
            Ok::<_, ToolError>((pours, Some((plan, fingerprint(&data)))))
        }
        .await;
        match result {
            Ok((_, Some((plan, fp)))) => self.store_edit_plan(&cid, &board, plan, fp).await,
            Ok((pours, None)) => envelope::ok(
                &cid,
                serde_json::json!({
                    "pours": pours.iter().map(|p| {
                        let mut v = zone_spec_json(&p.spec);
                        v["id"] = serde_json::json!(p.id);
                        v["locked"] = serde_json::json!(p.locked);
                        v["plain_outline"] = serde_json::json!(p.plain_outline);
                        v
                    }).collect::<Vec<_>>(),
                    "units": "mm",
                    "note": "Nothing is planned. Give zones with what to change.",
                }),
                board_provenance(&board),
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_connectivity",
        description = "Show how each net's copper hangs together: its pockets, the groups of pads, tracks, vias, and pour \npieces that touch each other and nothing else of the net. A net in two or more pockets is not connected (a \nconnector's ground pins in a pocket of their own, a pour piece cut off by a track); each pocket lists its pads, \ntrack and via counts, pour pieces, and a place. By default only nets that fall apart are listed (all: true lists \nevery net); nets limits it. Pours are counted in live sessions (their filled copper); a file session counts pads, \ntracks, and vias only. spokes: true (live sessions) also counts the thermal spokes each pad has to its pours, \nas DRC does for starved_thermal, against the board's minimum (a custom rule that allows a pad fewer is not counted in). Read only. KiCad's DRC unrouted count is the final word."
    )]
    pub async fn pcb_connectivity(&self, Parameters(args): Parameters<PcbConnectivityArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let data = board.read().await?;
            for n in &args.nets {
                if !data.nets.contains(n) {
                    return Err(bad_arg(format!("the board has no net '{n}' (use pcb_list_nets)")));
                }
            }
            let (fills, pours) = if board.is_live() {
                (board.zone_fills().await?, "counted")
            } else {
                (Vec::new(), "not counted (a file session; open the board headless to count them)")
            };
            let all = kicad_domain::pockets::pockets(&data, &fills, &args.nets);
            let split: Vec<_> = all.iter().filter(|n| n.split()).collect();
            let listed: Vec<&kicad_domain::pockets::NetPockets> =
                if args.all { all.iter().collect() } else { split.clone() };
            let spokes = if args.spokes {
                refuse_unless_live(&board)?;
                let (mut pads, report) = thermal_spokes(&board).await?;
                if !args.nets.is_empty() {
                    let on_nets: std::collections::BTreeSet<String> = data
                        .footprints
                        .iter()
                        .flat_map(|f| {
                            f.pads
                                .iter()
                                .filter(|p| args.nets.contains(&p.net))
                                .map(move |p| format!("{}.{}", f.reference, p.number))
                        })
                        .collect();
                    pads.retain(|p| on_nets.contains(&p.pad));
                }
                Some(serde_json::json!({ "summary": report, "pads": pads }))
            } else {
                None
            };
            Ok::<_, ToolError>(serde_json::json!({
                "thermal_spokes": spokes,
                "nets_checked": all.len(),
                "nets_split": split.len(),
                "split_nets": split.iter().map(|n| serde_json::json!({ "net": n.net, "pockets": n.pockets.len() })).collect::<Vec<_>>(),
                "nets": listed,
                "pours": pours,
                "note": "Pockets are found from pad boxes, track centre lines, vias, and pour outlines; pcb_run_drc gives KiCad's own unrouted connections.",
            }))
        }
        .await;
        match result {
            Ok(body) => envelope::ok(&cid, body, board_provenance(&board), vec![]),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_impedance",
        description = "Controlled impedance from the board's stackup (copper and dielectric thicknesses, εr), with \nclosed-form formulas: outer layers as microstrip (Hammerstad and Jensen), inner layers as stripline (Wheeler, \nasymmetric when the planes are not equidistant), pairs edge-coupled (IPC-2141). Gives, per layer, the impedance \nof width_mm (and of a pair with gap_mm), the width for target_ohms, and the width (or with width_mm the gap) for \ndiff_target_ohms; with nothing asked, the widths for 50 Ω and for a 90 Ω pair at 0.2 mm. targets checks net \nclasses: each class's track width against single_ended_ohms and its diff pair width and gap against \ndifferential_ohms, on every signal layer, with the width that would pass. Estimates, about ±10%, solder mask \nnot counted: not a field solver; confirm with the board house's stackup before ordering. Read only; file \nsessions read the stackup from the board file. A board with no stackup uses KiCad's default (said so). Lower-level tool: for most boards set the need once with pcb_intent_plan, which uses this."
    )]
    pub async fn pcb_impedance(&self, Parameters(args): Parameters<PcbImpedanceArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let positive = |v: Option<f64>, what: &str, lo: f64, hi: f64| -> Result<Option<f64>, ToolError> {
                match v {
                    Some(x) if !x.is_finite() || x < lo || x > hi => {
                        Err(bad_arg(format!("{what} is {lo} to {hi}")))
                    }
                    other => Ok(other),
                }
            };
            let width = positive(args.width_mm, "width_mm", 0.02, 20.0)?;
            let gap = positive(args.gap_mm, "gap_mm", 0.02, 20.0)?;
            let target = positive(args.target_ohms, "target_ohms", 10.0, 200.0)?;
            let diff = positive(args.diff_target_ohms, "diff_target_ohms", 20.0, 300.0)?;
            let stackup = board.stackup().await?;
            let copper: Vec<String> = stackup.copper_layers().iter().map(|s| (*s).to_owned()).collect();
            for l in &args.layers {
                if !copper.contains(l) {
                    return Err(bad_arg(format!(
                        "'{l}' is not a copper layer of the stackup ({})",
                        copper.join(", ")
                    )));
                }
            }
            let layers: Vec<String> = if args.layers.is_empty() { copper.clone() } else { args.layers.clone() };
            use kicad_domain::impedance::{um, LineGeometry};
            let round = |x: f64| (x * 10.0).round() / 10.0;
            let geometry_json = |g: &LineGeometry| match *g {
                LineGeometry::Microstrip { h, er, t } => serde_json::json!({
                    "kind": "microstrip", "dielectric_mm": um(h), "epsilon_r": round(er * 10.0) / 10.0, "copper_mm": um(t),
                }),
                LineGeometry::Stripline { h1, h2, er, t } => serde_json::json!({
                    "kind": "stripline", "above_mm": um(h1), "below_mm": um(h2), "epsilon_r": round(er * 10.0) / 10.0,
                    "copper_mm": um(t),
                }),
            };
            let nothing_asked = width.is_none() && target.is_none() && diff.is_none() && args.targets.is_empty();
            let mut per_layer = Vec::new();
            for l in &layers {
                let Some(g) = stackup.geometry(l) else { continue };
                let mut row = serde_json::json!({ "layer": l, "geometry": geometry_json(&g) });
                if let Some(w) = width {
                    let r = g.line(w, gap);
                    row["width_mm"] = serde_json::json!(w);
                    row["z0_ohms"] = serde_json::json!(round(r.z0));
                    row["eps_eff"] = serde_json::json!((r.eps_eff * 100.0).round() / 100.0);
                    row["delay_ps_per_mm"] = serde_json::json!((r.delay_ps_per_mm * 100.0).round() / 100.0);
                    if let (Some(s), Some(z)) = (gap, r.zdiff) {
                        row["gap_mm"] = serde_json::json!(s);
                        row["zdiff_ohms"] = serde_json::json!(round(z));
                    }
                }
                if let Some(t) = target {
                    row["width_for_target_mm"] = serde_json::json!(g.width_for(t, None).map(um));
                }
                if let Some(d) = diff {
                    match width {
                        Some(w) => row["gap_for_diff_target_mm"] = serde_json::json!(g.gap_for(d, w).map(um)),
                        None => {
                            let s = gap.unwrap_or(0.2);
                            row["diff_gap_mm"] = serde_json::json!(s);
                            row["width_for_diff_target_mm"] = serde_json::json!(g.width_for(d, Some(s)).map(um));
                        }
                    }
                }
                if nothing_asked {
                    row["width_for_50_ohms_mm"] = serde_json::json!(g.width_for(50.0, None).map(um));
                    row["width_for_90_ohm_pair_at_0_2_mm"] = serde_json::json!(g.width_for(90.0, Some(0.2)).map(um));
                }
                per_layer.push(row);
            }
            // Net classes against targets.
            let mut checks = Vec::new();
            if !args.targets.is_empty() {
                let rules = board.read_rules().await?;
                for t in &args.targets {
                    let tol = positive(t.tolerance_pct, "tolerance_pct", 0.0, 50.0)?.unwrap_or(10.0) / 100.0;
                    let Some(class) = rules.class(&t.net_class) else {
                        return Err(bad_arg(format!(
                            "no net class '{}' (pcb_rules lists them)",
                            t.net_class
                        )));
                    };
                    if t.single_ended_ohms.is_none() && t.differential_ohms.is_none() {
                        return Err(bad_arg(format!(
                            "{}: give single_ended_ohms, differential_ohms, or both",
                            t.net_class
                        )));
                    }
                    let value = |f: kicad_domain::rules::ClassField| class.values.get(&f).map(|n| n.0 as f64 / 1e6);
                    for l in &layers {
                        let Some(g) = stackup.geometry(l) else { continue };
                        if let Some(target) = t.single_ended_ohms {
                            let check = match value(kicad_domain::rules::ClassField::TrackWidth) {
                                Some(w) => {
                                    let z = g.line(w, None).z0;
                                    serde_json::json!({
                                        "net_class": t.net_class, "layer": l, "kind": "single_ended",
                                        "width_mm": w, "ohms": round(z), "target_ohms": target,
                                        "pass": (z - target).abs() <= target * tol,
                                        "width_that_passes_mm": g.width_for(target, None).map(um),
                                    })
                                }
                                None => serde_json::json!({
                                    "net_class": t.net_class, "layer": l, "kind": "single_ended", "pass": false,
                                    "note": "the class sets no track width",
                                }),
                            };
                            checks.push(check);
                        }
                        if let Some(target) = t.differential_ohms {
                            let check = match (
                                value(kicad_domain::rules::ClassField::DiffPairWidth),
                                value(kicad_domain::rules::ClassField::DiffPairGap),
                            ) {
                                (Some(w), Some(s)) => {
                                    let z = g.line(w, Some(s)).zdiff.unwrap_or(0.0);
                                    serde_json::json!({
                                        "net_class": t.net_class, "layer": l, "kind": "differential",
                                        "width_mm": w, "gap_mm": s, "ohms": round(z), "target_ohms": target,
                                        "pass": (z - target).abs() <= target * tol,
                                        "width_that_passes_mm": g.width_for(target, Some(s)).map(um),
                                        "gap_that_passes_mm": g.gap_for(target, w).map(um),
                                    })
                                }
                                _ => serde_json::json!({
                                    "net_class": t.net_class, "layer": l, "kind": "differential", "pass": false,
                                    "note": "the class sets no diff pair width and gap (pcb_rules_plan sets them)",
                                }),
                            };
                            checks.push(check);
                        }
                    }
                }
            }
            let mut warnings = vec![
                "estimates from closed-form formulas, about ±10%, solder mask not counted: not a field solver; confirm with the board house's stackup before ordering".to_owned(),
            ];
            if stackup.source == "default" {
                warnings.push("the board names no stackup, so KiCad's default two-layer 1.6 mm FR-4 is assumed; set the real one in Board Setup > Physical Stackup".to_owned());
            }
            let failing = checks.iter().filter(|c| c["pass"] == false).count();
            Ok::<_, ToolError>((
                serde_json::json!({
                    "stackup": stackup,
                    "board_thickness_mm": um(stackup.thickness_mm()),
                    "layers": per_layer,
                    "class_checks": checks,
                    "class_checks_failing": failing,
                }),
                warnings,
            ))
        }
        .await;
        match result {
            Ok((body, warnings)) => envelope::ok(&cid, body, board_provenance(&board), warnings),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_diff_pairs",
        description = "Measure the differential pairs on the board (nets whose names differ only in a final +/- or P/N, \nas KiCad pairs them): each side's routed length (vias counted as the board's thickness), the mismatch in mm and \nin ps (from the stackup), how much of the pair runs side by side and at what gap, against the net class's diff \npair width and gap and max_skew_mm (default 0.15). Findings say what is off and which tool fixes it \n(pcb_length_match_plan for the mismatch). Read only; file sessions too. KiCad's Specctra export carries no pair \ninformation, so Freerouting routes the two sides apart: route pairs with pcb_diff_pair_plan (locked), then \nautoroute the rest."
    )]
    pub async fn pcb_diff_pairs(&self, Parameters(args): Parameters<PcbDiffPairsArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            use kicad_domain::diff_pairs;
            let data = board.read().await?;
            let max_skew = args.max_skew_mm.unwrap_or(0.15);
            if !(0.0..=100.0).contains(&max_skew) {
                return Err(bad_arg("max_skew_mm is 0 to 100"));
            }
            let all = diff_pairs::find_pairs(&data.nets);
            let pairs: Vec<diff_pairs::Pair> = if args.pairs.is_empty() {
                all.clone()
            } else {
                args.pairs
                    .iter()
                    .map(|name| {
                        diff_pairs::pair_named(&data.nets, name).ok_or_else(|| {
                            bad_arg(format!(
                                "no pair '{name}' (pairs: {})",
                                all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
                            ))
                        })
                    })
                    .collect::<Result<_, _>>()?
            };
            let stackup = board.stackup().await?;
            let classes = self.pair_classes(&board, &data.nets).await?;
            let reports: Vec<diff_pairs::PairReport> = pairs
                .iter()
                .map(|p| {
                    let (w, g) = classes(&p.p);
                    let delay = stackup
                        .geometry(&data.copper_layers.first().cloned().unwrap_or_else(|| "F.Cu".into()))
                        .map_or(6.0, |geo| geo.line(w.0 as f64 / 1e6, None).delay_ps_per_mm);
                    diff_pairs::measure(&data, p, w, g, stackup.thickness_mm(), delay, max_skew)
                })
                .collect();
            let with_findings = reports.iter().filter(|r| !r.findings.is_empty()).count();
            Ok::<_, ToolError>(serde_json::json!({
                "pairs": reports,
                "count": reports.len(),
                "with_findings": with_findings,
                "note": "Lengths are track centre lines (arcs end to end) plus the board's thickness per via; the skew uses the outer layer's delay. KiCad's DRC checks the pair gap and uncoupled length itself (diff_pair_gap_out_of_range, diff_pair_uncoupled_length_too_long).",
            }))
        }
        .await;
        match result {
            Ok(body) => envelope::ok(&cid, body, board_provenance(&board), vec![]),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_diff_pair_plan",
        description = "Plan routing a differential pair together: from its start pads [P, N] to its end pads [P, N], two \ntracks offset from one centre line (through the waypoints given, turns of 90° or less, corners mitred) at the \nnet class's diff pair width and gap (or width_mm, gap_mm), with short fan-outs into the pads, on one layer. P keeps \nthe side its start pad is on; pads that swap sides between the ends are refused (the tracks would cross). Every \nsegment is checked for clearance against other nets as pcb_route_plan does. The plan gives both lengths and the \nmismatch. A pair that goes through series parts (resistors, coupling capacitors, a choke) is routed whole with \nthrough: every section as a pair, matched over the whole path. Needs a live KiCad 11 session. Apply with pcb_apply_plan (DRC before and after); match the lengths of \na pair without series parts with pcb_length_match_plan. Lower-level tool: for most boards set the need once with pcb_intent_plan, which uses this."
    )]
    pub async fn pcb_diff_pair_plan(&self, Parameters(args): Parameters<PcbDiffPairPlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            use kicad_domain::diff_pairs;
            use kicad_domain::routing::{RouteEnd, RoutePoint, RouteRequest};
            refuse_unless_live(&board)?;
            let (data, _) = read_for_routing(&board).await?;
            let pair = diff_pairs::pair_named(&data.nets, &args.pair)
                .ok_or_else(|| bad_arg(format!("no pair '{}' (pcb_diff_pairs lists them)", args.pair)))?;
            if args.start.len() != 2 || args.end.len() != 2 {
                return Err(bad_arg(
                    "start and end are each [P pad, N pad], like [\"J1.2\", \"J1.3\"]",
                ));
            }
            let max_skew = args.max_skew_mm.unwrap_or(0.15);
            if !(0.0..=100.0).contains(&max_skew) {
                return Err(bad_arg("max_skew_mm is 0 to 100"));
            }
            let points = |w: &[XyMm]| w.iter().map(|w| point_arg(w.x_mm, w.y_mm)).collect::<Result<Vec<_>, _>>();
            let through = args
                .through
                .iter()
                .map(|t| {
                    Ok(diff_pairs::Through {
                        p: t.p.clone(),
                        n: t.n.clone(),
                        waypoints: points(&t.waypoints)?,
                    })
                })
                .collect::<Result<Vec<_>, ToolError>>()?;
            let sections = diff_pairs::sections(
                &data,
                &pair,
                (&args.start[0], &args.start[1]),
                (&args.end[0], &args.end[1]),
                points(&args.waypoints)?,
                &through,
            )?;
            let rules = board.routing_rules(&data.nets).await?;
            let class = rules.of(&pair.p);
            let width = match args.width_mm {
                Some(w) => nm_arg("width_mm", w)?,
                None => class.diff_pair_width,
            };
            let gap = match args.gap_mm {
                Some(g) => nm_arg("gap_mm", g)?,
                None => class.diff_pair_gap,
            };
            let layer = args.layer.clone().unwrap_or_else(|| "F.Cu".into());
            if !data.copper_layers.contains(&layer) {
                return Err(bad_arg(format!("{layer} is not a copper layer of this board")));
            }
            let mut paths = Vec::new();
            for (k, section) in sections.iter().enumerate() {
                let path = if through.is_empty() {
                    diff_pairs::pair_paths(&diff_pairs::PairRoute {
                        p_start: section.p.0.at,
                        n_start: section.n.0.at,
                        p_end: section.p.1.at,
                        n_end: section.n.1.at,
                        waypoints: section.waypoints.clone(),
                        width,
                        gap,
                        slant: false,
                    })
                } else {
                    diff_pairs::section_paths(&data, &rules, section, width, gap, &layer)
                }
                .map_err(|e| {
                    if through.is_empty() {
                        return e;
                    }
                    bad_arg(format!(
                        "section {} ({}.{} and {}.{} to {}.{} and {}.{}): {}",
                        k + 1,
                        section.p.0.reference,
                        section.p.0.number,
                        section.n.0.reference,
                        section.n.0.number,
                        section.p.1.reference,
                        section.p.1.number,
                        section.n.1.reference,
                        section.n.1.number,
                        e.message
                    ))
                })?;
                paths.push(path);
            }
            let request = |path: &[kicad_domain::Point], (s, e): &(diff_pairs::PadRef, diff_pairs::PadRef)| {
                let last = path.len() - 1;
                let pad = |p: &diff_pairs::PadRef| RouteEnd::Pad {
                    reference: p.reference.clone(),
                    number: p.number.clone(),
                };
                RouteRequest {
                    net: Some(s.net.clone()),
                    points: path
                        .iter()
                        .enumerate()
                        .map(|(i, p)| RoutePoint {
                            at: match i {
                                0 => pad(s),
                                i if i == last => pad(e),
                                _ => RouteEnd::At(*p),
                            },
                            layer: Some(layer.clone()),
                            plane: None,
                        })
                        .collect(),
                    layer: Some(layer.clone()),
                    width: Some(width),
                    locked: args.locked,
                    ..Default::default()
                }
            };
            let routes_of = |paths: &[diff_pairs::PairPaths]| {
                let requests: Vec<RouteRequest> = sections
                    .iter()
                    .zip(paths)
                    .flat_map(|(s, (p, n))| [request(p, &s.p), request(n, &s.n)])
                    .collect();
                routing::plan_routes(&data, &rules, &requests)
            };
            let (mut plan, mut summaries) = routes_of(&paths)?;
            let (mut lp, mut ln) = diff_pairs::whole_length_mm(&sections, &paths);
            // Through series parts the whole path is what must match, so it is done here.
            let mut matched = None;
            if !through.is_empty() && (lp - ln).abs() > max_skew {
                let extra = (lp - ln).abs();
                let pitch = (3.0 * width.0 as f64).max(300_000.0);
                let ways = diff_pairs::lengthened(&paths, lp < ln, extra * 1e6, 1e6, pitch);
                if let Some((way, (p, r))) = ways.into_iter().find_map(|w| routes_of(&w).ok().map(|r| (w, r))) {
                    matched = Some(serde_json::json!({
                        "side": if lp < ln { "P" } else { "N" },
                        "added_mm": (extra * 1000.0).round() / 1000.0,
                        "mismatch_before_mm": ((lp - ln) * 1000.0).round() / 1000.0,
                    }));
                    (plan, summaries) = (p, r);
                    (lp, ln) = diff_pairs::whole_length_mm(&sections, &way);
                    paths = way;
                }
            }
            let within = (lp - ln).abs() <= max_skew;
            if !through.is_empty() && !within {
                plan.warnings.push(format!(
                    "the two sides differ by {:.3} mm over the whole path, more than {max_skew:.3} mm, and no straight run has room \
                     for a meander that makes it up; change the waypoints or the parts' places",
                    (lp - ln).abs()
                ));
            }
            if gap < class.clearance {
                plan.warnings.push(format!(
                    "the gap {:.3} mm is below the class clearance {:.3} mm",
                    gap.to_mm(),
                    class.clearance.to_mm()
                ));
            }
            let extras = serde_json::json!({
                "pair": pair,
                "width_mm": width.to_mm(), "gap_mm": gap.to_mm(), "layer": layer,
                "p_length_mm": (lp * 1000.0).round() / 1000.0,
                "n_length_mm": (ln * 1000.0).round() / 1000.0,
                "mismatch_mm": ((lp - ln) * 1000.0).round() / 1000.0,
                "max_skew_mm": max_skew,
                "within_max_skew": within,
                "matched": matched,
                "sections": sections.iter().zip(&paths).map(|(s, (p, n))| serde_json::json!({
                    "p_net": s.p.0.net,
                    "n_net": s.n.0.net,
                    "p_length_mm": (diff_pairs::path_mm(p) * 1000.0).round() / 1000.0,
                    "n_length_mm": (diff_pairs::path_mm(n) * 1000.0).round() / 1000.0,
                })).collect::<Vec<_>>(),
                "routes": summaries,
            });
            Ok::<_, ToolError>((plan, fingerprint(&data), extras))
        }
        .await;
        match result {
            Ok((plan, fp, extras)) => self.store_edit_plan_extras(&cid, &board, plan, fp, Some(extras)).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_length_match_plan",
        description = "Plan a meander (trombone) that lengthens a track: for a pair, on the shorter side until both are \nequally long; for one net, up to target_length_mm. The meander replaces the shorter net's longest straight run \nthat has room, its bumps on the side away from the partner, no taller than max_amplitude_mm (default 1.0), \npitch_mm apart, at the track's own width and layer; checked for clearance against other nets as pcb_route_plan \ndoes, the other side tried when one has no room. The plan gives the length before and after. Needs a live KiCad 11 \nsession. Apply with pcb_apply_plan (DRC before and after). Lower-level tool: for most boards set the need once with pcb_intent_plan, which uses this."
    )]
    pub async fn pcb_length_match_plan(&self, Parameters(args): Parameters<PcbLengthMatchArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            use kicad_domain::board_edit::BoardOp;
            use kicad_domain::diff_pairs;
            use kicad_domain::routing::{RouteEnd, RoutePoint, RouteRequest};
            refuse_unless_live(&board)?;
            let (data, _) = read_for_routing(&board).await?;
            let stackup = board.stackup().await?;
            let via_mm = stackup.thickness_mm();
            let net_length = |net: &str| {
                data.tracks
                    .iter()
                    .filter(|t| t.net == net)
                    .map(|t| ((t.end.x.0 - t.start.x.0) as f64).hypot((t.end.y.0 - t.start.y.0) as f64))
                    .sum::<f64>()
                    / 1e6
                    + data.vias.iter().filter(|v| v.net == net).count() as f64 * via_mm
            };
            // Which net to lengthen, by how much, and its partner (whose side the bumps avoid).
            let (net, extra_mm, partner, label) = match (&args.pair, &args.net, args.target_length_mm) {
                (Some(name), None, None) => {
                    let pair = diff_pairs::pair_named(&data.nets, name)
                        .ok_or_else(|| bad_arg(format!("no pair '{name}' (pcb_diff_pairs lists them)")))?;
                    let (lp, ln) = (net_length(&pair.p), net_length(&pair.n));
                    if lp == 0.0 || ln == 0.0 {
                        return Err(bad_arg(format!("{} is not routed on both sides", pair.name)));
                    }
                    let (short, long) = if lp < ln { (&pair.p, &pair.n) } else { (&pair.n, &pair.p) };
                    ((*short).clone(), (lp - ln).abs(), Some((*long).clone()), pair.name.clone())
                }
                (None, Some(net), Some(target)) => {
                    if !data.nets.contains(net) {
                        return Err(bad_arg(format!("the board has no net '{net}'")));
                    }
                    let now = net_length(net);
                    (net.clone(), target - now, None, net.clone())
                }
                _ => return Err(bad_arg("give pair, or net with target_length_mm")),
            };
            if extra_mm < 0.005 {
                return Err(bad_arg(format!(
                    "{label} needs no meander: the lengths already match (or the net is longer than the target)"
                )));
            }
            let rules = board.routing_rules(&data.nets).await?;
            let class = rules.of(&net);
            let max_amp = args.max_amplitude_mm.unwrap_or(1.0);
            if !(0.1..=10.0).contains(&max_amp) {
                return Err(bad_arg("max_amplitude_mm is 0.1 to 10"));
            }
            // Straight runs of the net, longest first.
            let mut runs: Vec<&kicad_domain::board::BoardTrack> = data.tracks.iter().filter(|t| t.net == net).collect();
            runs.sort_by(|a, b| {
                let l = |t: &kicad_domain::board::BoardTrack| ((t.end.x.0 - t.start.x.0) as f64).hypot((t.end.y.0 - t.start.y.0) as f64);
                l(b).total_cmp(&l(a))
            });
            let mut tried = Vec::new();
            for t in runs.iter().take(6) {
                let pitch = match args.pitch_mm {
                    Some(p) => p * 1e6,
                    None => (3.0 * t.width.0 as f64).max(300_000.0),
                };
                // The partner's side of this run, so the bumps go the other way.
                let toward_partner = partner.as_ref().and_then(|pn| {
                    let mid = kicad_domain::Point::new(
                        kicad_domain::Nm((t.start.x.0 + t.end.x.0) / 2),
                        kicad_domain::Nm((t.start.y.0 + t.end.y.0) / 2),
                    );
                    data.tracks
                        .iter()
                        .filter(|o| &o.net == pn && o.layer == t.layer)
                        .map(|o| o.start)
                        .min_by_key(|q| ((q.x.0 - mid.x.0) as f64).hypot((q.y.0 - mid.y.0) as f64) as i64)
                        .map(|q| {
                            let (ux, uy) = ((t.end.x.0 - t.start.x.0) as f64, (t.end.y.0 - t.start.y.0) as f64);
                            let (qx, qy) = ((q.x.0 - t.start.x.0) as f64, (q.y.0 - t.start.y.0) as f64);
                            // Left of travel with y down is (uy, -ux): positive dot means left.
                            if uy * qx - ux * qy > 0.0 { 1.0 } else { -1.0 }
                        })
                });
                let sides: Vec<f64> = match toward_partner {
                    Some(s) => vec![-s],
                    None => vec![1.0, -1.0],
                };
                for side in sides {
                    let Some((pts, amplitude)) = diff_pairs::meander(
                        t.start,
                        t.end,
                        extra_mm * 1e6,
                        max_amp * 1e6,
                        pitch,
                        1_000_000.0,
                        side,
                    ) else {
                        tried.push(format!("the {:.1} mm run on {} is too short", ((t.end.x.0 - t.start.x.0) as f64).hypot((t.end.y.0 - t.start.y.0) as f64) / 1e6, t.layer));
                        break;
                    };
                    let request = RouteRequest {
                        net: Some(net.clone()),
                        points: pts
                            .iter()
                            .map(|p| RoutePoint {
                                at: RouteEnd::At(*p),
                                layer: Some(t.layer.clone()),
                                plane: None,
                            })
                            .collect(),
                        layer: Some(t.layer.clone()),
                        width: Some(t.width),
                        locked: t.locked,
                        ..Default::default()
                    };
                    match routing::plan_routes(&data, &rules, &[request]) {
                        Ok((mut plan, _)) => {
                            plan.operations.insert(
                                0,
                                BoardOp::RemoveTrack {
                                    id: t.id.clone(),
                                    net: net.clone(),
                                    layer: t.layer.clone(),
                                    start: t.start,
                                    end: t.end,
                                },
                            );
                            let before = net_length(&net);
                            let extras = serde_json::json!({
                                "net": net, "partner": partner, "layer": t.layer,
                                "length_before_mm": (before * 1000.0).round() / 1000.0,
                                "length_after_mm": ((before + extra_mm) * 1000.0).round() / 1000.0,
                                "added_mm": (extra_mm * 1000.0).round() / 1000.0,
                                "bumps": (pts.len() - 2) / 4,
                                "amplitude_mm": (amplitude / 1e3).round() / 1e3,
                                "pitch_mm": (pitch / 1e3).round() / 1e3,
                                "replaces_track": t.id,
                                "class_clearance_mm": class.clearance.to_mm(),
                            });
                            return Ok::<_, ToolError>((plan, fingerprint(&data), extras));
                        }
                        Err(e) => tried.push(format!("on {} to the {}: {}", t.layer, if side > 0.0 { "left" } else { "right" }, e.message)),
                    }
                }
            }
            Err(bad_arg(format!(
                "no straight run of {net} has room for {extra_mm:.3} mm of meander ({}); raise max_amplitude_mm or make room",
                tried.join("; ")
            )))
        }
        .await;
        match result {
            Ok((plan, fp, extras)) => self.store_edit_plan_extras(&cid, &board, plan, fp, Some(extras)).await,
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "pcb_autoroute_plan",
        description = "Plan routing the board with Freerouting, the optional external autorouter \\n(only when configured: install.ps1 -WithFreerouting, or --freerouting <path>; the server never downloads it).\\nThe live board is exported as Specctra DSN (its net classes and rules go with it), routed in a separate \\nheadless process with a pass and time limit (default 20 passes, 120 s; no network calls), and the session \\nis summarized: per net the segments, vias, length, layers, and narrowest track, Freerouting's own unrouted \\nand violation counts, and the unlocked tracks and vias the import will replace (locked ones are kept). \\nA wire the router draws narrower than the board's minimum track width is widened to it (the plan says how many), \\nand vias that join fewer than two layers are removed after the import. Nothing changes. Apply with pcb_apply_plan: KiCad imports the session, and the board is read back and \\nchecked with DRC before and after; no footprint may move. \\nnets routes only those nets and exclude_nets leaves some alone (their tracks stay); keep_existing (default true) keeps every track and via already drawn and routes what is left, false rips up the unlocked ones of the nets it routes first (locked tracks always stay); net classes (pcb_rules_plan) give nets their widths; at the time limit the router stops and the plan holds what it had routed (partial: true, with unrouted_connections); apply it and run again for the rest. \\narea reroutes one rectangle for the last open connections: only what is inside it changes, and the plan is refused unless fewer connections stay open. \\nThis is the tool for complex routing: multi-pad nets and anything that must find a way around parts. session_status says whether Freerouting is configured."
    )]
    pub async fn pcb_autoroute_plan(
        &self,
        Parameters(args): Parameters<PcbAutorouteArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let passes = args.passes.unwrap_or(20);
        if args.background {
            let session = args.session_id.clone();
            return self
                .start_job("pcb_autoroute_plan", &session, true, move |server, job| {
                    job.progress("exporting the board for the router", Some(0.0));
                    let progress_job = job.clone();
                    let on_line: kicad_cli_runner::LineHandler = Arc::new(move |line: &str| {
                        if let Some((text, fraction)) = super::jobs::router_progress(line, passes) {
                            progress_job.progress(text, fraction);
                        }
                    });
                    let control = job.control(Some(on_line));
                    Box::pin(async move { server.autoroute_core(args, Some(control)).await })
                })
                .await;
        }
        // In the foreground: the client's cancel ends the router, and progress goes to a client
        // that gave a progress token. The work runs in its own task so a cancel still ends the
        // router's processes even when the request itself is dropped.
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let ct = context.ct.clone();
        let watcher = tokio::spawn(async move {
            ct.cancelled().await;
            let _ = cancel_tx.send(true);
        });
        let on_line: Option<kicad_cli_runner::LineHandler> = context.meta.get_progress_token().map(|token| {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, f64)>();
            let peer = context.peer.clone();
            tokio::spawn(async move {
                let mut last = 0.0f64;
                while let Some((text, fraction)) = rx.recv().await {
                    last = last.max(fraction * 100.0);
                    let note = rmcp::model::ProgressNotificationParam::new(token.clone(), last)
                        .with_total(100.0)
                        .with_message(text);
                    let _ = peer.notify_progress(note).await;
                }
            });
            let f: kicad_cli_runner::LineHandler = Arc::new(move |line: &str| {
                if let Some((text, fraction)) = super::jobs::router_progress(line, passes) {
                    let _ = tx.send((text, fraction.unwrap_or(0.0)));
                }
            });
            f
        });
        let control = kicad_cli_runner::RunControl {
            cancel: cancel_rx,
            on_line,
        };
        let server = self.clone();
        let result = tokio::spawn(async move { server.autoroute_core(args, Some(control)).await }).await;
        watcher.abort();
        match result {
            Ok(r) => r,
            Err(e) => envelope::error(
                &envelope::correlation_id(),
                &ToolError::new(
                    ErrorCode::KicadError,
                    format!("the autoroute stopped unexpectedly: {e}"),
                ),
            ),
        }
    }

    /// The autoroute itself (Phase 19.8): plans a route of the board with Freerouting, which the
    /// control can cancel and whose log lines it receives.
    pub(crate) async fn autoroute_core(
        &self,
        mut args: PcbAutorouteArgs,
        control: Option<kicad_cli_runner::RunControl>,
    ) -> CallToolResult {
        let mut intent_info: Option<serde_json::Value> = None;
        let mut class_layers: Vec<(String, Vec<String>)> = Vec::new();
        let cancelled = control.as_ref().map(|c| c.cancel.clone());
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            refuse_unless_live(&board)?;
            let router = self.state.options.freerouting.clone().ok_or_else(|| {
                ToolError::new(
                    ErrorCode::FeatureUnavailable,
                    "no autorouter is configured: run the installer with -WithFreerouting (it sets one up), \
                     or start the server with --freerouting <path>; route with pcb_route_plan meanwhile",
                )
            })?;
            let passes = args.passes.unwrap_or(20);
            let limit = args.time_limit_s.unwrap_or(120);
            if !(1..=200).contains(&passes) || !(10..=900).contains(&limit) {
                return Err(bad_arg("passes is 1 to 200 and time_limit_s 10 to 900"));
            }
            if args.area.is_some() && args.keep_existing == Some(false) {
                return Err(bad_arg(
                    "area takes out only what is inside it and keeps the rest; leave keep_existing out",
                ));
            }
            let area = match &args.area {
                Some(r) => Some(
                    Rect::from_points([point_arg(r.min.x_mm, r.min.y_mm)?, point_arg(r.max.x_mm, r.max.y_mm)?])
                        .expect("two corners"),
                ),
                None => None,
            };
            let data = board.read().await?;
            if args.by_intent {
                let (info, layers) = self.intent_route_scope(&board, &data, &mut args).await?;
                intent_info = Some(info);
                class_layers = layers;
            }
            let rules = board.routing_rules(&data.nets).await?;
            let dir = self.scratch_dir(board.id(), "autoroute", &cid)?;
            let (dsn, ses) = (dir.join("board.dsn"), dir.join("board.ses"));
            // From a snapshot of the live board: KiCad's own DSN export job reads the board file on
            // disk, so unsaved changes (a placement) would be routed as they were, and the session's
            // placement would move every part back on import (the Phase 12.7 probe).
            let snapshot = dir.join("snapshot");
            std::fs::create_dir_all(&snapshot).map_err(|e| {
                ToolError::new(
                    ErrorCode::KicadError,
                    format!("cannot create {}: {e}", snapshot.display()),
                )
            })?;
            let copy = board.save_copy(&snapshot).await?;
            let cli = board.render_cli().or(board.cli()).cloned().ok_or_else(|| {
                ToolError::new(
                    ErrorCode::FeatureUnavailable,
                    "no kicad-cli that can export Specctra DSN (KiCad 11)",
                )
            })?;
            kicad_cli_runner::pcb::export_specctra(&cli, &copy, &dsn, Duration::from_secs(120))
                .await
                .map_err(|e| {
                    ToolError::new(
                        ErrorCode::KicadError,
                        format!("cannot export the board for the router: {e}"),
                    )
                })?;
            let min_width = mm(rules.min_track_width.0);
            // Which nets the router is asked for, and what it may rip up.
            let mut dsn_text = std::fs::read_to_string(&dsn)
                .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot read the exported board: {e}")))?;
            for n in args.nets.iter().chain(&args.exclude_nets) {
                if !data.nets.contains(n) {
                    return Err(bad_arg(format!("net '{n}' is not on the board (use pcb_list_nets)")));
                }
            }
            let in_dsn = kicad_sexpr::dsn::network_nets(&dsn_text);
            let in_area = area.map(|a| kicad_domain::area_route::nets_in(&data, a));
            let routed: Vec<String> = in_dsn
                .iter()
                .filter(|n| (args.nets.is_empty() || args.nets.contains(n)) && !args.exclude_nets.contains(n))
                .filter(|n| in_area.as_ref().is_none_or(|a| a.contains(n)))
                .cloned()
                .collect();
            if routed.is_empty() {
                return Err(bad_arg(
                    "no net is left to route (a net with one pad has nothing to connect; check nets and exclude_nets)",
                ));
            }
            let left_alone: Vec<String> = in_dsn.iter().filter(|n| !routed.contains(n)).cloned().collect();
            dsn_text = kicad_sexpr::dsn::without_pins_of(&dsn_text, &left_alone).0;
            for (class, layers) in &class_layers {
                dsn_text = kicad_sexpr::dsn::with_class_layers(&dsn_text, class, layers).0;
            }
            let keep_existing = args.keep_existing.unwrap_or(true);
            let mut fills = Vec::new();
            let open_before = match area {
                Some(_) => {
                    fills = board.zone_fills().await?;
                    let open = open_connections(&data, &fills, &routed);
                    if open.is_empty() {
                        return Err(bad_arg(
                            "every net in the area is connected already, so there is nothing to improve there",
                        ));
                    }
                    open.len()
                }
                None => 0,
            };
            // An area is tried with its tracks kept first: often the open connections fit beside them.
            // Only when some stay open are its unlocked tracks taken out and drawn again.
            let base_dsn = dsn_text;
            let mut best: Option<Routed> = None;
            let mut fewest_left = usize::MAX;
            let attempts: &[bool] = if area.is_some() { &[false, true] } else { &[!keep_existing] };
            for &rip_up in attempts {
            let mut dsn_text = base_dsn.clone();
            let mut ripped = (0usize, 0usize);
            if rip_up {
                let per_nm = kicad_sexpr::dsn::units_per_mm(&dsn_text) / 1e6;
                let locked = |item: &kicad_sexpr::dsn::WiringItem| locked_in_dsn(item, &data, per_nm);
                // The export rounds, so a point on the edge still counts.
                let inside = |(x, y): (f64, f64)| {
                    let p = Point::new(
                        kicad_domain::Nm((x / per_nm).round() as i64),
                        kicad_domain::Nm((-y / per_nm).round() as i64),
                    );
                    area.is_none_or(|a| a.inflate(kicad_domain::Nm(SAME_IN_DSN_NM as i64)).contains(p))
                };
                let keep = |item: &kicad_sexpr::dsn::WiringItem| {
                    !routed.contains(&item.net) || !item.points.iter().all(|p| inside(*p)) || locked(item)
                };
                for item in kicad_sexpr::dsn::wiring_items(&dsn_text) {
                    if !keep(&item) {
                        if item.is_via {
                            ripped.1 += 1;
                        } else {
                            ripped.0 += 1;
                        }
                    }
                }
                dsn_text = kicad_sexpr::dsn::without_wiring(&dsn_text, keep).0;
            }
            if let Some(a) = area {
                let unit = kicad_sexpr::dsn::units_per_mm(&dsn_text);
                let box_in_dsn = (
                    a.min.x.to_mm() * unit,
                    -a.max.y.to_mm() * unit,
                    a.max.x.to_mm() * unit,
                    -a.min.y.to_mm() * unit,
                );
                dsn_text = kicad_sexpr::dsn::with_only_area(&dsn_text, box_in_dsn)
                    .ok_or_else(|| bad_arg("the area is not on the board (x and y in mm, as pcb_list_footprints gives them)"))?;
            }
            std::fs::write(&dsn, &dsn_text)
                .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot write {}: {e}", dsn.display())))?;
            let run = router
                .route_with(
                    &dsn,
                    &ses,
                    passes,
                    Duration::from_secs(limit),
                    args.optimize.unwrap_or(false),
                    control.clone(),
                )
                .await
                .map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?;
            if cancelled.as_ref().is_some_and(|c| *c.borrow()) {
                return Err(ToolError::new(
                    ErrorCode::KicadError,
                    "the routing was cancelled; nothing was planned and the board is as it was",
                ));
            }
            let read_ses = || {
                std::fs::read_to_string(&ses)
                    .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot read the session: {e}")))
            };
            let read_err = |e: kicad_sexpr::ses::SesError| {
                ToolError::new(ErrorCode::KicadError, format!("cannot read the session: {e}"))
            };
            // The safety net: a wire the router still drew narrower is widened, and DRC after the
            // import checks the clearance of the wider track.
            let (widened_text, widened) = kicad_sexpr::ses::widen_wires(&read_ses()?, min_width).map_err(read_err)?;
            if widened > 0 {
                std::fs::write(&ses, &widened_text).map_err(|e| {
                    ToolError::new(ErrorCode::KicadError, format!("cannot write {}: {e}", ses.display()))
                })?;
            }
            let summary = kicad_sexpr::ses::summarize(&widened_text).map_err(read_err)?;
            // In an area, only what is new in the session is used, as a change of the area.
            let area_edit = match area {
                Some(a) => {
                    let (tracks, vias) = session_copper(&rules, &widened_text)?;
                    let taken_out: &[String] = if rip_up { &routed } else { &[] };
                    let (edit, change) = kicad_domain::area_route::plan(&data, a, taken_out, &tracks, &vias)?;
                    let left = open_connections(&edit.expected, &fills, &routed);
                    fewest_left = fewest_left.min(left.len());
                    let to_beat = best.as_ref().map_or(open_before, |b| b.left.len());
                    if left.len() >= to_beat {
                        continue;
                    }
                    Some(AreaEdit { area: a, edit, change, open_before })
                }
                None => None,
            };
            // What the session does to the tracks and vias that are there.
            let changes = match &area_edit {
                Some(e) => SessionChanges {
                    tracks_identical: data.tracks.iter().filter(|t| !t.locked).count() - e.change.tracks_removed,
                    tracks_replaced: e.change.tracks_removed,
                    vias_replaced: e.change.vias_removed,
                },
                None => session_changes(&data, &widened_text)?,
            };
            // What is still to connect, when something is.
            let left = if let Some(e) = &area_edit {
                open_connections(&e.edit.expected, &fills, &routed)
            } else if run.stopped_by_limit || run.unrouted.unwrap_or(0) > 0 {
                let fills = board.zone_fills().await?;
                unrouted_after(&data, &fills, &rules, &widened_text, &routed)?
            } else {
                Vec::new()
            };
            let done = left.is_empty();
            best = Some(Routed { run, summary, widened, ripped, changes, left, area_edit });
            if done {
                break;
            }
            }
            let best = best.ok_or_else(|| {
                ToolError::new(
                    ErrorCode::KicadError,
                    format!(
                        "rerouting the area leaves {fewest_left} connection(s) open and there are {open_before} now, so nothing is planned; \
                         try a larger area (it needs room around the blocked pads), more passes, or a move of a part (pcb_move_plan)"
                    ),
                )
            })?;
            Ok::<_, ToolError>((data, dir, ses, min_width, (routed, left_alone, keep_existing), best))
        }
        .await;
        let (data, dir, ses, min_width, (routed_nets, left_alone, keep_existing), routed) = match result {
            Ok(r) => r,
            Err(e) => return envelope::error(&cid, &e),
        };
        let Routed {
            run,
            summary,
            widened,
            ripped,
            changes,
            left,
            area_edit,
        } = routed;
        let mut warnings = Vec::new();
        if run.stopped_by_limit {
            warnings.push(format!(
                "partial: the time limit stopped the router after {:.0} s and the plan holds what it had routed by then; \
                 apply it and run again to route the rest (keep_existing keeps these tracks), or give a longer time_limit_s",
                run.seconds
            ));
        }
        if area_edit.is_some() && !left.is_empty() {
            warnings.push(format!(
                "{} connection(s) of the nets in the area stay open (unrouted_connections); some may lie outside it",
                left.len()
            ));
        } else if run.unrouted.unwrap_or(0) > 0 {
            warnings.push(format!(
                "Freerouting left {} connection(s) unrouted; more passes, a larger board, or a better placement may help",
                run.unrouted.unwrap_or(0)
            ));
        }
        // In an area the router also counts the fixed tracks it was kept away from.
        if area_edit.is_none() && run.violations.unwrap_or(0) > 0 {
            warnings.push(format!(
                "Freerouting reports {} violation(s)",
                run.violations.unwrap_or(0)
            ));
        }
        if widened > 0 {
            warnings.push(format!(
                "{widened} wire(s) came back narrower than the board minimum of {min_width:.2} mm and were widened to it; \
                 DRC after applying checks their clearance"
            ));
        }
        let (replaced_tracks, replaced_vias) = (changes.tracks_replaced, changes.vias_replaced);
        if area_edit.is_some() {
            warnings.push(format!(
                "{replaced_tracks} unlocked track(s) and {replaced_vias} via(s) in the area are replaced; nothing outside it changes"
            ));
        } else if replaced_tracks + replaced_vias > 0 {
            warnings.push(format!(
                "the import replaces {replaced_tracks} unlocked track(s) and {replaced_vias} via(s) with the router's; \
                 lock the ones to keep in KiCad (pcb_track_edit_plan lock), or name only the nets to route (nets)"
            ));
        }
        if !left_alone.is_empty() {
            warnings.push(format!(
                "{} net(s) are left alone: their tracks stay and their pads are obstacles",
                left_alone.len()
            ));
        }
        let plan_id = self.next_pcb_plan_id();
        let body = serde_json::json!({
            "plan_id": plan_id,
            "kind": "autoroute",
            "can_apply": true,
            "partial": run.stopped_by_limit,
            "unrouted_connections": {
                "count": left.len(),
                "list": left.iter().take(MAX_UNROUTED_LISTED).collect::<Vec<_>>(),
                "note": "worked out from the session and the pours as they are filled now; pcb_run_drc after applying gives KiCad's own list",
            },
            "router": run,
            "session": summary,
            "minimum_width": { "mm": min_width, "wires_widened": widened },
            "by_intent": intent_info,
            "area": area_edit.as_ref().map(|AreaEdit { area: a, change, open_before, .. }| serde_json::json!({
                "min": { "x_mm": a.min.x.to_mm(), "y_mm": a.min.y.to_mm() },
                "max": { "x_mm": a.max.x.to_mm(), "y_mm": a.max.y.to_mm() },
                "change": change,
                "open_connections": { "before": open_before, "after": left.len() },
            })),
            "routes": {
                "nets": routed_nets,
                "left_alone": left_alone,
                "keep_existing": keep_existing,
                "ripped_up": { "tracks": ripped.0, "vias": ripped.1 },
            },
            "replaces": {
                "tracks": replaced_tracks, "vias": replaced_vias,
                "unlocked_tracks_identical": changes.tracks_identical,
                "locked_tracks_kept": data.tracks.iter().filter(|t| t.locked).count(),
            },
            "checkpoint": if replaced_tracks + replaced_vias > 0 {
                Some("the import replaces tracks: apply with checkpoint: \"before the autoroute\" (or call checkpoint_create) to be able to take it back")
            } else { None },
            "warnings": warnings,
            "note": "Nothing has changed. Apply with pcb_apply_plan after the user confirms, then pcb_save.",
        });
        self.state.pending_updates.lock().await.insert(
            plan_id,
            PendingUpdate {
                session_id: board.id().to_owned(),
                fingerprint: fingerprint(&data),
                applied_with: None,
                work: PendingWork::Autoroute(PendingSession {
                    ses,
                    dir,
                    nets: summary
                        .nets
                        .iter()
                        .filter(|n| n.segments > 0)
                        .map(|n| n.net.clone())
                        .collect(),
                    area: area_edit.map(|e| (e.area, Box::new(e.edit))),
                }),
            },
        );
        envelope::ok(&cid, body, board_provenance(&board), warnings)
    }

    #[tool(
        name = "pcb_apply_plan",
        description = "Apply a board plan (pcb_update_from_schematic_plan, pcb_outline_plan, pcb_move_plan, pcb_place_plan, \\npcb_footprint_attrs_plan, pcb_route_plan, pcb_zone_plan, pcb_zone_edit_plan, \\npcb_track_edit_plan, pcb_autoroute_plan) \\nafter the user has reviewed it (confirm: true). Refused if the board changed since planning. An update runs \\nthe netlist import, then checks that every footprint of the schematic is there and every pad is on the net \\nthe netlist gives it; an outline, a move, a placement, a route, or a pour is one change (one undo step in the editor) and is read back: \\nthe outline, every footprint's place, turn, side, and lock, every pad's place and net, and DRC before and after (not for a move): \\nthe zones are refilled first, the counts by type are given before and after, and only the violations that are new are listed. A change that fails \\nthese checks is rolled back and the board read again to confirm it is as it was, unless \\nkeep_if_unverified is true. A headless board is not saved (use pcb_save); in the editor the change appears live and can be \\nundone there. Repeating the same idempotency_key returns the earlier result. save: true also saves a verified change (pours filled first), check: true returns the DRC violations that are new, for a move or an update too: use both in place of pcb_save and pcb_run_drc after each change. With checkpoint: a label, the project is kept first (checkpoint_create), so a change that deletes can be taken back."
    )]
    pub async fn pcb_apply_plan(&self, Parameters(args): Parameters<PcbApplyArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        if !args.confirm {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::InvalidArgument,
                    "confirm must be true; show the plan to the user first",
                ),
            );
        }
        if !(8..=128).contains(&args.idempotency_key.len()) {
            return envelope::error(
                &cid,
                &ToolError::new(ErrorCode::InvalidArgument, "idempotency_key must be 8-128 characters"),
            );
        }
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let (plan_id, key) = (args.plan_id.clone(), args.idempotency_key.clone());
        let then = Then {
            save: args.save,
            check: args.check,
        };
        let target = Target::Board(board.clone());
        self.apply_then(
            &cid,
            &target,
            &plan_id,
            &key,
            then,
            self.apply_with_checkpoint(&cid, &board, args),
        )
        .await
    }

    async fn apply_with_checkpoint(&self, cid: &str, board: &Arc<BoardSession>, args: PcbApplyArgs) -> CallToolResult {
        // A repair plan (Phase 22.4): its steps are planned and applied in turn.
        if args.plan_id.starts_with("repairplan-") {
            return self
                .apply_repair(
                    &args.session_id,
                    &args.plan_id,
                    &args.idempotency_key,
                    args.checkpoint.clone(),
                    args.keep_if_unverified,
                )
                .await;
        }
        let Some(label) = args.checkpoint.clone() else {
            return self.apply_plan_core(args).await;
        };
        // The way back is made first.
        let checkpoint = match self.checkpoint_before_apply(board, &label).await {
            Ok(c) => c,
            Err(e) => return envelope::error(cid, &e),
        };
        let mut result = self.apply_plan_core(args).await;
        if let Some(serde_json::Value::Object(top)) = result.structured_content.as_mut() {
            if let Some(serde_json::Value::Object(body)) = top.get_mut("result") {
                body.insert("checkpoint".into(), checkpoint);
            }
            let value = serde_json::Value::Object(top.clone());
            result.content = vec![rmcp::model::ContentBlock::text(value.to_string())];
        }
        result
    }

    pub(super) async fn apply_plan_core(&self, args: PcbApplyArgs) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        if !args.confirm {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::InvalidArgument,
                    "confirm must be true; show the plan to the user first",
                ),
            );
        }
        if !(8..=128).contains(&args.idempotency_key.len()) {
            return envelope::error(
                &cid,
                &ToolError::new(ErrorCode::InvalidArgument, "idempotency_key must be 8-128 characters"),
            );
        }
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let (fp, work) = {
            let mut pending = self.state.pending_updates.lock().await;
            let Some(plan) = pending.get_mut(&args.plan_id) else {
                return envelope::error(
                    &cid,
                    &ToolError::new(
                        ErrorCode::StalePlan,
                        format!("no plan '{}'; make a new plan", args.plan_id),
                    ),
                );
            };
            if plan.session_id != board.id() {
                return envelope::error(
                    &cid,
                    &ToolError::new(
                        ErrorCode::InvalidArgument,
                        format!("{} belongs to another session", args.plan_id),
                    ),
                );
            }
            if let Some(key) = &plan.applied_with {
                return envelope::error(
                    &cid,
                    &ToolError::new(
                        ErrorCode::StalePlan,
                        format!("{} was already applied (key {key}); make a new plan", args.plan_id),
                    ),
                );
            }
            if let PendingWork::Rules(rules_plan) = &plan.work {
                let (fp, rules_plan) = (plan.fingerprint.clone(), rules_plan.clone());
                drop(pending);
                return self.apply_rules_plan(&cid, &board, &args, &fp, &rules_plan, None).await;
            }
            if let PendingWork::Intent(p) = &plan.work {
                let (fp, rules_plan, file, path) = (
                    plan.fingerprint.clone(),
                    p.rules.clone(),
                    p.file.clone(),
                    p.path.clone(),
                );
                drop(pending);
                return self
                    .apply_rules_plan(&cid, &board, &args, &fp, &rules_plan, Some((&path, &file)))
                    .await;
            }
            if let PendingWork::Stackup(target) = &plan.work {
                let (fp, target) = (plan.fingerprint.clone(), target.clone());
                drop(pending);
                return self.apply_stackup_plan(&cid, &board, &args, &fp, &target).await;
            }
            let work = match &plan.work {
                PendingWork::Rules(_) | PendingWork::Stackup(_) | PendingWork::Intent(_) => {
                    unreachable!("handled above")
                }
                PendingWork::Update {
                    netlist,
                    schematic,
                    swap,
                } => Err((netlist.clone(), schematic.clone(), *swap)),
                PendingWork::Edit(edit) => Ok(Ok(edit.clone())),
                PendingWork::Autoroute(s) => Ok(Err(s.clone())),
            };
            (plan.fingerprint.clone(), work)
        };
        let (netlist, schematic, swap) = match work {
            Ok(Ok(edit)) => return self.apply_board_edit(&cid, &board, &args, &fp, &edit).await,
            Ok(Err(session)) => return self.apply_autoroute(&cid, &board, &args, &fp, session).await,
            Err(update) => update,
        };
        let result = async {
            let before = board.read().await?;
            if fingerprint(&before) != fp {
                return Err(ToolError::new(
                    ErrorCode::StalePlan,
                    "the board changed since the plan was made; make a new plan",
                ));
            }
            let snapshot = board.snapshot().await?;
            let report = board.import_netlist(&netlist, false).await?;
            let after = board.read().await?;
            // The netlist the import used, to check the board against.
            let text = std::fs::read_to_string(&netlist)
                .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot read the netlist: {e}")))?;
            let expected = kicad_cli_runner::netlist::Netlist::parse(&text)
                .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot read the netlist: {e}")))?;
            // The flags may only become what the schematic itself says, read from its files and not
            // from the netlist: a part wrongly left off the assembly shows no other sign.
            let design = kicad_sexpr::hierarchy::load(&schematic)
                .ok()
                .map(|s| s.project_design());
            // KiCad's import marks every placed footprint that is not the schematic's as do not
            // populate when it is not told to replace it (seen live: 84 parts). That is taken back.
            let marked = marked_dnp_by_import(&before, &after, &expected, design.as_ref());
            let mut after = after;
            if !marked.is_empty() {
                let requests: Vec<_> = marked
                    .iter()
                    .map(|reference| board_edit::AttributeRequest {
                        reference: reference.clone(),
                        dnp: Some(false),
                        exclude_from_bom: None,
                        exclude_from_pos: None,
                        board_only: None,
                    })
                    .collect();
                // Whatever this leaves undone is found by the check of the flags below.
                if let Ok(back) = board_edit::plan_attributes(&after, &requests, false) {
                    let _ = board.apply_edit(&back).await;
                    after = board.read().await?;
                }
            }
            Ok::<_, ToolError>((before, snapshot, report, after, expected, design, marked))
        }
        .await;
        match result {
            Ok((before, snapshot, report, after, expected, design, marked)) => {
                let mut problems: Vec<String> = Vec::new();
                let wrong_flags = unexpected_import_flags(&before, &after, &expected, design.as_ref());
                for c in &expected.components {
                    if !after.footprints.iter().any(|f| f.reference == c.reference) {
                        problems.push(format!("{} has no footprint on the board", c.reference));
                    }
                }
                for net in &expected.nets {
                    for node in &net.nodes {
                        let pad = after
                            .footprints
                            .iter()
                            .find(|f| f.reference == node.reference)
                            .and_then(|f| f.pads.iter().find(|p| p.number == node.pin));
                        match pad {
                            Some(p) if p.net == net.name => {}
                            Some(p) => problems.push(format!(
                                "{}.{} is on net '{}', the netlist says '{}'",
                                node.reference, node.pin, p.net, net.name
                            )),
                            None => problems.push(format!("{}.{} has no pad on the board", node.reference, node.pin)),
                        }
                    }
                }
                if let Some(p) = self.state.pending_updates.lock().await.get_mut(&args.plan_id) {
                    p.applied_with = Some(args.idempotency_key.clone());
                }
                if !wrong_flags.is_empty() {
                    problems.extend(wrong_flags);
                    let mut body = serde_json::json!({
                        "applied": true,
                        "verified": false,
                        "schematic": schematic.display().to_string(),
                        "problems": problems,
                        "report": report.report,
                    });
                    return self
                        .finish_unverified(&cid, &board, &args, &snapshot, &before, &mut body)
                        .await;
                }
                let differ = footprints_that_differ(&after, &expected);
                let swapped = if swap && differ.iter().any(|d| !d.locked) {
                    let libs = self.footprint_libraries_in(board.document_path().parent()).await;
                    let mut data = after.clone();
                    fill_courtyards(&mut data, &libs);
                    let outcome = match plan_swap(&data, &differ, &libs) {
                        Ok(plan) => {
                            self.apply_board_edit(&cid, &board, &args, &fingerprint(&after), &plan)
                                .await
                        }
                        Err(e) => envelope::error(&cid, &e),
                    };
                    envelope::structured(&outcome).cloned()
                } else {
                    None
                };
                let after = match &swapped {
                    Some(_) => match board.read().await {
                        Ok(b) => b,
                        Err(e) => return envelope::error(&cid, &e),
                    },
                    None => after,
                };
                let differ = footprints_that_differ(&after, &expected);
                let differs_from_netlist = !problems.is_empty() || report.errors > 0;
                let swap_failed = swapped.as_ref().is_some_and(|s| s["result"]["verified"] != true);
                if swap_failed {
                    problems.push(
                        if args.keep_if_unverified && differ.iter().all(|d| d.locked) {
                            "the footprints were swapped and kept, but the board fails its checks now (see swap): move the \
                             parts apart and route them again"
                        } else {
                            "the schematic's update is on the board, but swapping the footprints failed its checks and was \
                             undone; see swap. Larger footprints seldom fit the old placement: to keep them and then move \
                             parts and routes, plan again with swap_footprints: true and apply with keep_if_unverified: true"
                        }
                        .to_owned(),
                    );
                }
                let verified = problems.is_empty() && report.errors == 0;
                let left = (!differ.is_empty()).then(|| {
                    format!(
                        "{} footprint(s) are still not the one the schematic names; see footprints_differ",
                        differ.len()
                    )
                });
                let swap_report = swapped
                    .as_ref()
                    .map(|s| s.get("result").or(s.get("error")).cloned().unwrap_or_default());
                let mut r = envelope::ok(
                    &cid,
                    serde_json::json!({
                        "applied": true,
                        "verified": verified,
                        "schematic": schematic.display().to_string(),
                        "new_footprints": report.new_footprints,
                        "errors": report.errors,
                        "warnings": report.warnings,
                        "report": report.report,
                        "footprints_on_board": after.footprints.len(),
                        "footprints_differ": differ,
                        "swap": swap_report,
                        "do_not_populate_taken_back": marked,
                        "problems": problems,
                        "next": after_update(report.new_footprints as usize, !differ.is_empty()),
                    }),
                    board_provenance(&board),
                    left.clone().into_iter().collect(),
                );
                if !verified {
                    r = envelope::ok_with_state(
                        &cid,
                        kicad_domain::ResultState::Partial,
                        serde_json::json!({ "applied": true, "verified": false, "problems": problems, "report": report.report,
                            "footprints_differ": differ, "swap": swap_report,
                            "do_not_populate_taken_back": marked }),
                        board_provenance(&board),
                        [
                            differs_from_netlist
                                .then(|| "applied, but the board differs from the netlist; see problems".to_owned()),
                            swap_failed.then(|| {
                                "the schematic's update is applied, but the footprint swap failed its checks; see problems"
                                    .to_owned()
                            }),
                            left,
                        ]
                        .into_iter()
                        .flatten()
                        .collect(),
                    );
                }
                r
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }
}

impl KicadAiServer {
    pub(super) async fn board(&self, id: &str) -> Result<Arc<BoardSession>, ToolError> {
        self.state.boards.lock().await.get(id).cloned().ok_or_else(|| {
            ToolError::new(
                ErrorCode::NoSession,
                format!("no board session '{id}'; open one with pcb_open (session_status lists sessions)"),
            )
        })
    }

    pub(crate) fn next_pcb_plan_id(&self) -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        format!(
            "pcbplan-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// The registered PCB editor to use: the one with `path` open, or the only one.
    async fn pick_pcb_registration(
        &self,
        path: Option<&Path>,
    ) -> Result<kicad_session::registry::Registration, ToolError> {
        let live = self.live_registrations().await;
        let with_boards: Vec<_> = live
            .into_iter()
            .filter(|r| r.documents.iter().any(|d| d.kind == "pcb"))
            .collect();
        if with_boards.is_empty() {
            return Err(ToolError::new(
                ErrorCode::NoSession,
                "no KiCad PCB editor is registered: open the board in KiCad 11 and press the \"KiCad AI\" toolbar button in the PCB Editor",
            ));
        }
        if let Some(path) = path {
            let folder = path.parent().map(|p| p.to_string_lossy().to_lowercase());
            let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase());
            if let Some(r) = with_boards.iter().find(|r| {
                r.documents.iter().any(|d| {
                    d.kind == "pcb"
                        && d.project.as_ref().map(|p| p.to_lowercase()) == stem
                        && d.project_path
                            .as_ref()
                            .map(|p| p.trim_end_matches(['\\', '/']).to_lowercase())
                            == folder
                })
            }) {
                return Ok(r.clone());
            }
        }
        match with_boards.as_slice() {
            [only] => Ok(only.clone()),
            _ => Err(ToolError::new(
                ErrorCode::InvalidArgument,
                "several KiCad PCB editors are registered; pass pcb_path to choose one",
            )),
        }
    }

    /// Saves a live board, its pours filled first if asked. Returns what went wrong beside it.
    pub(super) async fn save_board(
        &self,
        board: &Arc<BoardSession>,
        refill_zones: bool,
    ) -> Result<Vec<String>, ToolError> {
        if refill_zones {
            board.refill_zones().await?;
        }
        board.save().await?;
        let mut warnings = Vec::new();
        if self.state.rules_unsaved.lock().await.remove(board.id()) {
            let recorded = match board.read_rules().await {
                Ok(rules) => record_net_classes(board, &rules),
                Err(e) => Err(e),
            };
            warnings.extend(recorded.err().map(|e| not_recorded(&e)));
        }
        Ok(warnings)
    }

    /// Whether applying the plan runs DRC before and after by itself.
    pub(super) async fn compares_drc_itself(&self, plan_id: &str) -> bool {
        match self.state.pending_updates.lock().await.get(plan_id).map(|p| &p.work) {
            Some(PendingWork::Edit(edit)) => judged_by_drc(edit.kind),
            Some(PendingWork::Update { .. }) | None => false,
            Some(_) => true,
        }
    }

    /// DRC on a snapshot of the board.
    pub(super) async fn run_drc(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        parity: bool,
        refill_zones: bool,
    ) -> Result<kicad_cli_runner::pcb::DrcReport, ToolError> {
        let cli = board
            .cli()
            .cloned()
            .ok_or_else(|| ToolError::new(ErrorCode::FeatureUnavailable, "no matching kicad-cli install"))?;
        let dir = self.scratch_dir(board.id(), "pcb-drc", cid)?;
        let result = async {
            let copy = board.save_copy(&dir).await?;
            bring_library_tables(board.document_path(), &dir);
            // The schematic next to the board lets parity checks compare the two.
            if parity {
                if let Ok(s) = schematic_for(board, None) {
                    kicad_sexpr::hierarchy::load(&s)
                        .map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?
                        .copy_to(&dir)
                        .map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?;
                }
            }
            kicad_cli_runner::pcb::run_drc(
                &cli,
                &copy,
                &dir.join("drc.json"),
                parity,
                refill_zones,
                Duration::from_secs(300),
            )
            .await
            .map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))
        }
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        result
    }
}

impl KicadAiServer {
    /// Applies changes to the design rules, reads them back, and reports DRC before and after.
    async fn apply_stackup_plan(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        args: &PcbApplyArgs,
        fp: &str,
        target: &kicad_domain::stackup_edit::StackupTarget,
    ) -> CallToolResult {
        let result = async {
            if stackup_fingerprint(&board.stackup().await?) != fp {
                return Err(ToolError::new(
                    ErrorCode::StalePlan,
                    "the stackup changed since the plan was made; make a new plan",
                ));
            }
            // The way back: the stackup apply saves and reloads the board.
            let checkpoint = if args.checkpoint.is_none() {
                Some(self.checkpoint_before_apply(board, "before the stackup change").await?)
            } else {
                None
            };
            let drc_before = self.run_drc(cid, board, false, true).await.ok();
            let report = board.apply_stackup(target).await?;
            let drc_after = self.run_drc(cid, board, false, true).await.ok();
            Ok::<_, ToolError>((report, checkpoint, drc_before, drc_after))
        }
        .await;
        let (report, checkpoint, drc_before, drc_after) = match result {
            Ok(r) => r,
            Err(e) => return envelope::error(cid, &e),
        };
        if let Some(p) = self.state.pending_updates.lock().await.get_mut(&args.plan_id) {
            p.applied_with = Some(args.idempotency_key.clone());
        }
        let drc = match (&drc_before, &drc_after) {
            (Some(b), Some(a)) => Some(drc_comparison(b, a)),
            _ => None,
        };
        let verified = report.problems.is_empty();
        envelope::ok(
            cid,
            serde_json::json!({
                "verified": verified,
                "problems": report.problems,
                "copper_layers": { "before": report.copper_layers_before, "after": report.copper_layers_after },
                "stackup": report.read_back,
                "width_50_ohm_mm": kicad_domain::stackup_edit::widths_50_ohm(&report.read_back),
                "saved": report.saved,
                "backup_path": report.backup_path,
                "checkpoint": checkpoint,
                "drc": drc,
                "note": "net classes sized for an impedance should be checked again (pcb_impedance)",
            }),
            board_provenance(board),
            vec![],
        )
    }

    async fn apply_rules_plan(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        args: &PcbApplyArgs,
        fp: &str,
        plan: &rules::RulesPlan,
        intent: Option<(&Path, &kicad_domain::intent::IntentFile)>,
    ) -> CallToolResult {
        let result = async {
            let before = board.read_rules().await?;
            if rules_fingerprint(&before) != fp {
                return Err(ToolError::new(
                    ErrorCode::StalePlan,
                    "the rules changed since the plan was made; make a new plan",
                ));
            }
            let lost = lost_net_classes(board, &before);
            let drc_before = self.run_drc(cid, board, false, true).await.ok();
            if !plan.changes.is_empty() {
                board.apply_rules(plan).await?;
            }
            // The intent is kept once its rules are on the board (Phase 20.2).
            if let Some((path, file)) = intent {
                intent_tools::write_intent(path, file)
                    .map_err(|e| e.with_mutation_state(kicad_domain::MutationState::Applied))?;
            }
            let after = board.read_rules().await?;
            let drc_after = self.run_drc(cid, board, false, true).await.ok();
            Ok::<_, ToolError>((after, lost, drc_before, drc_after))
        }
        .await;
        let (after, lost, drc_before, drc_after) = match result {
            Ok(r) => r,
            Err(e) => return envelope::error(cid, &e),
        };
        if let Some(p) = self.state.pending_updates.lock().await.get_mut(&args.plan_id) {
            p.applied_with = Some(args.idempotency_key.clone());
        }
        let problems = rules::verify_rules(plan, &after);
        let verified = problems.is_empty();
        let drc = match (&drc_before, &drc_after) {
            (Some(b), Some(a)) => {
                let mut cmp = drc_comparison(b, a);
                cmp["after"] = self.hinted(drc_json_view(
                    a,
                    &DrcView {
                        summary_only: true,
                        ..DrcView::default()
                    },
                ));
                Some(cmp)
            }
            _ => None,
        };
        let undo = match board.provider() {
            Provider::File => "the project file was replaced; the earlier one is next to it as .kicad_pro.thingsvu-bak".to_owned(),
            Provider::Gui => "changed in the open editor; pcb_save writes the project (the editor can undo the board, not the project rules)".to_owned(),
            _ => "not saved yet; pcb_save writes the rules to the project, closing with discard_unsaved drops them".to_owned(),
        };
        let undo = if plan
            .changes
            .iter()
            .any(|c| matches!(c.op, rules::RuleOp::LayerTypeSet { .. }))
        {
            format!(
                "the layer types are saved in the board file (plan the earlier types to go back); other rules: {undo}"
            )
        } else {
            undo
        };
        let body = serde_json::json!({
            "applied": true,
            "verified": verified,
            "kind": if intent.is_some() { "intent" } else { "rules" },
            "intent_file": intent.map(|(p, _)| p.display().to_string()),
            "changes": plan.changes.len(),
            "problems": problems,
            "drc": drc,
            "undo": undo,
            "note": "DRC is reported, not judged: tighter rules are meant to show new violations. Rules are not rolled back automatically.",
            "next": "Check with pcb_rules, then pcb_save.",
        });
        if verified {
            let mut warnings = Vec::new();
            // Told now: recording the new state forgets them.
            if !lost.is_empty() {
                warnings.push(format!(
                    "before this change the project had already lost these net-class assignments: {}",
                    assignments_text(&lost)
                ));
            }
            if board.is_live() {
                // Recorded with pcb_save, which writes the rules to the project.
                self.state.rules_unsaved.lock().await.insert(board.id().to_owned());
            } else if let Err(e) = record_net_classes(board, &after) {
                warnings.push(not_recorded(&e));
            }
            envelope::ok(cid, body, board_provenance(board), warnings)
        } else {
            envelope::ok_with_state(
                cid,
                kicad_domain::ResultState::Partial,
                body,
                board_provenance(board),
                vec!["applied, but the rules read back differently; see problems".to_owned()],
            )
        }
    }
}

fn not_recorded(e: &ToolError) -> String {
    format!(
        "the net-class assignments were not recorded, so a later review cannot tell when one is lost: {}",
        e.message
    )
}

/// Where the net-class assignments a rules apply made are kept, to notice when KiCad drops one.
fn net_class_record_path(board: &BoardSession) -> PathBuf {
    super::readiness_tools::project_dir(board.document_path())
        .join(".thingsvu")
        .join("net-classes.json")
}

fn record_net_classes(board: &BoardSession, state: &rules::RulesState) -> Result<(), ToolError> {
    let path = net_class_record_path(board);
    let failed =
        |e: std::io::Error| ToolError::new(ErrorCode::KicadError, format!("cannot write {}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let text = serde_json::to_string_pretty(&rules::assignment_record(state)).unwrap_or_default();
    let tmp = path.with_extension("json.new");
    std::fs::write(&tmp, text).map_err(failed)?;
    std::fs::rename(&tmp, &path).map_err(failed)
}

/// The recorded assignments the project no longer has.
fn lost_net_classes(board: &BoardSession, now: &rules::RulesState) -> Vec<(String, String)> {
    std::fs::read_to_string(net_class_record_path(board))
        .ok()
        .and_then(|t| serde_json::from_str::<BTreeMap<String, String>>(&t).ok())
        .map(|record| rules::lost_assignments(&record, now))
        .unwrap_or_default()
}

fn assignments_text(list: &[(String, String)]) -> String {
    list.iter()
        .map(|(n, c)| format!("{n} ({c})"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Net-class assignments that were lost, and those a save in KiCad's schematic editor would lose.
fn net_class_issues(lost: &[(String, String)], now: &rules::RulesState) -> Vec<kicad_domain::board::BoardIssue> {
    let mut issues = Vec::new();
    if !lost.is_empty() {
        issues.push(kicad_domain::board::BoardIssue {
            code: "NETCLASS_ASSIGNMENT_LOST",
            severity: kicad_domain::Severity::Warning,
            message: format!(
                "net-class assignments made earlier are gone from the project (net or pattern, and its class): {}; \
                 KiCad's schematic editor drops direct ones when it saves. Those nets now follow other rules",
                assignments_text(lost)
            ),
            references: vec![],
        });
    }
    if !now.assignments.is_empty() {
        let direct: Vec<(String, String)> = now.assignments.iter().map(|(n, c)| (n.clone(), c.join(", "))).collect();
        issues.push(kicad_domain::board::BoardIssue {
            code: "NETCLASS_DIRECT",
            severity: kicad_domain::Severity::Warning,
            message: format!(
                "nets assigned to a class directly: {}; a save in KiCad's schematic editor may drop these. Assign \
                 them again with pcb_rules_plan to keep them as patterns",
                assignments_text(&direct)
            ),
            references: vec![],
        });
    }
    issues
}

fn stackup_fingerprint(s: &kicad_domain::impedance::Stackup) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}", s.layers).hash(&mut h);
    format!("{:016x}", h.finish())
}

fn rules_fingerprint(state: &rules::RulesState) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{state:?}").hash(&mut h);
    format!("{:016x}", h.finish())
}

/// The nets in a class: a direct assignment, then a pattern that is the net's name, then the first
/// pattern that matches, else the Default class.
fn nets_in_class(state: &rules::RulesState, nets: &[String], class: &str) -> Vec<String> {
    nets.iter()
        .filter(|n| rules::class_of(state, n).as_deref().unwrap_or(rules::DEFAULT_CLASS) == class)
        .cloned()
        .collect()
}

fn rules_request(a: &PcbRulesPlanArgs) -> Result<rules::RulesRequest, ToolError> {
    use rules::{ClassField, MaskField, MinField};
    let opt = |name: &str, v: Option<f64>| v.map(|x| nm_arg(name, x)).transpose();
    let mut request = rules::RulesRequest {
        remove_classes: a.remove_net_classes.clone(),
        unassign: a.unassign.clone(),
        ..Default::default()
    };
    for c in &a.net_classes {
        let mut values = BTreeMap::new();
        for (field, name, v) in [
            (ClassField::Clearance, "clearance_mm", c.clearance_mm),
            (ClassField::TrackWidth, "track_width_mm", c.track_width_mm),
            (ClassField::ViaDiameter, "via_diameter_mm", c.via_diameter_mm),
            (ClassField::ViaDrill, "via_drill_mm", c.via_drill_mm),
            (ClassField::DiffPairWidth, "diff_pair_width_mm", c.diff_pair_width_mm),
            (ClassField::DiffPairGap, "diff_pair_gap_mm", c.diff_pair_gap_mm),
        ] {
            if let Some(v) = opt(name, v)? {
                values.insert(field, v);
            }
        }
        request.classes.push(rules::ClassRequest {
            name: c.name.clone(),
            priority: c.priority,
            values,
        });
    }
    for x in &a.assign {
        request.assign.push(rules::AssignRequest {
            net: x.net.clone(),
            pattern: x.pattern.clone(),
            class: x.class.clone(),
        });
    }
    if let Some(m) = &a.minimums {
        for (field, name, v) in [
            (MinField::Clearance, "clearance_mm", m.clearance_mm),
            (MinField::TrackWidth, "track_width_mm", m.track_width_mm),
            (MinField::ViaDiameter, "via_diameter_mm", m.via_diameter_mm),
            (MinField::ViaAnnular, "via_annular_mm", m.via_annular_mm),
            (MinField::ThroughHole, "through_hole_mm", m.through_hole_mm),
            (MinField::HoleToHole, "hole_to_hole_mm", m.hole_to_hole_mm),
            (MinField::CopperEdge, "copper_edge_mm", m.copper_edge_mm),
            (MinField::HoleClearance, "hole_clearance_mm", m.hole_clearance_mm),
            (MinField::SilkClearance, "silk_clearance_mm", m.silk_clearance_mm),
        ] {
            if let Some(v) = opt(name, v)? {
                request.minimums.insert(field, v);
            }
        }
        request.min_spokes = m.thermal_spokes;
    }
    if let Some(m) = &a.mask_paste {
        for (field, name, v) in [
            (MaskField::Expansion, "mask_expansion_mm", m.mask_expansion_mm),
            (MaskField::MinWidth, "mask_min_width_mm", m.mask_min_width_mm),
            (MaskField::ToCopper, "mask_to_copper_mm", m.mask_to_copper_mm),
            (MaskField::PasteMargin, "paste_margin_mm", m.paste_margin_mm),
        ] {
            if let Some(v) = opt(name, v)? {
                request.mask.insert(field, v);
            }
        }
        request.paste_ratio = m.paste_margin_ratio;
    }
    for r in &a.custom_rules {
        let mut constraints = Vec::new();
        for c in &r.constraints {
            let kind = rules::ConstraintKind::from_keyword(&c.kind).ok_or_else(|| {
                bad_arg(format!(
                    "rule {}: '{}' is not a constraint kind the tools write (see the description)",
                    r.name, c.kind
                ))
            })?;
            let v = |x: Option<f64>| -> Result<Option<i64>, ToolError> {
                match x {
                    None => Ok(None),
                    Some(x) if !x.is_finite() || x < 0.0 => {
                        Err(bad_arg(format!("rule {}: {} must be zero or more", r.name, c.kind)))
                    }
                    Some(x) if kind.is_count() => Ok(Some(x.round() as i64)),
                    Some(x) => Ok(Some((x * 1e6).round() as i64)),
                }
            };
            constraints.push(rules::RuleConstraint {
                kind,
                min: v(c.min)?,
                opt: v(c.opt)?,
                max: v(c.max)?,
            });
        }
        request.custom_rules.push(rules::CustomRule {
            name: r.name.clone(),
            condition: r.condition.clone(),
            layer: r.layer.clone(),
            constraints,
            severity: r.severity.clone(),
        });
    }
    request.remove_custom_rules = a.remove_custom_rules.clone();
    request.severities = a.severities.clone();
    for w in &a.track_sizes_mm {
        request.track_sizes.push(nm_arg("track_sizes_mm", *w)?);
    }
    request.layer_types = a.layer_types.clone();
    for v in &a.via_sizes {
        request
            .via_sizes
            .push((nm_arg("diameter_mm", v.diameter_mm)?, nm_arg("drill_mm", v.drill_mm)?));
    }
    Ok(request)
}

fn rule_change_json(c: &rules::RuleChange) -> serde_json::Value {
    use rules::RuleOp::*;
    let mut v = serde_json::to_value(c).unwrap_or_default();
    // Sizes are in nm in the model; show mm.
    if let ClassSet { value, .. } | MinSet { value, .. } | MaskSet { value, .. } = &c.op {
        v["value"] = serde_json::json!(mm(value.0));
    }
    if let TrackSizeAdd { width } = &c.op {
        v["width"] = serde_json::json!(mm(width.0));
    }
    if let ViaSizeAdd { diameter, drill } = &c.op {
        v["diameter"] = serde_json::json!(mm(diameter.0));
        v["drill"] = serde_json::json!(mm(drill.0));
    }
    v
}

fn detail_wanted(detail: Option<&str>) -> Result<bool, ToolError> {
    match detail {
        None | Some("summary") => Ok(false),
        Some("full") => Ok(true),
        Some(other) => Err(bad_arg(format!("detail is summary or full, not '{other}'"))),
    }
}

fn xy(p: Point) -> serde_json::Value {
    serde_json::json!({ "x": mm(p.x.0), "y": mm(p.y.0) })
}

fn text_detail_json(t: &kicad_domain::board_detail::TextDetail) -> serde_json::Value {
    serde_json::json!({
        "id": t.id, "name": t.name, "text": t.text, "layer": t.layer, "at": xy(t.at),
        "angle_deg": round2(t.angle_deg), "height": mm(t.height.0), "thickness": mm(t.thickness.0),
        "visible": t.visible, "locked": t.locked,
    })
}

fn shape_detail_json(s: &kicad_domain::board_detail::ShapeDetail) -> serde_json::Value {
    serde_json::json!({
        "id": s.id, "kind": s.kind, "layer": s.layer, "points": s.points.iter().map(|p| xy(*p)).collect::<Vec<_>>(),
        "width": mm(s.width.0), "filled": s.filled, "locked": s.locked,
    })
}

fn footprint_detail_json(d: &kicad_domain::board_detail::FootprintDetail) -> serde_json::Value {
    serde_json::json!({
        "pads": d.pads.iter().map(|p| serde_json::json!({
            "number": p.number, "kind": p.kind, "shape": p.shape, "at": xy(p.at),
            "angle_deg": round2(p.angle_deg),
            "size": p.size.map(|(w, h)| serde_json::json!({ "x": mm(w.0), "y": mm(h.0) })),
            "drill": p.drill.map(|(w, h)| serde_json::json!({ "x": mm(w.0), "y": mm(h.0) })),
            "corner_ratio": p.corner_ratio, "layers": p.layers, "net": p.net, "zone_connection": p.zone_connection,
            "spoke_angle_deg": p.spoke_angle_deg,
        })).collect::<Vec<_>>(),
        "courtyard": d.courtyard.iter().map(shape_detail_json).collect::<Vec<_>>(),
        "texts": d.texts.iter().map(text_detail_json).collect::<Vec<_>>(),
        "other_graphics_by_layer": d.graphics,
        "models": d.models,
    })
}

/// How far a point of the DSN can be from the board's and still be the same one.
const SAME_IN_DSN_NM: f64 = 1_000.0;

/// Is this track or via of the DSN one the board has locked? (Locked tracks are written like the
/// others, as `protect`.)
fn locked_in_dsn(item: &kicad_sexpr::dsn::WiringItem, board: &Board, per_nm: f64) -> bool {
    let unit = |p: Point| (p.x.0 as f64, -(p.y.0 as f64));
    let near = |a: (f64, f64), b: (f64, f64)| {
        (a.0 - b.0 / per_nm).abs() <= SAME_IN_DSN_NM && (a.1 - b.1 / per_nm).abs() <= SAME_IN_DSN_NM
    };
    if item.is_via {
        return board
            .vias
            .iter()
            .any(|v| v.locked && v.net == item.net && item.points.first().is_some_and(|p| near(unit(v.at), *p)));
    }
    item.points.windows(2).all(|w| {
        board.tracks.iter().any(|t| {
            t.locked
                && t.net == item.net
                && t.layer == item.layer
                && ((near(unit(t.start), w[0]) && near(unit(t.end), w[1]))
                    || (near(unit(t.start), w[1]) && near(unit(t.end), w[0])))
        })
    })
}

/// A reroute of one rectangle: the change to make, and what it does.
struct AreaEdit {
    area: Rect,
    edit: BoardEditPlan,
    change: kicad_domain::area_route::AreaChange,
    open_before: usize,
}

/// One run of the router and what came of it.
struct Routed {
    run: kicad_cli_runner::freerouting::RouterRun,
    summary: kicad_sexpr::ses::SesSummary,
    /// Wires widened to the board's minimum.
    widened: usize,
    /// Tracks and vias taken out before the run.
    ripped: (usize, usize),
    changes: SessionChanges,
    /// The connections still open.
    left: Vec<serde_json::Value>,
    area_edit: Option<AreaEdit>,
}

/// What a routed session does to the unlocked tracks and vias that are on the board now: the ones
/// it writes again exactly as they are, and the ones it replaces with others.
struct SessionChanges {
    tracks_identical: usize,
    tracks_replaced: usize,
    vias_replaced: usize,
}

fn session_changes(board: &Board, ses_text: &str) -> Result<SessionChanges, ToolError> {
    let (segments, vias, scale) = kicad_sexpr::ses::items(ses_text)
        .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot read the session: {e}")))?;
    let per_nm = scale / 1e6;
    let unit = |p: Point| {
        (
            (p.x.0 as f64 * per_nm).round() as i64,
            (-(p.y.0 as f64) * per_nm).round() as i64,
        )
    };
    let near = |a: (i64, i64), b: (i64, i64)| (a.0 - b.0).abs() <= 2 && (a.1 - b.1).abs() <= 2;
    let mut out = SessionChanges {
        tracks_identical: 0,
        tracks_replaced: 0,
        vias_replaced: 0,
    };
    for t in board.tracks.iter().filter(|t| !t.locked) {
        let (a, b) = (unit(t.start), unit(t.end));
        let same = segments.iter().any(|s| {
            s.net == t.net
                && s.layer == t.layer
                && (s.width - (t.width.0 as f64 * per_nm).round() as i64).abs() <= 2
                && ((near(s.a, a) && near(s.b, b)) || (near(s.a, b) && near(s.b, a)))
        });
        if same {
            out.tracks_identical += 1;
        } else {
            out.tracks_replaced += 1;
        }
    }
    for v in board.vias.iter().filter(|v| !v.locked) {
        let at = unit(v.at);
        if !vias.iter().any(|s| s.net == v.net && near(s.at, at)) {
            out.vias_replaced += 1;
        }
    }
    Ok(out)
}

/// How many missing connections an autoroute plan lists.
const MAX_UNROUTED_LISTED: usize = 200;

/// The connections the routed nets still miss once a session is imported.
fn unrouted_after(
    board: &Board,
    fills: &[zones::ZoneFill],
    rules: &routing::BoardRules,
    ses_text: &str,
    routed: &[String],
) -> Result<Vec<serde_json::Value>, ToolError> {
    let (tracks, vias) = session_copper(rules, ses_text)?;
    let mut after = board.clone();
    after.tracks.retain(|t| t.locked);
    after.vias.retain(|v| v.locked);
    after.tracks.extend(tracks);
    after.vias.extend(vias);
    Ok(open_connections(&after, fills, routed))
}

/// The tracks and vias a session holds, as the board would have them (vias at their class's size).
fn session_copper(
    rules: &routing::BoardRules,
    ses_text: &str,
) -> Result<(Vec<kicad_domain::board::BoardTrack>, Vec<kicad_domain::board::BoardVia>), ToolError> {
    let (segments, vias, per_mm) = kicad_sexpr::ses::items(ses_text)
        .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot read the session: {e}")))?;
    let nm = |v: i64| kicad_domain::Nm((v as f64 * 1e6 / per_mm).round() as i64);
    let place = |(x, y): (i64, i64)| Point::new(nm(x), nm(-y));
    let tracks = segments
        .into_iter()
        .map(|s| kicad_domain::board::BoardTrack {
            id: String::new(),
            start: place(s.a),
            end: place(s.b),
            width: nm(s.width),
            layer: s.layer,
            net: s.net,
            locked: false,
        })
        .collect();
    let vias = vias.into_iter().map(|v| {
        let size = rules.of(&v.net);
        kicad_domain::board::BoardVia {
            id: String::new(),
            at: place(v.at),
            diameter: size.via_diameter,
            drill: size.via_drill,
            net: v.net,
            locked: false,
        }
    });
    Ok((tracks, vias.collect()))
}

/// For each separate group of a net's pads, one pad of it and one of the net's first group.
fn open_connections(board: &Board, fills: &[zones::ZoneFill], nets: &[String]) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for net in kicad_domain::pockets::pockets(board, fills, nets) {
        let mut groups = net.pockets.iter().filter_map(|p| p.pads.first());
        let Some(first) = groups.next() else { continue };
        out.extend(groups.map(|pad| serde_json::json!({ "net": net.net, "from": pad, "to": first })));
    }
    out
}

fn track_selector(s: &TrackSelectArg) -> Result<track_edit::Selector, ToolError> {
    let area = match &s.area {
        Some(r) => Some(
            Rect::from_points([point_arg(r.min.x_mm, r.min.y_mm)?, point_arg(r.max.x_mm, r.max.y_mm)?])
                .expect("two corners"),
        ),
        None => None,
    };
    Ok(track_edit::Selector {
        nets: s.nets.clone(),
        layers: s.layers.clone(),
        area,
        ids: s.ids.clone(),
        tracks: s.tracks.unwrap_or(true),
        vias: s.vias.unwrap_or(true),
        all: s.all,
    })
}

/// What a copper edit touches, counted per net.
fn per_net(plan: &BoardEditPlan) -> serde_json::Value {
    #[derive(Default)]
    struct Count {
        tracks_removed: usize,
        vias_removed: usize,
        length_removed_mm: f64,
        widths_changed: usize,
        locked: usize,
        unlocked: usize,
    }
    let mut nets: BTreeMap<&str, Count> = BTreeMap::new();
    for op in &plan.operations {
        match op {
            BoardOp::RemoveTrack { net, start, end, .. } => {
                let c = nets.entry(net).or_default();
                c.tracks_removed += 1;
                c.length_removed_mm += ((end.x.0 - start.x.0) as f64).hypot((end.y.0 - start.y.0) as f64) / 1e6;
            }
            BoardOp::RemoveVia { net, .. } => nets.entry(net).or_default().vias_removed += 1,
            BoardOp::SetTrackWidth { net, .. } => nets.entry(net).or_default().widths_changed += 1,
            BoardOp::SetLocked { net, locked, .. } => {
                let c = nets.entry(net).or_default();
                if *locked {
                    c.locked += 1;
                } else {
                    c.unlocked += 1;
                }
            }
            _ => {}
        }
    }
    nets.into_iter()
        .map(|(net, c)| {
            (
                if net.is_empty() {
                    "(no net)".to_owned()
                } else {
                    net.to_owned()
                },
                serde_json::json!({
                    "tracks_removed": c.tracks_removed, "vias_removed": c.vias_removed,
                    "length_removed_mm": round2(c.length_removed_mm), "widths_changed": c.widths_changed,
                    "locked": c.locked, "unlocked": c.unlocked,
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn footprint_json(f: &kicad_domain::board::BoardFootprint, pads: bool) -> serde_json::Value {
    let mut v = serde_json::json!({
        "reference": f.reference, "value": f.value, "library_id": f.lib_id, "side": if f.is_back() { "back" } else { "front" },
        "at": pt(f.position), "rotation_deg": round2(f.rotation_deg), "locked": f.locked, "dnp": f.dnp,
        "pad_count": f.pads.len(),
        "courtyard": f.courtyard.map(rect),
    });
    if pads {
        v["pads"] = f
            .pads
            .iter()
            .map(|p| {
                serde_json::json!({
                    "number": p.number, "kind": p.kind, "at": pt(p.at), "net": p.net,
                    "copper": p.copper().map(rect), "layers": p.layers,
                })
            })
            .collect();
    }
    v
}

/// What of a DRC report to list; the counts are always whole.
struct DrcView {
    summary_only: bool,
    severity: Option<String>,
    types: Vec<String>,
    limit: usize,
}

impl Default for DrcView {
    fn default() -> Self {
        Self {
            summary_only: false,
            severity: None,
            types: vec![],
            limit: 100,
        }
    }
}

fn drc_violation_json(v: &kicad_cli_runner::pcb::DrcViolation) -> serde_json::Value {
    serde_json::json!({
        "type": v.kind, "severity": v.severity, "description": v.description,
        "items": v.items.iter().map(|i| serde_json::json!({
            "what": i.description, "at": i.pos.as_ref().map(|p| serde_json::json!({ "x": p.x, "y": p.y })) })).collect::<Vec<_>>(),
    })
}

fn drc_json(report: &kicad_cli_runner::pcb::DrcReport) -> serde_json::Value {
    drc_json_view(report, &DrcView::default())
}

fn drc_json_view(report: &kicad_cli_runner::pcb::DrcReport, view: &DrcView) -> serde_json::Value {
    let mut by_type: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_severity: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for v in &report.violations {
        *by_type.entry(v.kind.as_str()).or_default() += 1;
        *by_severity
            .entry(v.severity.as_str())
            .or_default()
            .entry(v.kind.as_str())
            .or_default() += 1;
    }
    let wanted = |v: &&kicad_cli_runner::pcb::DrcViolation| {
        view.severity.as_ref().is_none_or(|s| &v.severity == s)
            && (view.types.is_empty() || view.types.iter().any(|t| t == &v.kind))
    };
    let matching: Vec<_> = report.violations.iter().filter(wanted).collect();
    let mut out = serde_json::json!({
        "kicad_version": report.kicad_version,
        "errors": report.count("error"),
        "warnings": report.count("warning"),
        "by_type": by_type,
        "by_severity": by_severity,
        "unrouted": report.unconnected_items.len(),
    });
    if !view.summary_only {
        out["violations"] = matching
            .iter()
            .take(view.limit)
            .map(|v| drc_violation_json(v))
            .collect();
        out["violations_matching"] = matching.len().into();
        if matching.len() > view.limit {
            out["violations_note"] = format!(
                "{} of {} matching violations are listed; narrow with severity or types, or raise limit",
                view.limit,
                matching.len()
            )
            .into();
        }
        out["schematic_parity"] = report
            .schematic_parity
            .iter()
            .take(50)
            .map(drc_violation_json)
            .collect();
    }
    out["unrouted_items"] = report
        .unconnected_items
        .iter()
        .take(if view.summary_only { 10 } else { 50 })
        .map(drc_violation_json)
        .collect();
    out
}

/// A violation's identity for before/after comparison: its type, severity, and what and where
/// its items are.
fn drc_key(v: &kicad_cli_runner::pcb::DrcViolation) -> String {
    let mut items: Vec<String> = v
        .items
        .iter()
        .map(|i| match &i.pos {
            Some(p) => format!("{}@{:.2},{:.2}", i.description, p.x, p.y),
            None => i.description.clone(),
        })
        .collect();
    items.sort();
    format!("{}|{}|{}", v.kind, v.severity, items.join(";"))
}

/// The violations in `after` that `before` did not have (a violation that was there before and
/// still is does not count).
fn new_violations<'a>(
    before: &kicad_cli_runner::pcb::DrcReport,
    after: &'a kicad_cli_runner::pcb::DrcReport,
) -> Vec<&'a kicad_cli_runner::pcb::DrcViolation> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for v in before.violations.iter().chain(&before.unconnected_items) {
        *seen.entry(drc_key(v)).or_default() += 1;
    }
    after
        .violations
        .iter()
        .chain(&after.unconnected_items)
        .filter(|v| match seen.get_mut(&drc_key(v)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
        .collect()
}

/// The result of a DRC before and after a change: counts, and only the violations that are new.
fn drc_comparison(
    before: &kicad_cli_runner::pcb::DrcReport,
    after: &kicad_cli_runner::pcb::DrcReport,
) -> serde_json::Value {
    fn counts(r: &kicad_cli_runner::pcb::DrcReport) -> BTreeMap<&str, usize> {
        let mut m: BTreeMap<&str, usize> = BTreeMap::new();
        for v in &r.violations {
            *m.entry(v.kind.as_str()).or_default() += 1;
        }
        m
    }
    let new = new_violations(before, after);
    serde_json::json!({
        "unrouted_before": before.unconnected_items.len(),
        "unrouted_after": after.unconnected_items.len(),
        "errors_before": before.count("error"),
        "errors_after": after.count("error"),
        "by_type_before": counts(before),
        "by_type_after": counts(after),
        "new_violations_total": new.len(),
        "new_violations": new.iter().take(30).map(|v| drc_violation_json(v)).collect::<Vec<_>>(),
        "new_violations_note": if new.len() > 30 {
            Some(format!("{} more new violations are not listed; see pcb_run_drc with types", new.len() - 30))
        } else {
            None
        },
        "unchanged_violations": after.violations.len() + after.unconnected_items.len() - new.len(),
        "check": drc_check(before, after),
    })
}

fn zone_request(i: usize, z: &ZoneArg, copper: &[String]) -> Result<zones::ZoneRequest, ToolError> {
    let label = format!("zone {}", i + 1);
    let area = match (&z.rect, &z.polygon) {
        (Some(_), Some(_)) => return Err(bad_arg(format!("{label}: give rect or polygon, not both"))),
        (Some(r), None) => zones::ZoneArea::Rect(
            Rect::from_points([point_arg(r.min.x_mm, r.min.y_mm)?, point_arg(r.max.x_mm, r.max.y_mm)?])
                .expect("two corners"),
        ),
        (None, Some(p)) => {
            zones::ZoneArea::Polygon(p.iter().map(|q| point_arg(q.x_mm, q.y_mm)).collect::<Result<_, _>>()?)
        }
        (None, None) => zones::ZoneArea::Board,
    };
    let opt = |v: Option<f64>, what: &str| v.map(|x| nm_arg(what, x)).transpose();
    Ok(zones::ZoneRequest {
        net: z.net.clone(),
        layers: z.layers.clone().unwrap_or_else(|| copper.to_vec()),
        area,
        clearance: opt(z.clearance_mm, "clearance_mm")?,
        min_width: opt(z.min_width_mm, "min_width_mm")?,
        connection: match z.pad_connection.as_deref() {
            None => zones::PadConnection::Thermal,
            Some(s) => zones::PadConnection::parse(s).ok_or_else(|| {
                bad_arg(format!(
                    "{label}: pad_connection is thermal, solid, none, or pth_thermal, not {s}"
                ))
            })?,
        },
        thermal_gap: opt(z.thermal_gap_mm, "thermal_gap_mm")?,
        spoke_width: opt(z.spoke_width_mm, "spoke_width_mm")?,
        priority: z.priority,
        name: z.name.clone(),
        replace: z.replace,
        islands: islands_arg(&label, z.islands.as_deref(), z.islands_below_mm2)?.unwrap_or_default(),
    })
}

/// What a refill does with islands; none when neither is given.
fn islands_arg(label: &str, islands: Option<&str>, below: Option<f64>) -> Result<Option<zones::Islands>, ToolError> {
    Ok(Some(match (islands, below) {
        (None, None) => return Ok(None),
        (Some("remove"), None) => zones::Islands::Remove,
        (Some("keep"), None) => zones::Islands::Keep,
        (None | Some("below_area"), Some(a)) => zones::Islands::BelowArea(a),
        (Some(other), Some(_)) if other != "below_area" => {
            return Err(bad_arg(format!(
                "{label}: islands_below_mm2 goes with islands: below_area (or no islands), not {other}"
            )))
        }
        (Some(other), _) => {
            return Err(bad_arg(format!(
                "{label}: islands is remove, keep, or below_area, not '{other}'"
            )))
        }
    }))
}

fn zone_edit_request(z: &ZoneEditArg) -> Result<zone_edit::ZoneEditRequest, ToolError> {
    let label = &z.zone;
    let mut areas = Vec::new();
    if let Some(r) = &z.rect {
        areas.push(zones::ZoneArea::Rect(
            Rect::from_points([point_arg(r.min.x_mm, r.min.y_mm)?, point_arg(r.max.x_mm, r.max.y_mm)?])
                .expect("two corners"),
        ));
    }
    if let Some(p) = &z.polygon {
        areas.push(zones::ZoneArea::Polygon(
            p.iter().map(|q| point_arg(q.x_mm, q.y_mm)).collect::<Result<_, _>>()?,
        ));
    }
    if z.whole_board {
        areas.push(zones::ZoneArea::Board);
    }
    if areas.len() > 1 {
        return Err(bad_arg(format!("{label}: give one of rect, polygon, and whole_board")));
    }
    let opt = |v: Option<f64>, what: &str| v.map(|x| nm_arg(what, x)).transpose();
    Ok(zone_edit::ZoneEditRequest {
        zone: z.zone.clone(),
        name: z.name.clone(),
        layers: z.layers.clone(),
        area: areas.pop(),
        clearance: opt(z.clearance_mm, "clearance_mm")?,
        min_width: opt(z.min_width_mm, "min_width_mm")?,
        connection: z
            .pad_connection
            .as_deref()
            .map(|s| {
                zones::PadConnection::parse(s).ok_or_else(|| {
                    bad_arg(format!(
                        "{label}: pad_connection is thermal, solid, none, or pth_thermal, not {s}"
                    ))
                })
            })
            .transpose()?,
        thermal_gap: opt(z.thermal_gap_mm, "thermal_gap_mm")?,
        spoke_width: opt(z.spoke_width_mm, "spoke_width_mm")?,
        priority: z.priority,
        islands: islands_arg(label, z.islands.as_deref(), z.islands_below_mm2)?,
        allow_locked: z.allow_locked,
    })
}

fn zone_spec_json(z: &zones::ZoneSpec) -> serde_json::Value {
    let (islands, below) = match z.islands {
        zones::Islands::Remove => ("remove", None),
        zones::Islands::Keep => ("keep", None),
        zones::Islands::BelowArea(a) => ("below_area", Some(a)),
    };
    serde_json::json!({
        "name": z.name, "net": z.net, "layers": z.layers,
        "outline": z.outline.iter().map(|p| pt(*p)).collect::<Vec<_>>(),
        "clearance": mm(z.clearance.0), "min_width": mm(z.min_width.0), "pad_connection": z.connection.name(),
        "thermal_gap": mm(z.thermal_gap.0), "spoke_width": mm(z.spoke_width.0), "priority": z.priority,
        "islands": islands, "islands_below_mm2": below,
    })
}

/// The thermal spokes each pad has to the pours it meets, on the board as it is filled.
async fn thermal_spokes(board: &BoardSession) -> Result<(Vec<spokes::PadSpokes>, spokes::SpokeReport), ToolError> {
    let mut data = board.read().await?;
    board.read_pad_outlines(&mut data).await?;
    let detail = board.read_detail().await?;
    let pours = board.pours().await?;
    let fills = board.zone_fills().await?;
    let least = board.read_rules().await?.min_spokes.unwrap_or(0) as usize;
    Ok(spokes::count_spokes(&data, &detail, &pours, &fills, least))
}

/// What to know about the 3D model files a plan names: one that is not there, or that is found on
/// this computer only.
fn model_file_warnings(plan: &BoardEditPlan, project: Option<&Path>) -> Vec<String> {
    let mut out = Vec::new();
    for op in &plan.operations {
        let BoardOp::EditModels {
            reference, from, to, ..
        } = op
        else {
            continue;
        };
        for m in to.iter().filter(|m| !from.iter().any(|f| f.file == m.file)) {
            let file = match (m.file.strip_prefix("${KIPRJMOD}"), project) {
                (Some(rest), Some(dir)) => dir.join(rest.trim_start_matches(['/', '\\'])),
                // Another variable, which KiCad resolves.
                _ if m.file.starts_with("${") => continue,
                _ => PathBuf::from(&m.file),
            };
            if !file.is_absolute() {
                out.push(format!(
                    "{reference}: {} is a relative path; start it with ${{KIPRJMOD}}/ for a file in the project",
                    m.file
                ));
            } else if !file.is_file() {
                out.push(format!("{reference}: the 3D model {} is not there", file.display()));
            } else if !m.file.starts_with("${") {
                out.push(format!(
                    "{reference}: {} is found on this computer only; copy it into the project and name it from ${{KIPRJMOD}}/",
                    m.file
                ));
            }
        }
    }
    out
}

/// The board with KiCad's exact pad outlines, and what the clearance checks use for pads. A KiCad
/// that cannot give the outlines leaves the pads' boxes.
async fn read_for_routing(board: &BoardSession) -> Result<(Board, String), ToolError> {
    let mut data = board.read().await?;
    let shapes = match board.read_pad_outlines(&mut data).await {
        Ok(n) => format!("exact outlines from KiCad ({n} pads)"),
        Err(e) => format!(
            "boxes around the pads: KiCad gave no exact outlines ({}), so a route past a rounded or turned pad may be refused although it is legal",
            e.message
        ),
    };
    Ok((data, shapes))
}

fn route_request(i: usize, r: &RouteArg) -> Result<routing::RouteRequest, ToolError> {
    let points = r
        .points
        .iter()
        .map(|p| {
            let at = match (&p.pad, p.x_mm, p.y_mm) {
                (Some(pad), None, None) => {
                    let (reference, number) = pad
                        .split_once('.')
                        .ok_or_else(|| bad_arg(format!("route {}: a pad is REF.PAD, like U1.2, not {pad}", i + 1)))?;
                    routing::RouteEnd::Pad {
                        reference: reference.to_owned(),
                        number: number.to_owned(),
                    }
                }
                (None, Some(x), Some(y)) => routing::RouteEnd::At(point_arg(x, y)?),
                _ => {
                    return Err(bad_arg(format!(
                        "route {}: each point is a pad or x_mm and y_mm",
                        i + 1
                    )))
                }
            };
            Ok(routing::RoutePoint {
                at,
                layer: p.layer.clone(),
                plane: p.to_plane.clone(),
            })
        })
        .collect::<Result<Vec<_>, ToolError>>()?;
    Ok(routing::RouteRequest {
        net: r.net.clone(),
        points,
        layer: r.layer.clone(),
        width: r.width_mm.map(|w| nm_arg("width_mm", w)).transpose()?,
        locked: r.locked,
        via_diameter: r.via_diameter_mm.map(|d| nm_arg("via_diameter_mm", d)).transpose()?,
        via_drill: r.via_drill_mm.map(|d| nm_arg("via_drill_mm", d)).transpose()?,
    })
}

fn bad_arg(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, message)
}

fn nm_arg(name: &str, mm: f64) -> Result<kicad_domain::Nm, ToolError> {
    if !mm.is_finite() || mm.abs() > 2000.0 {
        return Err(bad_arg(format!("{name} must be a number of mm up to 2000")));
    }
    Ok(kicad_domain::Nm((mm * 1e6).round() as i64))
}

fn point_arg(x_mm: f64, y_mm: f64) -> Result<Point, ToolError> {
    Ok(Point::new(nm_arg("x_mm", x_mm)?, nm_arg("y_mm", y_mm)?))
}

fn refuse_unless_live(board: &BoardSession) -> Result<(), ToolError> {
    if board.is_live() {
        Ok(())
    } else {
        Err(ToolError::new(
            ErrorCode::FeatureUnavailable,
            "editing a board needs a live KiCad 11 session; open it with provider headless or gui (a file session only reads)",
        ))
    }
}

fn move_request(m: &MoveArg) -> Result<MoveRequest, ToolError> {
    let pair = |x: Option<f64>, y: Option<f64>, what: &str| match (x, y) {
        (Some(x), Some(y)) => point_arg(x, y).map(Some),
        (None, None) => Ok(None),
        _ => Err(bad_arg(format!("{}: give both {what}", m.reference))),
    };
    let angle = |a: Option<f64>| match a {
        Some(d) if !d.is_finite() || d.abs() > 3600.0 => Err(bad_arg(format!("{}: a turn is in degrees", m.reference))),
        other => Ok(other),
    };
    Ok(MoveRequest {
        reference: m.reference.clone(),
        at: pair(m.x_mm, m.y_mm, "x_mm and y_mm")?,
        offset: pair(m.dx_mm, m.dy_mm, "dx_mm and dy_mm")?,
        rotation_deg: angle(m.rotation_deg)?,
        rotate_by_deg: angle(m.rotate_by_deg)?,
        back: match m.side.as_deref() {
            None => None,
            Some("front") => Some(false),
            Some("back") => Some(true),
            Some(other) => return Err(bad_arg(format!("{}: side is front or back, not {other}", m.reference))),
        },
        lock: m.lock,
        allow_locked: m.allow_locked,
    })
}

fn footprint_edit_request(arg: &FootprintEditArg) -> Result<footprint_edit::FootprintEditRequest, ToolError> {
    let who = |what: &str| format!("{}: {what}", arg.reference);
    let pair = |x: Option<f64>, y: Option<f64>, what: &str| match (x, y) {
        (Some(x), Some(y)) => point_arg(x, y).map(Some),
        (None, None) => Ok(None),
        _ => Err(bad_arg(who(&format!("give both {what}")))),
    };
    let size = |w: Option<f64>, h: Option<f64>, name: &str| match (w, h) {
        (Some(w), Some(h)) => {
            if !(0.05..=50.0).contains(&w) || !(0.05..=50.0).contains(&h) {
                return Err(bad_arg(who(&format!("{name} is 0.05 to 50 mm"))));
            }
            Ok(Some((nm_arg(name, w)?, nm_arg(name, h)?)))
        }
        (None, None) => Ok(None),
        _ => Err(bad_arg(who("give width_mm and height_mm together"))),
    };
    let mut pads = Vec::new();
    for p in &arg.pads {
        let drill = match (p.drill_mm, p.drill_height_mm) {
            (None, None) => None,
            (None, Some(_)) => return Err(bad_arg(who("drill_height_mm needs drill_mm"))),
            (Some(w), h) => size(Some(w), Some(h.unwrap_or(w)), "drill_mm")?,
        };
        pads.push(footprint_edit::PadEdit {
            number: p.number.clone(),
            drill,
            size: size(p.width_mm, p.height_mm, "width_mm and height_mm")?,
            zone_connection: p.zone_connection.clone(),
            spoke_angle_deg: p.spoke_angle_deg,
        });
    }
    let mut texts = Vec::new();
    for t in &arg.texts {
        let angle = match t.angle_deg {
            Some(d) if !d.is_finite() || d.abs() > 3600.0 => {
                return Err(bad_arg(who("angle_deg is a turn in degrees")))
            }
            other => other,
        };
        texts.push(footprint_edit::TextEdit {
            field: t.field.clone(),
            layer: t.layer.clone(),
            height: t.height_mm.map(|v| nm_arg("height_mm", v)).transpose()?,
            thickness: t.thickness_mm.map(|v| nm_arg("thickness_mm", v)).transpose()?,
            at: pair(t.x_mm, t.y_mm, "x_mm and y_mm")?,
            offset: match (t.dx_mm, t.dy_mm) {
                (None, None) => None,
                (dx, dy) => Some(point_arg(dx.unwrap_or(0.0), dy.unwrap_or(0.0))?),
            },
            angle_deg: angle,
            visible: t.visible,
        });
    }
    Ok(footprint_edit::FootprintEditRequest {
        reference: arg.reference.clone(),
        pads,
        texts,
        models: arg
            .models
            .iter()
            .map(|m| footprint_edit::ModelEdit {
                action: match m.action {
                    ModelActionArg::Set => footprint_edit::ModelAction::Set,
                    ModelActionArg::Add => footprint_edit::ModelAction::Add,
                    ModelActionArg::Remove => footprint_edit::ModelAction::Remove,
                },
                index: m.index,
                file: m.file.clone(),
                offset_mm: m.offset_mm,
                rotation_deg: m.rotation_deg,
                scale: m.scale,
                visible: m.visible,
            })
            .collect(),
        allow_locked: arg.allow_locked,
    })
}

/// A PNG's width and height, from its header.
fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return None;
    }
    let be = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    Some((be(16), be(20)))
}

fn placement_json(p: &board_edit::Placement) -> serde_json::Value {
    serde_json::json!({ "at": pt(p.at), "rotation_deg": round2(p.rotation_deg), "side": if p.back { "back" } else { "front" } })
}

fn op_json(op: &BoardOp) -> serde_json::Value {
    match op {
        BoardOp::RemoveEdge { id, kind } => {
            serde_json::json!({ "op": "remove_outline_drawing", "id": id, "kind": kind })
        }
        BoardOp::AddOutline {
            rect: r,
            corner_radius,
            line_width,
        } => serde_json::json!({
            "op": "add_outline", "outline": rect(*r), "corner_radius": mm(corner_radius.0), "line_width": mm(line_width.0),
            "layer": "Edge.Cuts",
        }),
        BoardOp::PlaceFootprint {
            reference, lib_id, at, ..
        } => {
            serde_json::json!({ "op": "place_footprint", "reference": reference, "footprint": lib_id, "at": pt(*at) })
        }
        BoardOp::AddTrack {
            net,
            start,
            end,
            width,
            layer,
            locked,
        } => serde_json::json!({
            "op": "add_track", "net": net, "from": pt(*start), "to": pt(*end), "width": mm(width.0), "layer": layer,
            "locked": locked,
        }),
        BoardOp::AddVia {
            net,
            at,
            diameter,
            drill,
            locked,
        } => serde_json::json!({
            "op": "add_via", "net": net, "at": pt(*at), "diameter": mm(diameter.0), "drill": mm(drill.0),
            "locked": locked,
        }),
        BoardOp::RemoveTrack {
            id,
            net,
            layer,
            start,
            end,
        } => serde_json::json!({
            "op": "remove_track", "id": id, "net": net, "layer": layer, "from": pt(*start), "to": pt(*end),
        }),
        BoardOp::SetTrackWidth {
            id,
            net,
            layer,
            from,
            to,
        } => serde_json::json!({
            "op": "set_track_width", "id": id, "net": net, "layer": layer, "from": mm(from.0), "to": mm(to.0),
        }),
        BoardOp::SetLocked { id, item, net, locked } => serde_json::json!({
            "op": if *locked { "lock" } else { "unlock" }, "item": item, "id": id, "net": net,
        }),
        BoardOp::AddZone(z) => serde_json::json!({
            "op": "add_zone", "name": z.name, "net": z.net, "layers": z.layers,
            "outline": z.outline.iter().map(|p| pt(*p)).collect::<Vec<_>>(),
            "clearance": mm(z.clearance.0), "min_width": mm(z.min_width.0), "pad_connection": z.connection,
            "thermal_gap": mm(z.thermal_gap.0), "spoke_width": mm(z.spoke_width.0), "priority": z.priority,
        }),
        BoardOp::EditZone(c) => serde_json::json!({
            "op": "edit_zone", "id": c.id, "zone": c.from.name,
            "changes": zone_edit::differences(&c.from, &c.to).into_iter()
                .map(|(what, from, to)| serde_json::json!({ "what": what, "from": from, "to": to })).collect::<Vec<_>>(),
            "after": zone_spec_json(&c.to),
        }),
        BoardOp::EditModels {
            reference, from, to, ..
        } => serde_json::json!({ "op": "edit_models", "reference": reference, "from": from, "to": to }),
        BoardOp::RemoveZone { id, name } => serde_json::json!({ "op": "remove_zone", "id": id, "name": name }),
        BoardOp::RemoveVia { id, net, at } => {
            serde_json::json!({ "op": "remove_via", "id": id, "net": net, "at": pt(*at) })
        }
        BoardOp::SetAttributes {
            reference, from, to, ..
        } => serde_json::json!({ "op": "set_attributes", "reference": reference, "from": from, "to": to }),
        BoardOp::EditPad {
            reference,
            number,
            count,
            from,
            set,
            ..
        } => {
            let values = |v: &footprint_edit::PadValues| {
                serde_json::json!({
                    "drill": v.drill.map(|(w, h)| if w == h {
                        serde_json::json!(mm(w.0))
                    } else {
                        serde_json::json!({ "width": mm(w.0), "height": mm(h.0) })
                    }),
                    "copper": v.size.map(|(w, h)| serde_json::json!({ "width": mm(w.0), "height": mm(h.0) })),
                    "zone_connection": v.zone_connection,
                    "spoke_angle_deg": v.spoke_angle_deg,
                })
            };
            serde_json::json!({
                "op": "edit_pad", "reference": reference, "pad": number, "pads_with_number": count,
                "from": values(from), "set": values(set),
            })
        }
        BoardOp::EditText {
            reference,
            field,
            from,
            to,
            ..
        } => {
            let values = |v: &footprint_edit::TextValues| {
                serde_json::json!({
                    "layer": v.layer, "height": mm(v.height.0), "thickness": mm(v.thickness.0), "at": pt(v.at),
                    "angle_deg": round2(v.angle_deg), "visible": v.visible,
                })
            };
            serde_json::json!({
                "op": "edit_text", "reference": reference, "field": field.to_lowercase(),
                "from": values(from), "to": values(to),
            })
        }
        BoardOp::UpdateFootprint {
            reference,
            from_lib,
            to_lib,
            back,
            library_differs,
            pads,
            changes,
            ..
        } => serde_json::json!({
            "op": "update_footprint", "reference": reference, "from": from_lib, "to": to_lib,
            "side": if *back { "back" } else { "front" },
            "library_differs": library_differs,
            "pads": {
                "unchanged": changes.unchanged, "changed": changes.changed, "added": changes.added,
                "removed": changes.removed,
                "nets": pads.iter().map(|p| serde_json::json!({ "pad": p.number, "net": p.net })).collect::<Vec<_>>(),
            },
        }),
        BoardOp::AddText {
            text,
            layer,
            at,
            height,
            thickness,
            angle_deg,
            mirrored,
            knockout,
            ink,
        } => serde_json::json!({
            "op": "add_text", "text": text, "layer": layer, "at": pt(*at), "height": mm(height.0),
            "thickness": mm(thickness.0), "angle_deg": round2(*angle_deg), "mirrored": mirrored,
            "knockout": knockout, "ink": rect(*ink),
        }),
        BoardOp::RemoveText { id, text, layer } => {
            serde_json::json!({ "op": "remove_text", "id": id, "text": text, "layer": layer })
        }
        BoardOp::MoveFootprint {
            reference,
            from,
            to,
            locked,
            ..
        } => serde_json::json!({
            "op": "move_footprint", "reference": reference, "from": placement_json(from), "to": placement_json(to),
            "locked": locked,
        }),
    }
}

impl KicadAiServer {
    /// What to tell the assistant about routing what is left: the autorouter when it is set up, how
    /// to set it up when it is not.
    fn autoroute_hint(&self) -> String {
        if self.state.options.freerouting.is_some() {
            "pcb_route_plan places the tracks you specify (power, short links); pcb_autoroute_plan routes the rest              with Freerouting, which is configured"
                .to_owned()
        } else {
            "pcb_route_plan places the tracks you specify (power, short links); pcb_autoroute_plan routes the rest              but needs Freerouting, which is not configured: install.ps1 -FreeroutingOnly sets it up (see the              README), then restart the server"
                .to_owned()
        }
    }

    /// A DRC result with a hint added when connections are left unrouted.
    fn hinted(&self, mut drc: serde_json::Value) -> serde_json::Value {
        if drc["unrouted"].as_u64().unwrap_or(0) > 0 {
            drc["hint"] = serde_json::json!(self.autoroute_hint());
        }
        drc
    }

    /// Keeps an outline or move plan for pcb_apply_plan and shows it.
    async fn store_edit_plan(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        plan: BoardEditPlan,
        fp: String,
    ) -> CallToolResult {
        self.store_edit_plan_with(cid, board, plan, fp, None).await
    }

    /// As `store_edit_plan`, with a placement's measured result shown as `measured`.
    async fn store_edit_plan_with(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        plan: BoardEditPlan,
        fp: String,
        measured: Option<serde_json::Value>,
    ) -> CallToolResult {
        let extras = measured.map(|m| serde_json::json!({ "measured": m }));
        self.store_edit_plan_extras(cid, board, plan, fp, extras).await
    }

    /// As `store_edit_plan`, with more fields (an object) added to what the user is shown.
    async fn store_edit_plan_extras(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        plan: BoardEditPlan,
        fp: String,
        extras: Option<serde_json::Value>,
    ) -> CallToolResult {
        let plan_id = self.next_pcb_plan_id();
        let mut body = serde_json::json!({
            "plan_id": plan_id,
            "kind": plan.kind,
            "can_apply": true,
            "operations": plan.operations.iter().map(op_json).collect::<Vec<_>>(),
            "before": plan.before,
            "after": plan.after,
            "warnings": plan.warnings,
            "units": "mm; x grows right, y grows down; turns counter-clockwise on screen",
            "note": "Nothing has changed. Apply with pcb_apply_plan after the user confirms, then pcb_save.",
        });
        if let Some(serde_json::Value::Object(extra)) = extras {
            for (k, v) in extra {
                body[k] = v;
            }
        }
        let warnings = plan.warnings.clone();
        self.state.pending_updates.lock().await.insert(
            plan_id,
            PendingUpdate {
                session_id: board.id().to_owned(),
                fingerprint: fp,
                applied_with: None,
                work: PendingWork::Edit(Box::new(plan)),
            },
        );
        envelope::ok(cid, body, board_provenance(board), warnings)
    }

    /// Applies an outline or move plan, reads the board back, and compares it with the plan.
    async fn apply_board_edit(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        args: &PcbApplyArgs,
        fp: &str,
        plan: &BoardEditPlan,
    ) -> CallToolResult {
        let result = async {
            let before = board.read().await?;
            if fingerprint(&before) != fp {
                return Err(ToolError::new(
                    ErrorCode::StalePlan,
                    "the board changed since the plan was made; make a new plan",
                ));
            }
            let snapshot = board.snapshot().await?;
            let pours = if plan.kind == "zone_edit" {
                board.pours().await?
            } else {
                Vec::new()
            };
            let judged_by_drc = judged_by_drc(plan.kind);
            let drc_before = if judged_by_drc {
                self.run_drc(cid, board, false, true).await.ok()
            } else {
                None
            };
            let report = board.apply_edit(plan).await?;
            let drc_after = if judged_by_drc {
                self.run_drc(cid, board, false, true).await.ok()
            } else {
                None
            };
            let mut after = board.read().await?;
            let libs = self.footprint_libraries_in(board.document_path().parent()).await;
            fill_courtyards(&mut after, &libs);
            Ok::<_, ToolError>((before, snapshot, pours, report, after, drc_before, drc_after))
        }
        .await;
        let (before, snapshot, pours, report, after, drc_before, drc_after) = match result {
            Ok(r) => r,
            Err(e) => return envelope::error(cid, &e),
        };
        if let Some(p) = self.state.pending_updates.lock().await.get_mut(&args.plan_id) {
            p.applied_with = Some(args.idempotency_key.clone());
        }
        let mut problems = board_edit::verify_edit(plan, &after);
        problems.extend(board_edit::unplanned_flag_changes(&before, &after, &|f, was| {
            board_edit::planned_flags(&plan.operations, f, was)
        }));
        if plan.kind == "zone_edit" {
            match board.pours().await {
                Ok(now) => problems.extend(zone_edit::verify(&plan.operations, &pours, &now)),
                Err(e) => problems.push(format!("the pours could not be read back: {}", e.message)),
            }
        }
        if plan.kind == "footprint_update" {
            problems.extend(footprint_update::verify(&plan.operations, &before, &after));
        }
        if matches!(plan.kind, "footprint" | "silk_tidy" | "silk_text" | "zone") {
            match board.read_detail().await {
                Ok(detail) => {
                    problems.extend(footprint_edit::verify(&plan.operations, &detail));
                    problems.extend(silkscreen::verify_text(&plan.operations, &detail));
                }
                Err(e) => problems.push(format!(
                    "the footprints' pads and text could not be read back: {}",
                    e.message
                )),
            }
        }
        let drc = match (&drc_before, &drc_after) {
            (Some(b), Some(a)) => {
                problems.extend(drc_worse(b, a));
                let mut cmp = drc_comparison(b, a);
                cmp["after"] = self.hinted(drc_json_view(
                    a,
                    &DrcView {
                        summary_only: true,
                        ..DrcView::default()
                    },
                ));
                Some(cmp)
            }
            _ if judged_by_drc(plan.kind) => {
                problems.push("DRC could not be run before and after; check with pcb_run_drc".to_owned());
                None
            }
            _ => None,
        };
        let verified = problems.is_empty();
        let undo = match board.provider() {
            Provider::Gui => "one undo step in the PCB editor (Ctrl+Z)",
            _ => "not saved yet; pcb_save writes it, closing with discard_unsaved drops it",
        };
        let mut body = serde_json::json!({
            "applied": true,
            "verified": verified,
            "kind": plan.kind,
            "report": report,
            "measured_after": board_edit::measure(&after),
            "drc": drc,
            "problems": problems,
            "undo": undo,
            "next": "Check with pcb_review or pcb_render, then save with pcb_save.",
        });
        if report.refilled {
            // What each pour filled, and the islands among the pieces (Phase 15.5).
            if let Ok(fills) = board.zone_fills().await {
                let fill = zones::fill_report(&after, &fills);
                let islands: usize = fill.iter().map(|f| f.islands.len()).sum();
                body["fills"] = serde_json::json!({ "islands": islands, "pours": fill });
            }
            // The thermal spokes each pad got (Phase 26).
            if let Ok((_, spokes)) = thermal_spokes(board).await {
                body["thermal_spokes"] = serde_json::json!(spokes);
            }
        }
        if plan.kind.starts_with("silk") {
            // What the silkscreen runs into now, measured again.
            if let (Ok(detail), Ok(ink)) = (board.read_detail().await, board.measure_texts().await) {
                let left: Vec<_> = silkscreen::findings(&after, &silkscreen::silk_texts(&detail, &ink))
                    .into_iter()
                    .filter(|f| f.any())
                    .collect();
                body["silkscreen_after"] = serde_json::json!({ "problems": left.len(), "findings": left });
            }
        }
        if verified {
            return envelope::ok(cid, body, board_provenance(board), plan.warnings.clone());
        }
        self.finish_unverified(cid, board, args, &snapshot, &before, &mut body)
            .await
    }

    /// A change that failed its checks: rolled back (unless the caller keeps it), and the board
    /// read again to confirm it is as it was.
    async fn finish_unverified(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        args: &PcbApplyArgs,
        snapshot: &kicad_session::BoardSnapshot,
        before: &Board,
        body: &mut serde_json::Value,
    ) -> CallToolResult {
        use kicad_domain::ResultState;
        if args.keep_if_unverified {
            return envelope::ok_with_state(
                cid,
                ResultState::Partial,
                body.clone(),
                board_provenance(board),
                vec!["applied and kept, but it failed its checks; see problems".to_owned()],
            );
        }
        let rollback = match board.restore(snapshot).await {
            Ok(report) => {
                let restored = board.read().await.is_ok_and(|now| same_board(&now, before));
                serde_json::json!({ "rolled_back": true, "restored": restored, "restore": report })
            }
            Err(e) => serde_json::json!({ "rolled_back": false, "restored": false, "error": e.message }),
        };
        let restored = rollback["restored"] == true;
        body["applied"] = serde_json::json!(!restored);
        body["rollback"] = rollback;
        body["undo"] = serde_json::json!(if restored {
            "nothing to undo: the change was rolled back"
        } else {
            "the rollback did not complete; read the board (pcb_list_footprints, pcb_list_tracks) and undo in KiCad"
        });
        envelope::ok_with_state(
            cid,
            if restored {
                ResultState::Rejected
            } else {
                ResultState::Unknown
            },
            body.clone(),
            board_provenance(board),
            vec![if restored {
                "the change failed its checks and was rolled back; the board is as it was (see problems)".to_owned()
            } else {
                "the change failed its checks and the rollback did not complete; see rollback".to_owned()
            }],
        )
    }
}

impl KicadAiServer {
    /// Each net's diff pair width and gap: from KiCad in a live session, from the project's net
    /// classes (assignments, then patterns, then Default) in a file session.
    async fn pair_classes(
        &self,
        board: &Arc<BoardSession>,
        nets: &[String],
    ) -> Result<Box<dyn Fn(&str) -> (kicad_domain::Nm, kicad_domain::Nm) + Send + Sync>, ToolError> {
        if board.is_live() {
            let rules = board.routing_rules(nets).await?;
            return Ok(Box::new(move |net: &str| {
                let r = rules.of(net);
                (r.diff_pair_width, r.diff_pair_gap)
            }));
        }
        let state = board.read_rules().await?;
        let defaults = kicad_domain::routing::NetRules::default();
        Ok(Box::new(move |net: &str| {
            use kicad_domain::rules::ClassField;
            let class = kicad_domain::rules::class_of(&state, net).unwrap_or_else(|| "Default".to_owned());
            let value = |f: ClassField, d: kicad_domain::Nm| {
                state
                    .class(&class)
                    .and_then(|c| c.values.get(&f).copied())
                    .or_else(|| state.class("Default").and_then(|c| c.values.get(&f).copied()))
                    .unwrap_or(d)
            };
            (
                value(ClassField::DiffPairWidth, defaults.diff_pair_width),
                value(ClassField::DiffPairGap, defaults.diff_pair_gap),
            )
        }))
    }
}

/// Whether an edit is judged by DRC before and after. A move the user asked for by name is not: its
/// plan already shows the overlaps it makes. Attributes change no copper.
pub(super) fn judged_by_drc(kind: &str) -> bool {
    !matches!(kind, "move" | "attributes")
}

/// DRC error types that have more violations after a change than before.
fn drc_worse(before: &kicad_cli_runner::pcb::DrcReport, after: &kicad_cli_runner::pcb::DrcReport) -> Vec<String> {
    let count = |r: &kicad_cli_runner::pcb::DrcReport| {
        let mut m: BTreeMap<String, usize> = BTreeMap::new();
        for v in r.violations.iter().filter(|v| v.severity == "error") {
            *m.entry(v.kind.clone()).or_default() += 1;
        }
        m
    };
    let (b, a) = (count(before), count(after));
    a.iter()
        .filter(|(k, n)| **n > b.get(*k).copied().unwrap_or(0))
        .map(|(k, n)| {
            format!(
                "DRC: {} more '{k}' error(s) than before ({n} now)",
                n - b.get(k).copied().unwrap_or(0)
            )
        })
        .collect()
}

impl KicadAiServer {
    /// Imports a routed session, reads the board back, and checks it with DRC before and after.
    async fn apply_autoroute(
        &self,
        cid: &str,
        board: &Arc<BoardSession>,
        args: &PcbApplyArgs,
        fp: &str,
        session: PendingSession,
    ) -> CallToolResult {
        let PendingSession { ses, dir, nets, area } = session;
        let result = async {
            let before = board.read().await?;
            if fingerprint(&before) != fp {
                return Err(ToolError::new(
                    ErrorCode::StalePlan,
                    "the board changed since the plan was made; make a new plan",
                ));
            }
            let snapshot = board.snapshot().await?;
            let drc_before = self.run_drc(cid, board, false, true).await.ok();
            let imported = match &area {
                Some((_, edit)) => {
                    let made = board.apply_edit(edit).await?;
                    (0, serde_json::json!(made))
                }
                None => {
                    let r = board.import_session(&ses).await?;
                    (r.skipped, serde_json::json!(r.report))
                }
            };
            // Vias the router left that join fewer than two layers carry nothing: remove them.
            let mut after = board.read().await?;
            let mut cleanup = (0usize, Vec::new());
            if let Some((_, edit)) = &area {
                cleanup.1.extend(board_edit::verify_edit(edit, &after));
            }
            let loose: Vec<String> = board_edit::dangling_vias(&after)
                .iter()
                .filter(|v| area.as_ref().is_none_or(|(a, _)| !v.locked && a.contains(v.at)))
                .map(|v| v.id.clone())
                .collect();
            if !loose.is_empty() {
                let removal = board_edit::plan_remove_vias(&after, &loose)?;
                match board.apply_edit(&removal).await {
                    Ok(_) => {
                        after = board.read().await?;
                        cleanup = (loose.len(), board_edit::verify_edit(&removal, &after));
                    }
                    Err(e) => cleanup.1.push(format!(
                        "removing {} dangling via(s) failed: {}",
                        loose.len(),
                        e.message
                    )),
                }
            }
            let mut drc_after = self.run_drc(cid, board, false, true).await.ok();
            // A few of the router's tracks can break a rule (one stopped by its time limit has not
            // finished repairing them): their runs are taken out rather than the whole session.
            let mut taken_out: Vec<serde_json::Value> = Vec::new();
            for _ in 0..REPAIR_ROUNDS {
                let (Some(b), Some(a)) = (&drc_before, &drc_after) else {
                    break;
                };
                let bad = runs_that_break_rules(&before, &after, b, a);
                if bad.is_empty() || taken_out.len() + bad.len() > MAX_RUNS_TAKEN_OUT {
                    break;
                }
                let select = track_edit::Selector {
                    ids: bad.iter().flat_map(|r| r.ids.iter().cloned()).collect(),
                    tracks: true,
                    vias: true,
                    ..Default::default()
                };
                let (removal, _) = track_edit::plan_track_edit(
                    &after,
                    &select,
                    Some(track_edit::Action::Delete),
                    track_edit::Cleanup::default(),
                )?;
                if let Err(e) = board.apply_edit(&removal).await {
                    cleanup
                        .1
                        .push(format!("removing the tracks that break a rule failed: {}", e.message));
                    break;
                }
                after = board.read().await?;
                cleanup.1.extend(board_edit::verify_edit(&removal, &after));
                taken_out.extend(
                    bad.into_iter()
                        .map(|r| serde_json::json!({ "net": r.net, "items": r.ids.len(), "because": r.because })),
                );
                drc_after = self.run_drc(cid, board, false, true).await.ok();
            }
            Ok::<_, ToolError>((
                before, snapshot, imported, after, drc_before, drc_after, cleanup, taken_out,
            ))
        }
        .await;
        let (before, snapshot, imported, after, drc_before, drc_after, (vias_removed, cleanup_problems), taken_out) =
            match result {
                Ok(r) => r,
                Err(e) => return envelope::error(cid, &e),
            };
        if let Some(p) = self.state.pending_updates.lock().await.get_mut(&args.plan_id) {
            p.applied_with = Some(args.idempotency_key.clone());
        }
        let _ = std::fs::remove_dir_all(&dir);
        let mut problems = cleanup_problems;
        problems.extend(board_edit::unplanned_flag_changes(&before, &after, &|_, was| was));
        let (skipped, import_report) = imported;
        if skipped > 0 {
            problems.push(format!("KiCad skipped {skipped} item(s) of the session"));
        }
        if let Some((a, _)) = &area {
            problems.extend(kicad_domain::area_route::outside_changes(&before, &after, *a));
            if let (Some(b), Some(n)) = (&drc_before, &drc_after) {
                let (b, n) = (b.unconnected_items.len(), n.unconnected_items.len());
                if n >= b {
                    problems.push(format!("DRC finds {n} connection(s) open and there were {b} before"));
                }
            }
        }
        for f in &after.footprints {
            if let Some(b) = before.footprints.iter().find(|b| b.id == f.id) {
                if b.position != f.position || b.layer != f.layer {
                    problems.push(format!("{} moved during the import", f.reference));
                }
            }
        }
        for net in &nets {
            if area.is_some() {
                break;
            }
            let emptied = taken_out.iter().any(|t| t["net"] == net.as_str());
            if !emptied && !after.tracks.iter().any(|t| &t.net == net) {
                problems.push(format!("net {net} has no track after the import"));
            }
        }
        let drc = match (&drc_before, &drc_after) {
            (Some(b), Some(a)) => {
                problems.extend(drc_worse(b, a));
                let mut cmp = drc_comparison(b, a);
                cmp["after"] = self.hinted(drc_json_view(
                    a,
                    &DrcView {
                        summary_only: true,
                        ..DrcView::default()
                    },
                ));
                Some(cmp)
            }
            _ => {
                problems.push("DRC could not be run before and after; check with pcb_run_drc".to_owned());
                None
            }
        };
        let verified = problems.is_empty();
        let mut body = serde_json::json!({
            "applied": true,
            "verified": verified,
            "kind": if area.is_some() { "autoroute_area" } else { "autoroute" },
            "tracks": after.tracks.len(),
            "vias": after.vias.len(),
            "dangling_vias_removed": vias_removed,
            "runs_taken_out": taken_out,
            "skipped": skipped,
            "report": import_report,
            "drc": drc,
            "problems": problems,
            "undo": match board.provider() {
                Provider::Gui if area.is_some() => "undo steps in the PCB editor (Ctrl+Z)",
                Provider::Gui => "KiCad's own import step in the PCB editor (Ctrl+Z)",
                _ => "not saved yet; pcb_save writes it, closing with discard_unsaved drops it",
            },
            "next": "Check with pcb_review or pcb_render, then save with pcb_save.",
        });
        if verified {
            let mut warnings = Vec::new();
            if !taken_out.is_empty() {
                warnings.push(format!(
                    "{} run(s) of the router broke a design rule and were taken out again (runs_taken_out); \
                     their connections are open: route them with another pcb_autoroute_plan or pcb_route_plan",
                    taken_out.len()
                ));
            }
            return envelope::ok(cid, body, board_provenance(board), warnings);
        }
        self.finish_unverified(cid, board, args, &snapshot, &before, &mut body)
            .await
    }
}

/// How often the router's rule-breaking runs are looked for and taken out after an import, and how
/// many may go: with more than this the session is not worth keeping and is rolled back.
const REPAIR_ROUNDS: usize = 3;
const MAX_RUNS_TAKEN_OUT: usize = 30;

/// A run of tracks and vias that breaks a design rule.
struct BadRun {
    net: String,
    ids: Vec<String>,
    because: String,
}

/// How far from a pad's copper a track can still be what keeps the pour's spokes off it.
const SPOKE_REACH_NM: f64 = 1_500_000.0;

/// The nearest track or via of another net that the import added beside the pad a `starved_thermal`
/// error names, on the layer it names, and its net.
fn nearest_to_starved_pad(
    after: &Board,
    v: &kicad_cli_runner::pcb::DrcViolation,
    added: &impl Fn(&str) -> Option<String>,
) -> Option<(String, String)> {
    let pad = after
        .footprints
        .iter()
        .flat_map(|f| &f.pads)
        .find(|p| !p.id.is_empty() && v.items.iter().any(|i| i.uuid == p.id))?;
    let layer = v
        .description
        .split("(layer ")
        .nth(1)
        .and_then(|t| t.split(';').next())
        .filter(|l| after.copper_layers.iter().any(|c| c == l));
    let half = pad.size.map_or(0.0, |(w, h)| w.0.max(h.0) as f64 / 2.0);
    let tracks = after
        .tracks
        .iter()
        .filter(|t| t.net != pad.net && layer.is_none_or(|l| t.layer == l))
        .map(|t| {
            let d = kicad_domain::routing::point_seg(pad.at, t.start, t.end);
            (d - t.width.0 as f64 / 2.0, &t.id)
        });
    let vias = after.vias.iter().filter(|o| o.net != pad.net).map(|o| {
        let d = kicad_domain::routing::point_seg(pad.at, o.at, o.at);
        (d - o.diameter.0 as f64 / 2.0, &o.id)
    });
    tracks
        .chain(vias)
        .filter(|(d, _)| d - half <= SPOKE_REACH_NM)
        .filter_map(|(d, id)| Some((d, id.clone(), added(id)?)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, id, net)| (id, net))
}

/// The runs an import added that DRC has errors about, for the kinds of error it has more of than
/// before. Of the tracks and vias an error names, the last that was not there before goes. A starved
/// thermal names the pad only, so the nearest one beside the pad goes. Any other error that names
/// none is left for the caller to judge.
fn runs_that_break_rules(
    before: &Board,
    after: &Board,
    drc_before: &kicad_cli_runner::pcb::DrcReport,
    drc_after: &kicad_cli_runner::pcb::DrcReport,
) -> Vec<BadRun> {
    let errors = |r: &kicad_cli_runner::pcb::DrcReport, kind: &str| {
        r.violations
            .iter()
            .filter(|v| v.severity == "error" && v.kind == kind)
            .count()
    };
    let same = |a: Point, b: Point| (a.x.0 - b.x.0).abs() <= 1_000 && (a.y.0 - b.y.0).abs() <= 1_000;
    // The net of an unlocked track or via that the import added.
    let added = |id: &str| -> Option<String> {
        if let Some(t) = after.tracks.iter().find(|t| t.id == id && !t.locked) {
            let old = before.tracks.iter().any(|o| {
                o.net == t.net
                    && o.layer == t.layer
                    && ((same(o.start, t.start) && same(o.end, t.end))
                        || (same(o.start, t.end) && same(o.end, t.start)))
            });
            return (!old).then(|| t.net.clone());
        }
        let v = after.vias.iter().find(|v| v.id == id && !v.locked)?;
        let old = before.vias.iter().any(|o| o.net == v.net && same(o.at, v.at));
        (!old).then(|| v.net.clone())
    };
    let mut out: Vec<BadRun> = Vec::new();
    for v in drc_after.violations.iter().filter(|v| v.severity == "error") {
        if errors(drc_after, &v.kind) <= errors(drc_before, &v.kind)
            || v.items.iter().any(|i| out.iter().any(|r| r.ids.contains(&i.uuid)))
        {
            continue;
        }
        let named = v
            .items
            .iter()
            .rev()
            .find_map(|i| Some((i.uuid.clone(), added(&i.uuid)?)));
        let beside = || {
            (v.kind == "starved_thermal")
                .then(|| nearest_to_starved_pad(after, v, &added))
                .flatten()
        };
        if let Some((id, net)) = named.or_else(beside) {
            if out.iter().any(|r| r.ids.contains(&id)) {
                continue;
            }
            let mut ids = kicad_domain::net_tracks::run_of(after, &id);
            ids.retain(|id| added(id).is_some());
            out.push(BadRun {
                net,
                ids,
                because: v.description.clone(),
            });
        }
    }
    out
}

/// The same board by content: every footprint's place, turn, side, lock, and pads, and the
/// tracks, vias, zones, and outline (items recreated by a rollback get new ids).
fn same_board(a: &Board, b: &Board) -> bool {
    let fps = |x: &Board| {
        let mut v: Vec<String> = x
            .footprints
            .iter()
            .map(|f| {
                // A back-side footprint can read -0° on one read and 0° on another (seen restoring a
                // footprint replaced from the library, Phase 15.3), so turns are compared normalised.
                let turn = (board_edit::normalize_deg(f.rotation_deg) * 1000.0).round() as i64 % 360_000;
                let pads: Vec<_> = f.pads.iter().map(|p| (&p.number, p.at, &p.net)).collect();
                format!(
                    "{} {} {:?} {} {} {} {:?} {:?}",
                    f.reference,
                    f.lib_id,
                    f.position,
                    turn,
                    f.layer,
                    f.locked,
                    (f.dnp, f.exclude_from_bom, f.exclude_from_pos, f.board_only),
                    pads
                )
            })
            .collect();
        v.sort();
        v
    };
    let tracks = |x: &Board| {
        let mut v: Vec<String> = x
            .tracks
            .iter()
            .map(|t| format!("{:?} {:?} {} {} {}", t.start, t.end, t.width.0, t.layer, t.net))
            .chain(
                x.vias
                    .iter()
                    .map(|v| format!("via {:?} {} {}", v.at, v.diameter.0, v.net)),
            )
            .chain(
                x.zones
                    .iter()
                    .map(|z| format!("zone {} {} {:?}", z.name, z.net, z.layers)),
            )
            .collect();
        v.sort();
        v
    };
    fps(a) == fps(b) && tracks(a) == tracks(b) && a.outline == b.outline && a.edges.len() == b.edges.len()
}

#[cfg(test)]
mod drc_tests {
    use super::*;
    use kicad_cli_runner::pcb::DrcReport;

    fn violation(kind: &str, severity: &str, at: f64) -> String {
        format!(
            r#"{{"type":"{kind}","severity":"{severity}","description":"d","items":[{{"description":"Track [GND]","pos":{{"x":{at},"y":1.0}}}}]}}"#
        )
    }

    fn report(violations: &[String], unrouted: usize) -> DrcReport {
        let unconnected: Vec<String> = (0..unrouted)
            .map(|i| format!(r#"{{"description":"missing","items":[{{"description":"Pad {i}"}}]}}"#))
            .collect();
        DrcReport::parse(&format!(
            r#"{{"kicad_version":"10","violations":[{}],"unconnected_items":[{}]}}"#,
            violations.join(","),
            unconnected.join(",")
        ))
        .unwrap()
    }

    #[test]
    fn a_summary_has_counts_and_no_list() {
        let r = report(
            &[
                violation("clearance", "error", 1.0),
                violation("silk_overlap", "warning", 2.0),
            ],
            3,
        );
        let v = drc_json_view(
            &r,
            &DrcView {
                summary_only: true,
                ..DrcView::default()
            },
        );
        assert_eq!(v["errors"], 1);
        assert_eq!(v["by_type"]["clearance"], 1);
        assert_eq!(v["by_severity"]["warning"]["silk_overlap"], 1);
        assert!(v.get("violations").is_none());
        assert_eq!(v["unrouted"], 3);
    }

    #[test]
    fn the_list_is_narrowed_and_says_what_was_left_out() {
        let many: Vec<String> = (0..5).map(|i| violation("clearance", "error", i as f64)).collect();
        let mut all = many.clone();
        all.push(violation("silk_overlap", "warning", 9.0));
        let r = report(&all, 0);
        let v = drc_json_view(
            &r,
            &DrcView {
                severity: Some("error".into()),
                limit: 2,
                ..DrcView::default()
            },
        );
        assert_eq!(v["violations"].as_array().unwrap().len(), 2);
        assert_eq!(v["violations_matching"], 5);
        assert!(v["violations_note"].as_str().unwrap().contains("2 of 5"));
        assert_eq!(v["by_type"]["silk_overlap"], 1, "the counts stay whole");
        let v = drc_json_view(
            &r,
            &DrcView {
                types: vec!["silk_overlap".into()],
                ..DrcView::default()
            },
        );
        assert_eq!(v["violations"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn only_new_violations_are_listed() {
        let before = report(
            &[
                violation("clearance", "error", 1.0),
                violation("clearance", "error", 2.0),
            ],
            2,
        );
        let after = report(
            &[
                violation("clearance", "error", 1.0),
                violation("clearance", "error", 3.0),
                violation("shorting_items", "error", 4.0),
            ],
            1,
        );
        let cmp = drc_comparison(&before, &after);
        // The one at 3.0 and the short are new; the one at 1.0 was there before; the unrouted
        // connection that is left was there before too.
        assert_eq!(cmp["new_violations_total"], 2, "{cmp}");
        assert_eq!(cmp["unchanged_violations"], 2, "{cmp}");
        assert_eq!(cmp["errors_before"], 2);
        assert_eq!(cmp["errors_after"], 3);
        assert_eq!(cmp["by_type_after"]["shorting_items"], 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kicad_cli_runner::netlist::Netlist;

    fn footprint(reference: &str, lib_id: &str) -> kicad_domain::board::BoardFootprint {
        kicad_domain::board::BoardFootprint {
            id: reference.into(),
            reference: reference.into(),
            value: "10k".into(),
            lib_id: lib_id.into(),
            layer: "F.Cu".into(),
            position: Point::from_mm(0.0, 0.0).unwrap(),
            rotation_deg: 0.0,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads: vec![],
            courtyard: None,
            courtyard_local: None,
        }
    }

    #[test]
    fn only_the_new_run_that_breaks_a_rule_is_taken_out() {
        use kicad_cli_runner::pcb::DrcReport;
        let track = |id: &str, net: &str, y: f64| kicad_domain::board::BoardTrack {
            id: id.into(),
            start: Point::from_mm(0.0, y).unwrap(),
            end: Point::from_mm(5.0, y).unwrap(),
            width: kicad_domain::Nm(200_000),
            layer: "F.Cu".into(),
            net: net.into(),
            locked: false,
        };
        let board = |tracks| Board {
            tracks,
            ..Default::default()
        };
        let before = board(vec![track("old", "A", 1.0)]);
        // The import writes the old track again under a new id, and adds two.
        let after = board(vec![track("a", "A", 1.0), track("b", "B", 1.2), track("c", "C", 9.0)]);
        let report = |violations: serde_json::Value| {
            DrcReport::parse(&serde_json::json!({ "kicad_version": "11", "violations": violations }).to_string())
                .unwrap()
        };
        let error = |kind: &str, ids: &[&str]| {
            serde_json::json!({ "type": kind, "severity": "error", "description": "too close",
                "items": ids.iter().map(|i| serde_json::json!({ "description": "", "uuid": i })).collect::<Vec<_>>() })
        };
        let clean = report(serde_json::json!([]));
        let now = report(serde_json::json!([
            error("clearance", &["b", "a"]),
            error("clearance", &["pad", "b"]),
            error("copper_edge_clearance", &["pad"]),
        ]));
        let bad = runs_that_break_rules(&before, &after, &clean, &now);
        assert_eq!(bad.len(), 1);
        assert_eq!(
            (bad[0].net.as_str(), bad[0].ids.as_slice()),
            ("B", ["b".to_owned()].as_slice())
        );
        // Nothing is touched for errors that were there before.
        assert!(runs_that_break_rules(&before, &after, &now, &now).is_empty());
    }

    #[test]
    fn a_starved_pad_loses_the_new_track_beside_it() {
        use kicad_cli_runner::pcb::DrcReport;
        let track = |id: &str, net: &str, y: f64, layer: &str| kicad_domain::board::BoardTrack {
            id: id.into(),
            start: Point::from_mm(-5.0, y).unwrap(),
            end: Point::from_mm(5.0, y).unwrap(),
            width: kicad_domain::Nm(200_000),
            layer: layer.into(),
            net: net.into(),
            locked: false,
        };
        let mut part = footprint("J8", "L:F");
        part.pads.push(kicad_domain::board::BoardPad {
            id: "pad".into(),
            number: "31".into(),
            net: "GND".into(),
            size: Some((kicad_domain::Nm(1_700_000), kicad_domain::Nm(1_700_000))),
            ..Default::default()
        });
        let board = |tracks| Board {
            footprints: vec![part.clone()],
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            tracks,
            ..Default::default()
        };
        let old = || track("old", "A", 1.2, "F.Cu");
        let before = board(vec![old()]);
        let after = board(vec![
            old(),
            track("g", "GND", 1.0, "F.Cu"),
            track("b", "B", 1.1, "B.Cu"),
            track("near", "C", -1.3, "F.Cu"),
            track("next", "D", -1.8, "F.Cu"),
        ]);
        let report = |violations: serde_json::Value| {
            DrcReport::parse(&serde_json::json!({ "kicad_version": "11", "violations": violations }).to_string())
                .unwrap()
        };
        let now = report(serde_json::json!([{ "type": "starved_thermal", "severity": "error",
            "description": "Thermal relief connection to zone incomplete (layer F.Cu; min spoke count 2; actual 1)",
            "items": [{ "description": "Zone", "uuid": "z" }, { "description": "PTH pad 31", "uuid": "pad" }] }]));
        let clean = report(serde_json::json!([]));
        let bad = runs_that_break_rules(&before, &after, &clean, &now);
        assert_eq!(bad.len(), 1);
        assert_eq!(
            (bad[0].net.as_str(), bad[0].ids.as_slice()),
            ("C", ["near".to_owned()].as_slice())
        );
        // With nothing new near the pad the error stays for the caller.
        assert!(runs_that_break_rules(&before, &before, &clean, &now).is_empty());
    }

    #[test]
    fn a_partial_session_lists_the_connections_that_are_left() {
        use kicad_domain::board::BoardPad;
        let mut board = Board {
            nets: vec!["A".into()],
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            ..Default::default()
        };
        for (reference, x) in [("R1", 10.0), ("R2", 20.0), ("R3", 30.0)] {
            let mut f = footprint(reference, "L:R");
            f.pads = vec![BoardPad {
                number: "1".into(),
                kind: "smd".into(),
                at: Point::from_mm(x, 10.0).unwrap(),
                net: "A".into(),
                size: Some((kicad_domain::Nm(1_000_000), kicad_domain::Nm(1_000_000))),
                layers: vec!["F.Cu".into()],
                ..Default::default()
            }];
            board.footprints.push(f);
        }
        // R1 to R2 is routed, R3 is not. The session's y grows up, 10 units to the micrometre.
        let ses = "(session b.ses (routes (resolution um 10) (network_out \
                   (net A (wire (path F.Cu 2000 100000 -100000 200000 -100000))))))";
        let left = unrouted_after(&board, &[], &Default::default(), ses, &["A".to_owned()]).unwrap();
        assert_eq!(left, [serde_json::json!({ "net": "A", "from": "R3.1", "to": "R1.1" })]);
    }

    fn netlist() -> Netlist {
        Netlist::parse(
            r#"(export (version "E") (components
              (comp (ref "R1") (value "10k") (footprint "R:R_0805"))
              (comp (ref "R2") (value "10k") (footprint "R:R_0805") (property (name "dnp")))
              (comp (ref "R3") (value "10k"))) (nets))"#,
        )
        .unwrap()
    }

    fn board() -> Board {
        Board {
            footprints: vec![
                footprint("R1", "R:R_0603"),
                footprint("R2", "R:R_0805"),
                footprint("R3", "R:R_0603"),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn a_placed_footprint_the_schematic_names_differently_is_listed() {
        let differ = footprints_that_differ(&board(), &netlist());
        assert_eq!(differ.len(), 1, "R3 has no footprint in the schematic: {differ:?}");
        assert_eq!(
            (
                differ[0].reference.as_str(),
                differ[0].board.as_str(),
                differ[0].schematic.as_str()
            ),
            ("R1", "R:R_0603", "R:R_0805")
        );
    }

    #[test]
    fn an_import_may_only_take_the_schematics_flags() {
        let (before, n) = (board(), netlist());
        assert_eq!(flag_changes_by_import(&before, &n), ["R2: 'do not populate' set"]);
        // The import sets R2, as the netlist says, and R1, which nothing says.
        let mut after = before.clone();
        after.footprints[0].dnp = true;
        after.footprints[1].dnp = true;
        assert_eq!(marked_dnp_by_import(&before, &after, &n, None), ["R1"]);
        let found = unexpected_import_flags(&before, &after, &n, None);
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("1 footprint(s): R1"), "{found:?}");
        // The schematic's own files outrank the netlist: there R2 is populated.
        let design = kicad_sexpr::Document::parse(
            r#"(kicad_sch (version 20261015) (generator "eeschema") (uuid "r") (paper "A4") (lib_symbols)
              (symbol (lib_id "Device:R") (at 30 30 0) (unit 1) (dnp no) (uuid "s")
                (property "Reference" "R2" (at 30 28 0)) (property "Value" "10k" (at 30 32 0))))"#
                .to_owned(),
        )
        .unwrap()
        .design();
        let found = unexpected_import_flags(&before, &after, &n, Some(&design));
        assert!(found[0].ends_with("2 footprint(s): R1, R2"), "{found:?}");
    }

    #[test]
    fn project_models_get_the_project_folder() {
        let text = r#"(model "${KIPRJMOD}/3d/x.step" (offset)) (property "Note" "${KIPRJMOD}")
          (model "${KICAD10_3DMODEL_DIR}/r.step")"#;
        let out = project_models_in(text, Path::new(r"D:\projects\node")).unwrap();
        assert!(out.contains(r#"(model "D:/projects/node/3d/x.step""#), "{out}");
        assert!(out.contains(r#""Note" "${KIPRJMOD}""#), "only models: {out}");
        assert!(out.contains(r#"(model "${KICAD10_3DMODEL_DIR}/r.step")"#));
        assert!(project_models_in(r#"(model "/a/b.step")"#, Path::new("/p")).is_none());
    }

    #[test]
    fn lost_and_direct_net_classes_are_reported() {
        let mut now = rules::RulesState::default();
        assert!(net_class_issues(&[], &now).is_empty());
        now.assignments.insert("GND".into(), vec!["Power".into()]);
        let issues = net_class_issues(&[("VBUS".into(), "Power".into())], &now);
        let codes: Vec<_> = issues.iter().map(|i| i.code).collect();
        assert_eq!(codes, ["NETCLASS_ASSIGNMENT_LOST", "NETCLASS_DIRECT"]);
        assert!(issues[0].message.contains("VBUS (Power)"));
    }
}
