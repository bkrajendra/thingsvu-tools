// SPDX-License-Identifier: GPL-3.0-or-later
//! MCP tools: sessions, schematic reads, and planned schematic changes.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use kicad_cli_runner::KicadInstall;
use kicad_domain::{plan_circuit, CircuitSpec, ErrorCode, OperationPlan, Origin, Provenance, ResultState, ToolError};
use kicad_session::registry::{self, Registration};
use kicad_session::{AnySession, FileSession, OpenTarget, Provider, Session, SessionConfig};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OnceCell};

use crate::envelope;
use crate::plans::{plan_view, stroke_view, PlanStore, StoredPlan};
use crate::tool_groups::{self, ToolGroup};

#[path = "apply_tools.rs"]
mod apply_tools;
#[path = "checkpoint_tools.rs"]
mod checkpoint_tools;
#[path = "fab_tools.rs"]
mod fab_tools;
#[path = "job_tools.rs"]
mod job_tools;
#[path = "jobs.rs"]
mod jobs;
#[path = "library_tools.rs"]
mod library_tools;
#[path = "pcb_tools.rs"]
mod pcb_tools;
#[path = "readiness_tools.rs"]
mod readiness_tools;
#[path = "repair_tools.rs"]
mod repair_tools;
#[path = "vendor_zip.rs"]
mod vendor_zip;
#[path = "viewer.rs"]
mod viewer;

const INSTRUCTIONS: &str =
    "KiCad schematic and board tools. Asked whether a design is done or ready to order, call \
design_readiness (with the schematic's and the board's sessions): one verdict, ready, candidate, \
blocked, or needs_input, per stage and overall, with each finding's fix tool and the next three steps; it covers \
the checks it lists, never more. For findings, sch_repair_plan and pcb_repair_plan build one plan of the fixes \
that have a single right answer (silkscreen, stale intent, footprints from the library, annotation), apply it \
with sch_apply_plan or pcb_apply_plan, and the review runs again to say what was fixed; everything else is \
listed with its tool. A warning the user decides is fine is accepted with readiness_accept (their reason). \
Mains, high-voltage, and battery nets stop the verdict at needs_input until declared with pcb_intent_plan \
(a high_voltage class gives IPC-2221 clearance and creepage rules; battery and low_voltage declarations); \
never decide that for the user. Every apply is kept in the project's journal (journal_list). \
Start with session_status to see the KiCad installs and what each \
session can do, then session_open (a .kicad_sch) or pcb_open (a .kicad_pcb), or create: true for a \
new schematic. Use the headless or gui provider with KiCad 11; with KiCad 10 (or a file no editor \
has open) use the file provider, which edits the file itself and checks the result with kicad-cli \
before replacing it. Every result has ok, result_state, and provenance; a check that could not run \
is reported as not_run, never as passing. Every change is a plan: a *_plan tool describes it, you \
show it to the user, then sch_apply_plan or pcb_apply_plan (confirm: true, a fresh idempotency_key) \
applies it in one step, reads the result back from KiCad, and reports any mismatch, and with save: true and \
check: true also saves it and lists the ERC or DRC findings that are new, which spares two calls; pcb_apply_plan \
can take a checkpoint first (checkpoint: label). Do not edit .kicad_* files by hand: there is a tool \
for each step below. Schematic: sch_plan_changes (circuit as components and nets, with no_connects \
and power_flags), sch_pin_net_plan (move or swap a pin's net), sch_page_plan (page size and title block), sch_tidy_plan (lays a sheet out \
again), sch_arrange_plan (moves the parts you name), sch_reconnect_plan (wires a sheet by itself), sch_wire_plan \
(the wires and power symbols you name, by pin or coordinates), sch_shift_plan (moves the whole drawing, or centres \
it on the page), sch_label_plan, sch_draw_plan (boxes, lines, notes; line style and colour), sch_edit_items_plan, \
sch_declutter_plan; \
sch_set_fields_plan sets Value, Footprint, MPN and other fields on many parts of any sheet at once (sch_set_field \
for one); sch_footprint_plan assigns footprints; sym_search and sym_get find symbols and their pins, \
fp_search and fp_get find footprints; sch_run_erc and sch_render check the result. Hierarchical \
schematics: sch_hierarchy lists the sheets (paths such as /CH1/), their pins and labels; pass a sheet as \
`sheet` to read it (sch_list_symbols, sch_get_symbol_pins, sch_describe_layout, sch_review, sch_render) and to change it with any \
of the tools above except sch_pin_net_plan (labels take kind: global or hierarchical), all from the one session on \
the root file; sch_sheet_plan adds, syncs, connects, moves, renames, and removes \
sub-sheets (each instance of a shared sheet has its own references; sch_annotate_plan makes repeated \
ones unique). Board: \
pcb_update_from_schematic_plan brings the schematic in; pcb_outline_plan, pcb_place_plan, \
pcb_move_plan, pcb_footprint_attrs_plan (DNP, BOM, position-file flags), pcb_footprint_edit_plan (pad hole, size, \
zone connection, spoke angle; reference and value text; 3D models), pcb_footprint_update_plan (a footprint from the library again, \
or another library footprint, nets kept; mismatched: true for every lib_footprint_mismatch), pcb_silk_plan (board \
text on silkscreen or copper), pcb_silk_tidy_plan (moves references off pads, parts, other text, and the edge), \
pcb_zone_plan (pours, islands, per-pad connections), pcb_zone_edit_plan (changes a pour that is there), pcb_stitch_plan (stitching vias), pcb_connectivity (which copper of a net is cut off). Routing starts from intent: pcb_intent_plan says what each net class needs (power: amps; impedance: Z0; diff_pair: Zdiff, skew, \nuncoupled length; length; plane) and derives widths per layer and DRC rules from the stackup; pcb_intent reads it and what is stale; \nroute each pair with pcb_diff_pair_plan (locked; through names series parts on its way), then pcb_autoroute_plan with by_intent; pcb_review checks the routing against the \nintent; pcb_estimate gives each power rail's DC drop to its loads, its hottest tracks (I²R, IPC-2221), and each controlled \nnet's impedance as routed, with its steps. Lower-level tools it builds on: pcb_impedance (widths for an impedance), pcb_diff_pairs (pair lengths, mismatch, gap), \npcb_length_match_plan (meanders); pcb_rules \
and pcb_rules_plan read and change net classes, assignments, minimums, layer types, custom rules, severities, and \
predefined sizes; pcb_stackup_plan sets the layer count and stackup (presets, dielectrics, finish); pcb_route_plan draws the \
tracks you name, pcb_autoroute_plan routes with Freerouting (whole board, chosen nets, all but \
some, or one area for the last open connections); pcb_track_edit_plan rips up, re-widths, locks, and unlocks tracks and vias that exist; \
pcb_list_tracks, pcb_list_footprints (detail: full), pcb_list_drawings, and pcb_list_nets read the \
board; pcb_run_drc, pcb_review, and pcb_render check it. Long work (pcb_autoroute_plan, pcb_run_drc, \
pcb_export, pcb_fab_package, pcb_render) takes background: true and returns a job: job_wait (up to 50 s \
a call) returns its result, job_status its progress, job_cancel stops it. Sessions and safety: pcb_info and \
session_status say when the file changed on disk or the editor has unsaved changes; pcb_reload and \
session_reload read the file again; checkpoint_create, checkpoint_diff, and checkpoint_restore keep \
and restore copies of the project's files. To order a board: bom_review lists what the parts need \
(footprints, values, MPN, supplier numbers), parts_lookup turns that into the calls to make on the \
pcbparts MCP (a separate server the assistant has; the installer offers to add it), a part with no \
KiCad library symbol is brought into the project library with lib_import_plan and lib_apply_plan (from \
cse_get_kicad's symbol and footprint text, or a vendor zip the user downloaded (zip_path), checked; lib_check checks any library part), \
sch_set_fields_plan records the answers, bom_export writes the BOM, and pcb_fab_package makes the Gerber, drill, BOM, and placement files for a board \
house (pcb_export for a single kind of file). Save with sch_save or pcb_save (a file session is \
saved whenever a plan is applied). Close sessions with session_close or pcb_close when done.";

const REVIEW_INSTRUCTIONS: &str = "KiCad schematic and board tools for a review: they read a design and change \
nothing. Open the schematic with session_open and the board with pcb_open (provider file reads the files alone). \
sch_get_netlist, sch_list_symbols, and sch_get_symbol_pins say what is connected to what; sch_render and pcb_render \
show it; sch_run_erc, sch_review, bom_review, pcb_run_drc, pcb_review, pcb_estimate, and design_readiness say what \
the rules find. A clean rules check does not show that a circuit works. Close sessions with session_close or \
pcb_close when done.";

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Explicitly configured kicad-cli paths, tried before automatic discovery.
    pub configured_cli: Vec<PathBuf>,
    pub session: SessionConfig,
    /// Reject every tool that changes a schematic or writes files into a project.
    pub read_only: bool,
    /// Serve only these groups of tools; empty for all. `review` implies `read_only`.
    pub tools: std::collections::BTreeSet<ToolGroup>,
    /// The optional external autorouter; none unless configured.
    pub freerouting: Option<kicad_cli_runner::freerouting::Freerouting>,
    /// Do not write the project journal (Y2: it is on unless turned off).
    pub no_journal: bool,
    /// How far under their ratings parts must work (Y5).
    pub derating: kicad_domain::ratings::Derating,
    /// Show applied changes in a running Tamra viewer.
    pub viewer: bool,
}

/// The circuit as it was before parts of a sheet were moved.
#[derive(Debug, Clone)]
struct Intended {
    /// The project's nets, under KiCad's names.
    nets: Vec<kicad_domain::NetInfo>,
    /// The same as the sheet names them ([`kicad_domain::hierarchy::port_view`]): its hierarchical
    /// labels no longer meet the pins they named once those have moved.
    view: Vec<kicad_domain::NetInfo>,
}

/// One sheet with what a planner needs to change it (Phase 27.2).
struct SheetView {
    /// The instance, or none for the root.
    sheet: Option<kicad_domain::hierarchy::SheetInstance>,
    design: kicad_domain::SchematicDesign,
    library: BTreeMap<kicad_domain::LibraryId, kicad_domain::plan::LibrarySymbol>,
    /// The project's nets, under KiCad's names.
    nets: Vec<kicad_domain::NetInfo>,
    /// The same as the sheet names them, and KiCad's name for each.
    view: Vec<kicad_domain::NetInfo>,
    back: BTreeMap<String, String>,
}

impl SheetView {
    /// Marks a plan as one for this sheet, with every net of the project expected to stay.
    fn finish(&self, mut plan: OperationPlan) -> OperationPlan {
        if self.sheet.is_some() && !plan.expected_nets.is_empty() {
            plan.expected_nets = kicad_domain::edits::expected_from(&self.nets);
        }
        plan.target_sheet = self.target();
        plan
    }

    fn target(&self) -> Option<kicad_domain::hierarchy::SheetInstance> {
        self.sheet.clone().map(|mut s| {
            s.children.clear();
            s
        })
    }
}

struct State {
    options: Options,
    installs: Installs,
    sessions: Mutex<BTreeMap<String, Arc<AnySession>>>,
    plans: Mutex<PlanStore>,
    /// The nets a session's circuit is meant to have, kept from just before its first arrange
    /// (moving or deleting parts leaves wires behind, so KiCad no longer reports them). Used by
    /// sch_reconnect_plan and dropped once that plan is applied. By session and sheet path.
    intended: Mutex<BTreeMap<(String, String), Intended>>,
    /// Open board sessions (the pcb_* tools).
    boards: Mutex<BTreeMap<String, Arc<kicad_session::BoardSession>>>,
    /// Updates of a board from its schematic that were planned and wait to be applied.
    pending_updates: Mutex<BTreeMap<String, pcb_tools::PendingUpdate>>,
    /// Live board sessions whose net-class changes are not saved to the project yet.
    rules_unsaved: Mutex<std::collections::BTreeSet<String>>,
    /// Library imports planned and applied (Phase 18).
    lib_plans: Mutex<library_tools::LibPlans>,
    /// Background jobs (Phase 19.6).
    jobs: jobs::Jobs,
    /// Plans as they were shown, for the journal (Phase 22.2).
    plan_notes: Mutex<BTreeMap<String, readiness_tools::PlanNote>>,
    /// Repair plans waiting to be applied (Phase 22.4).
    repairs: Mutex<BTreeMap<String, repair_tools::RepairPending>>,
    /// The plans that were applied, by plan, for a call that is repeated.
    applied: Mutex<BTreeMap<String, apply_tools::Applied>>,
    /// One lock for each session that a plan was applied to.
    apply_turns: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    /// Shows changes in a running viewer; empty when that is off.
    viewer: std::sync::OnceLock<viewer::Viewer>,
}

#[derive(Clone)]
pub struct KicadAiServer {
    state: Arc<State>,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusArgs {
    /// Report one session. Omit to list every session and the KiCad installs found.
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderArg {
    /// A KiCad API server started and owned by this MCP server (KiCad 11 / 10.99).
    #[default]
    Headless,
    /// The KiCad 11 editor the user has open, after they pressed the "KiCad AI" toolbar button
    /// (kicad-ai-plugin). Changes appear live in the editor and can be undone there.
    Gui,
    /// The schematic file itself, for KiCad 10 or any file no editor has open. Needs no running
    /// KiCad; every applied plan is verified with kicad-cli and then written to the file.
    File,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenArgs {
    /// Absolute path of the .kicad_sch file. Required for headless and file; for gui, it selects
    /// the project (root schematic) when the editor has more than one open.
    #[serde(default)]
    pub schematic_path: Option<String>,
    /// Headless and file only: create a new schematic at schematic_path instead of opening an
    /// existing one (a file session writes the empty file immediately).
    #[serde(default)]
    pub create: bool,
    #[serde(default)]
    pub provider: ProviderArg,
    /// File provider only: open a file that a KiCad editor has open (its lock file is present), for
    /// reading only. Every tool that would change the file is refused for this session.
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloseArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Close even if the document has unsaved changes (they are lost).
    #[serde(default)]
    pub discard_unsaved: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnnotateArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// `sheet_x100` (default: the sheet's page number times 100, so page 3's parts are R301,
    /// C302, …) or `first_free` (the lowest number not in use).
    #[serde(default)]
    pub scheme: Option<AnnotateSchemeArg>,
    /// Number every reference again by the scheme, not only repeated and unannotated ones.
    #[serde(default)]
    pub renumber_all: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnnotateSchemeArg {
    SheetX100,
    FirstFree,
}

/// A pin of a sheet symbol in `sch_sheet_plan`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetPinArgs {
    pub name: String,
    /// left, right, top, or bottom; default: inputs left, outputs right.
    #[serde(default)]
    pub side: Option<SheetSideArg>,
    #[serde(default)]
    pub shape: Option<LabelShapeArg>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SheetSideArg {
    Left,
    Right,
    Top,
    Bottom,
}

impl From<SheetSideArg> for kicad_domain::schematic::SheetSide {
    fn from(s: SheetSideArg) -> Self {
        match s {
            SheetSideArg::Left => Self::Left,
            SheetSideArg::Right => Self::Right,
            SheetSideArg::Top => Self::Top,
            SheetSideArg::Bottom => Self::Bottom,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetAddArgs {
    /// The sheet's name, unique on its parent; its path becomes `<parent>/<name>/`.
    pub name: String,
    /// The sheet file (default: the name in lower case, `power.kicad_sch`). A file another sheet
    /// already uses makes another instance of it.
    #[serde(default)]
    pub file: Option<String>,
    pub x_mm: f64,
    pub y_mm: f64,
    #[serde(default)]
    pub width_mm: Option<f64>,
    #[serde(default)]
    pub height_mm: Option<f64>,
    #[serde(default)]
    pub pins: Vec<SheetPinArgs>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetPinsArgs {
    pub sheet: String,
    #[serde(default)]
    pub add: Vec<SheetPinArgs>,
    /// Names of pins to remove.
    #[serde(default)]
    pub remove: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetSyncArgs {
    pub sheet: String,
    /// Also remove pins that have no hierarchical label of their name inside.
    #[serde(default)]
    pub remove_unmatched: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetMoveArgs {
    pub sheet: String,
    #[serde(default)]
    pub x_mm: Option<f64>,
    #[serde(default)]
    pub y_mm: Option<f64>,
    #[serde(default)]
    pub width_mm: Option<f64>,
    #[serde(default)]
    pub height_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetRenameArgs {
    pub sheet: String,
    pub to: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetRemoveArgs {
    pub sheet: String,
    /// Delete its file too (refused while another sheet uses it).
    #[serde(default)]
    pub delete_file: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetConnectArgs {
    pub sheet: String,
    /// The sheet pin's name.
    pub pin: String,
    /// A part pin on the parent sheet, `R1.2`; its net is joined to the pin with labels.
    pub to: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetPlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The parent sheet the sheet symbols are on (see sch_hierarchy); default the root.
    #[serde(default)]
    pub sheet: Option<String>,
    #[serde(default)]
    pub add: Vec<SheetAddArgs>,
    #[serde(default)]
    pub pins: Vec<SheetPinsArgs>,
    /// Pins made from the hierarchical labels inside each named sheet.
    #[serde(default)]
    pub sync: Vec<SheetSyncArgs>,
    #[serde(default, rename = "move")]
    pub moves: Vec<SheetMoveArgs>,
    #[serde(default)]
    pub rename: Vec<SheetRenameArgs>,
    #[serde(default)]
    pub remove: Vec<SheetRemoveArgs>,
    #[serde(default)]
    pub connect: Vec<SheetConnectArgs>,
}

/// A session and, in a hierarchical design, one sheet of it (Phase 17).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchReviewArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to review (see sch_hierarchy); default the root.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Keep the review's verdict in the project's journal.
    #[serde(default)]
    pub record: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BomReviewArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Keep the review's verdict in the project's journal.
    #[serde(default)]
    pub record: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to read: a path by sheet names such as `/CH1/` (see sch_hierarchy), or a
    /// sheet name only one instance has. Default: the root sheet. In a sheet file used by several
    /// instances each instance has its own references.
    #[serde(default)]
    pub sheet: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PagePlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance whose page it is (see sch_hierarchy): each sheet file has its own.
    /// Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    /// A standard size: A5, A4, A3, A2, A1, A0, A, B, C, D, E (ANSI), USLetter, USLegal, USLedger, GERBER.
    #[serde(default)]
    pub size: Option<String>,
    /// A custom page: both sides in mm (50 to 1219.2). Not with `size`.
    #[serde(default)]
    pub width_mm: Option<f64>,
    #[serde(default)]
    pub height_mm: Option<f64>,
    /// `landscape` or `portrait` (standard sizes only).
    #[serde(default)]
    pub orientation: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
    /// Comment lines by number, "1" to "9"; an empty text clears one.
    #[serde(default)]
    pub comments: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PartsLookupArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Only the BOM lines that contain one of these references. Default: every line that lacks
    /// a part number or a supplier part number.
    #[serde(default)]
    pub references: Vec<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MirrorArg {
    None,
    /// Flipped top to bottom.
    X,
    /// Flipped left to right.
    Y,
}

impl From<MirrorArg> for kicad_domain::Mirror {
    fn from(m: MirrorArg) -> Self {
        match m {
            MirrorArg::None => kicad_domain::Mirror::None,
            MirrorArg::X => kicad_domain::Mirror::X,
            MirrorArg::Y => kicad_domain::Mirror::Y,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PartEditArgs {
    /// The part's reference, e.g. R1 (from sch_describe_layout).
    pub reference: String,
    /// Move to this place on the sheet, in mm (give both x_mm and y_mm; y grows downward).
    #[serde(default)]
    pub x_mm: Option<f64>,
    #[serde(default)]
    pub y_mm: Option<f64>,
    /// Or move by this much from where it is now.
    #[serde(default)]
    pub dx_mm: Option<f64>,
    #[serde(default)]
    pub dy_mm: Option<f64>,
    /// Turn counter-clockwise (as seen on screen) by 90, 180, or 270 degrees from where it is now.
    #[serde(default)]
    pub rotate_deg: Option<u16>,
    /// Set the mirroring.
    #[serde(default)]
    pub mirror: Option<MirrorArg>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArrangeArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to work on: a path such as `/CH1/` (see sch_hierarchy), or a sheet name
    /// only one instance has. Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Parts to move, turn, or mirror.
    #[serde(default)]
    pub edits: Vec<PartEditArgs>,
    /// References of parts to delete. Their wires stay until sch_reconnect_plan.
    #[serde(default)]
    pub delete: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceHintArgs {
    pub reference: String,
    pub x_mm: f64,
    pub y_mm: f64,
    /// Turn counter-clockwise by 90, 180, or 270 degrees from where the part is now.
    #[serde(default)]
    pub rotate_deg: Option<u16>,
    #[serde(default)]
    pub mirror: Option<MirrorArg>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SideArg {
    Left,
    Right,
    Above,
    Below,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NearHintArgs {
    pub reference: String,
    /// The part it goes next to.
    pub to: String,
    pub side: SideArg,
    /// Clear space between the two, in mm (default 10).
    #[serde(default)]
    pub gap_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TidyArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to work on: a path such as `/CH1/` (see sch_hierarchy), or a sheet name
    /// only one instance has. Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Parts that stay exactly where they are (e.g. the connector the user wants on the left).
    #[serde(default)]
    pub keep: Vec<String>,
    /// Parts that go to a given place.
    #[serde(default)]
    pub place: Vec<PlaceHintArgs>,
    /// Parts that go next to another part (e.g. the two input capacitors together).
    #[serde(default)]
    pub near: Vec<NearHintArgs>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirArg {
    Left,
    Right,
    Up,
    Down,
}

impl From<DirArg> for kicad_domain::Dir {
    fn from(d: DirArg) -> Self {
        match d {
            DirArg::Left => kicad_domain::Dir::Left,
            DirArg::Right => kicad_domain::Dir::Right,
            DirArg::Up => kicad_domain::Dir::Up,
            DirArg::Down => kicad_domain::Dir::Down,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LabelAddArgs {
    /// The net name the label gives (up to 128 characters).
    pub text: String,
    /// Put it on a part's pin: `R1.2` (reference, a dot, the pin number).
    #[serde(default)]
    pub pin: Option<String>,
    /// Or on a wire or pin at this place, in mm (give both).
    #[serde(default)]
    pub x_mm: Option<f64>,
    #[serde(default)]
    pub y_mm: Option<f64>,
    /// The way the text runs from its anchor; chosen to keep clear of other text when omitted.
    #[serde(default)]
    pub direction: Option<DirArg>,
    /// Allow the label to join this net with an existing net of the same name.
    #[serde(default)]
    pub allow_join: bool,
    /// `local` (default: names the net on this sheet), `global` (joins every net of this name in
    /// the project), or `hierarchical` (inside a sub-sheet: joins the net to the sheet symbol's pin
    /// of the same name on the parent sheet).
    #[serde(default)]
    pub kind: Option<LabelKindArg>,
    /// The drawn shape of a global or hierarchical label: input, output, bidirectional,
    /// tri_state, or passive (default).
    #[serde(default)]
    pub shape: Option<LabelShapeArg>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LabelKindArg {
    Local,
    Global,
    Hierarchical,
}

impl From<LabelKindArg> for kicad_domain::hierarchy::LabelScope {
    fn from(k: LabelKindArg) -> Self {
        match k {
            LabelKindArg::Local => Self::Local,
            LabelKindArg::Global => Self::Global,
            LabelKindArg::Hierarchical => Self::Hierarchical,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LabelShapeArg {
    Input,
    Output,
    Bidirectional,
    TriState,
    Passive,
}

impl From<LabelShapeArg> for kicad_domain::schematic::LabelShape {
    fn from(k: LabelShapeArg) -> Self {
        match k {
            LabelShapeArg::Input => Self::Input,
            LabelShapeArg::Output => Self::Output,
            LabelShapeArg::Bidirectional => Self::Bidirectional,
            LabelShapeArg::TriState => Self::TriState,
            LabelShapeArg::Passive => Self::Passive,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LabelRenameArgs {
    /// The label's id (from sch_describe_layout).
    pub id: String,
    pub text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LabelTurnArgs {
    pub id: String,
    pub direction: DirArg,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LabelPlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to label (see sch_hierarchy); default the root. In a sheet file used by
    /// several instances the labels go in the file, so every instance gets them.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Labels to add.
    #[serde(default)]
    pub add: Vec<LabelAddArgs>,
    /// Labels to give another text (the net takes the new name).
    #[serde(default)]
    pub rename: Vec<LabelRenameArgs>,
    /// Labels to turn to run another way.
    #[serde(default)]
    pub turn: Vec<LabelTurnArgs>,
    /// Ids of labels to delete.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// One end of a wire: a pin, or a place on the sheet.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WireEndArgs {
    /// `REF.PIN`, the pin by number or by name: `U1.3` or `U1.VCC`. For a sheet symbol, the sheet's
    /// name and the sheet pin's: `Power.VIN`. Give this, or x_mm and y_mm.
    #[serde(default)]
    pub pin: Option<String>,
    #[serde(default)]
    pub x_mm: Option<f64>,
    #[serde(default)]
    pub y_mm: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PointArgs {
    pub x_mm: f64,
    pub y_mm: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WireAddArgs {
    pub from: WireEndArgs,
    pub to: WireEndArgs,
    /// The corners in between, in order; each piece runs straight across or down. Leave it out and
    /// a path clear of parts and other nets is found.
    #[serde(default)]
    pub via: Vec<PointArgs>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PowerAddArgs {
    /// The net, which is also the symbol's name in KiCad's power library: GND, +3V3, VBUS.
    pub net: String,
    /// The pin or place it goes on.
    pub at: WireEndArgs,
    /// The way it points. Default: as the pin faces, else ground down and supplies up.
    #[serde(default)]
    pub direction: Option<DirArg>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WirePlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to work on: a path such as `/CH1/` (see sch_hierarchy), or a sheet name
    /// only one instance has. Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    #[serde(default)]
    pub wires: Vec<WireAddArgs>,
    /// Power symbols to place.
    #[serde(default)]
    pub power: Vec<PowerAddArgs>,
    /// Nets that already have names and may be joined to each other by this plan. Without it,
    /// joining two named nets is refused.
    #[serde(default)]
    pub join: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShiftArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to work on: a path such as `/CH1/` (see sch_hierarchy), or a sheet name
    /// only one instance has. Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Move everything by this much, in mm (x to the right, y downward); brought to the 1.27 mm grid.
    #[serde(default)]
    pub dx_mm: Option<f64>,
    #[serde(default)]
    pub dy_mm: Option<f64>,
    /// Or to the middle of the page, clear of the title block.
    #[serde(default)]
    pub centre: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlignArg {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineStyleArg {
    Default,
    Solid,
    Dash,
    Dot,
    DashDot,
    DashDotDot,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DrawItemArgs {
    /// A rectangle from its top left corner.
    Rectangle {
        x_mm: f64,
        y_mm: f64,
        width_mm: f64,
        height_mm: f64,
        #[serde(default)]
        stroke_mm: Option<f64>,
        /// default, solid, dash, dot, dash_dot, or dash_dot_dot.
        #[serde(default)]
        style: Option<LineStyleArg>,
        /// `#RRGGBB`, `#RRGGBBAA`, or black, red, green, blue, orange, yellow, purple, gray, white.
        /// Default: the theme's colour.
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        filled: bool,
    },
    Circle {
        x_mm: f64,
        y_mm: f64,
        radius_mm: f64,
        #[serde(default)]
        stroke_mm: Option<f64>,
        /// default, solid, dash, dot, dash_dot, or dash_dot_dot.
        #[serde(default)]
        style: Option<LineStyleArg>,
        /// `#RRGGBB`, `#RRGGBBAA`, or black, red, green, blue, orange, yellow, purple, gray, white.
        /// Default: the theme's colour.
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        filled: bool,
    },
    Line {
        x1_mm: f64,
        y1_mm: f64,
        x2_mm: f64,
        y2_mm: f64,
        #[serde(default)]
        stroke_mm: Option<f64>,
        /// default, solid, dash, dot, dash_dot, or dash_dot_dot.
        #[serde(default)]
        style: Option<LineStyleArg>,
        /// `#RRGGBB`, `#RRGGBBAA`, or black, red, green, blue, orange, yellow, purple, gray, white.
        /// Default: the theme's colour.
        #[serde(default)]
        color: Option<String>,
    },
    /// A text note anchored at its left end (or as `align` says), sitting on its baseline.
    Text {
        x_mm: f64,
        y_mm: f64,
        text: String,
        #[serde(default)]
        size_mm: Option<f64>,
        #[serde(default)]
        rotate_deg: Option<u16>,
        #[serde(default)]
        align: Option<AlignArg>,
    },
    /// A rectangle around the named parts (bodies, pins, and their text) with an optional title
    /// inside at the top left, for marking a block such as "Power supply".
    BoxAround {
        parts: Vec<String>,
        #[serde(default)]
        margin_mm: Option<f64>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        stroke_mm: Option<f64>,
        /// default, solid, dash, dot, dash_dot, or dash_dot_dot.
        #[serde(default)]
        style: Option<LineStyleArg>,
        /// `#RRGGBB`, `#RRGGBBAA`, or black, red, green, blue, orange, yellow, purple, gray, white.
        /// Default: the theme's colour.
        #[serde(default)]
        color: Option<String>,
    },
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DrawArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to work on: a path such as `/CH1/` (see sch_hierarchy), or a sheet name
    /// only one instance has. Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    pub items: Vec<DrawItemArgs>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemMoveArgs {
    /// Id from sch_describe_layout.
    pub id: String,
    pub dx_mm: f64,
    pub dy_mm: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditItemsArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to work on: a path such as `/CH1/` (see sch_hierarchy), or a sheet name
    /// only one instance has. Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Ids of wires, labels, junctions, notes, and drawings to delete.
    #[serde(default)]
    pub remove: Vec<String>,
    /// Labels, notes, and drawings to move by an offset.
    #[serde(default)]
    pub moves: Vec<ItemMoveArgs>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BomGetArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Fields that must match for parts to share a line. Default: value, footprint, and every
    /// custom field (manufacturer, part numbers, ...).
    #[serde(default)]
    pub group_by: Vec<String>,
    /// Leave out parts marked do-not-populate.
    #[serde(default)]
    pub exclude_dnp: bool,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BomPreset {
    /// Reference, value, footprint, datasheet, every custom field, quantity, and DNP.
    #[default]
    Generic,
    /// JLCPCB's columns: Comment, Designator, Footprint, LCSC Part #. DNP parts are left out.
    Jlcpcb,
    /// PCBWay's columns: Designator, Quantity, Value, Package, Manufacturer, Manufacturer Part
    /// Number. DNP parts are left out.
    Pcbway,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BomExportArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Absolute path of the .csv file to write, inside the schematic's folder.
    pub output_path: String,
    #[serde(default)]
    pub preset: BomPreset,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FieldsEditArgs {
    /// The part's reference, e.g. R1.
    pub reference: String,
    /// Field name to text. Any name except Reference: Value, Footprint, Datasheet, Description, or
    /// a custom field such as MPN, Manufacturer, LCSC (created hidden when missing). The flags
    /// `DNP`, `Exclude from BOM`, and `Exclude from board` take `yes` or `no`.
    pub fields: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetFieldsPlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    pub edits: Vec<FieldsEditArgs>,
    /// Only parts of this sheet instance (see sch_hierarchy). Default: parts of any sheet, all in
    /// one plan. In a sheet used several times the fields are shared by every instance.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Where the part numbers came from, when they are a lookup's answers (e.g. `pcbparts`): each
    /// part given an LCSC or MPN here is recorded as coming from it (thingsvu_source
    /// `pcbparts:<number>`, thingsvu_check `lookup`), so bom_review can tell it apart.
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymSearchArgs {
    /// Words to find in a symbol's name, library, description, or keywords, e.g. `ldo 3.3v` or
    /// `usb c receptacle`.
    pub query: String,
    /// Only this library, e.g. Regulator_Linear.
    #[serde(default)]
    pub library: Option<String>,
    /// How many to return (default 15, at most 50).
    #[serde(default)]
    pub limit: Option<usize>,
    /// A session, to include the project's own symbol libraries.
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymGetArgs {
    /// `Library:Name`, like Device:R.
    pub id: String,
    /// A session, to include the project's own symbol libraries.
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MovePinArg {
    /// The pin, `REF.PIN` like U1.3.
    pub pin: String,
    /// The net it joins (an existing net, or a new name).
    pub to_net: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PinNetArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Move one pin to another net: {"pin": "U1.3", "to_net": "GND"}. Give this or swap.
    #[serde(default, rename = "move")]
    pub move_pin: Option<MovePinArg>,
    /// Swap the nets of two pins: ["U1.3", "U1.4"].
    #[serde(default)]
    pub swap: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FpSearchArgs {
    /// Words the footprint's `Library:Name` must contain, e.g. `r 0603` or `sot-23-5`.
    pub query: String,
    /// Only this library, e.g. Resistor_SMD.
    #[serde(default)]
    pub library: Option<String>,
    /// Only footprints with this many pads.
    #[serde(default)]
    pub pad_count: Option<usize>,
    /// How many to return (default 15, at most 50).
    #[serde(default)]
    pub limit: Option<usize>,
    /// A session, to include the project's own footprint libraries.
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FpGetArgs {
    /// `Library:Name`, e.g. `Resistor_SMD:R_0603_1608Metric`.
    pub id: String,
    #[serde(default)]
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintAssignArgs {
    pub reference: String,
    /// `Library:Name`; an empty text clears the footprint.
    pub footprint: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintPlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to work on: a path such as `/CH1/` (see sch_hierarchy), or a sheet name
    /// only one instance has. Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Footprints to assign. Leave empty to only check the footprints parts already have.
    #[serde(default)]
    pub assign: Vec<FootprintAssignArgs>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReconnectArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to work on: a path such as `/CH1/` (see sch_hierarchy), or a sheet name
    /// only one instance has. Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Wire what KiCad reads from the drawing now instead of the circuit as it was before the first
    /// move (use it if the circuit itself was edited in between).
    #[serde(default)]
    pub use_current_nets: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymbolPinsArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Symbol id (UUID from sch_list_symbols), or a reference such as R1 that matches exactly
    /// one symbol. Prefer the id: references can change when a schematic is re-annotated.
    pub symbol: String,
    /// The sheet instance the symbol is on (see sch_hierarchy); default the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Electrical intent: {"schema_version": 1, "name": "...", "components": [{"id", "library_id"
    /// (e.g. "Device:R"), "value", optional "reference_preference", "footprint", "fields"}], "nets":
    /// [{"name", "pins": [{"component_id", "pin_number"}]}], optional "no_connects": [{"component_id",
    /// "pin_number"}] (pins left open, each gets a no-connect flag; not in a net) and "power_flags":
    /// ["+5V"] (nets that get a PWR_FLAG part)}. Coordinates are chosen by the layout. A net may have
    /// "port": {"kind": "hierarchical" | "global", "shape": "input" | "output" | "bidirectional" |
    /// "tri_state" | "passive"}: it leaves the sheet through a label of that kind.
    pub circuit: serde_json::Value,
    /// The sheet instance to build the circuit on (see sch_hierarchy); default the root. Make the
    /// sheet first with sch_sheet_plan; a sheet file used by several instances is refused (build
    /// it once, then add instances and annotate).
    #[serde(default)]
    pub sheet: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    pub plan_id: String,
    /// Must be true: the user has reviewed the plan.
    pub confirm: bool,
    /// A new value per intended apply (8–128 characters). Repeating a key returns the earlier
    /// result instead of applying twice.
    pub idempotency_key: String,
    /// Save the schematic when the plan was applied and verified.
    #[serde(default)]
    pub save: bool,
    /// Run ERC before and after, and return the findings that are new.
    #[serde(default)]
    pub check: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldArg {
    Value,
    Footprint,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetFieldArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Symbol id (UUID from sch_list_symbols), or a reference such as R1 that matches exactly one symbol.
    pub symbol: String,
    pub field: FieldArg,
    /// The new text, up to 256 characters, no control characters.
    pub text: String,
    /// Must be true: the user asked for this change.
    pub confirm: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Absolute path of the .net file to write, inside the schematic's folder.
    pub output_path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// The sheet instance to render (see sch_hierarchy). Default: the root sheet.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Resolution, 72–600 (default 150). With width or zoom, the resolution is worked out.
    #[serde(default)]
    pub dpi: Option<u32>,
    /// Crop the image to the drawing (default true); false renders the whole page with its frame.
    #[serde(default)]
    pub crop: Option<bool>,
    /// Space around the drawing when cropping, mm (default 10).
    #[serde(default)]
    pub margin_mm: Option<f64>,
    /// The image's width in pixels (200 to 4000); the resolution follows.
    #[serde(default)]
    pub width: Option<u32>,
    /// Larger (above 1) or smaller (below 1) than the default resolution, 0.25 to 4.
    #[serde(default)]
    pub zoom: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemoArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Apply the plan as well. Without it, only the plan is returned.
    #[serde(default)]
    pub apply: bool,
    /// Required with apply: true.
    #[serde(default)]
    pub confirm: bool,
    /// Required with apply: true.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

/// The circuit `sch_create_demo_circuit` builds.
const DEMO_CIRCUIT: &str = include_str!("../../../docs/examples/two-resistor-series-chain.json");

#[derive(Serialize)]
struct InstallInfo<'a> {
    cli: String,
    version: &'a str,
    series: u32,
    development_build: bool,
    found_via: kicad_cli_runner::InstallSource,
}

fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Headless => "headless",
        Provider::Gui => "gui",
        Provider::File => "file",
    }
}

fn origin_of(provider: Provider) -> Origin {
    match provider {
        Provider::File => Origin::ProjectFile,
        Provider::Headless | Provider::Gui => Origin::KicadIpc,
    }
}

fn provenance(status: &kicad_session::SessionStatus) -> Provenance {
    Provenance {
        origin: origin_of(status.provider),
        kicad_version: Some(status.kicad_version.clone()),
        provider: Some(provider_name(status.provider).into()),
        document: status.document.as_ref().map(|d| d.display().to_string()),
        revision: None,
    }
}

/// Provenance for data read from a session's KiCad (or, for a file session, from its file).
fn live(session: &AnySession) -> Vec<Provenance> {
    vec![Provenance {
        origin: origin_of(session.provider()),
        kicad_version: Some(session.kicad_version().to_owned()),
        provider: Some(provider_name(session.provider()).into()),
        document: Some(session.document_path().display().to_string()),
        revision: None,
    }]
}

/// Provenance for data that `kicad-cli` produced from a file session's document.
fn from_cli(session: &AnySession) -> Vec<Provenance> {
    let mut prov = live(session);
    if session.provider() == Provider::File {
        prov[0].origin = Origin::KicadCli;
    }
    prov
}

/// The KiCad installs, detected when first needed and kept once there are any.
#[derive(Default)]
struct Installs {
    found: OnceCell<Vec<KicadInstall>>,
    /// How many detections found nothing.
    empty_runs: AtomicU64,
}

impl Installs {
    /// Finding none is not remembered: kicad-cli may only have been held up (macOS asking for
    /// access to a folder), or KiCad may be installed while the server runs, so the next call looks
    /// again. Calls that waited for a detection share its result, also when it found nothing.
    async fn get<F, Fut>(&self, detect: F) -> &[KicadInstall]
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Vec<KicadInstall>>,
    {
        let before = self.empty_runs.load(Ordering::Acquire);
        self.found
            .get_or_try_init(|| async {
                if self.empty_runs.load(Ordering::Acquire) != before {
                    return Err(());
                }
                let found = detect().await;
                if found.is_empty() {
                    self.empty_runs.fetch_add(1, Ordering::Release);
                    return Err(());
                }
                Ok(found)
            })
            .await
            .map_or(&[], Vec::as_slice)
    }
}

impl KicadAiServer {
    /// With `options.viewer`, it must be called within a Tokio runtime.
    pub fn new(mut options: Options) -> Self {
        options.read_only |= options.tools.contains(&ToolGroup::Review);
        let show = options.viewer;
        let tools = options.tools.clone();
        let mut server = Self {
            state: Arc::new(State {
                options,
                installs: Installs::default(),
                sessions: Mutex::new(BTreeMap::new()),
                plans: Mutex::new(PlanStore::default()),
                intended: Mutex::new(BTreeMap::new()),
                boards: Mutex::new(BTreeMap::new()),
                pending_updates: Mutex::new(BTreeMap::new()),
                rules_unsaved: Mutex::default(),
                lib_plans: Mutex::new(Default::default()),
                jobs: jobs::Jobs::default(),
                plan_notes: Mutex::new(BTreeMap::new()),
                repairs: Mutex::new(BTreeMap::new()),
                applied: Mutex::default(),
                apply_turns: Mutex::default(),
                viewer: std::sync::OnceLock::new(),
            }),
            tool_router: Self::tool_router()
                + Self::pcb_router()
                + Self::fab_router()
                + Self::checkpoint_router()
                + Self::library_router()
                + Self::job_router()
                + Self::intent_router()
                + Self::estimate_router()
                + Self::readiness_router()
                + Self::repair_router(),
        };
        for tool in server.tool_router.list_all() {
            if !tool_groups::serves(&tools, &tool.name) {
                server.tool_router.remove_route(&tool.name);
            }
        }
        if show {
            server.start_viewer();
        }
        server
    }

    async fn installs(&self) -> &[KicadInstall] {
        self.state
            .installs
            .get(|| async {
                let found = kicad_cli_runner::discover(&self.state.options.configured_cli).await;
                tracing::info!(count = found.len(), "KiCad installs discovered");
                found
            })
            .await
    }

    async fn session(&self, id: &str) -> Result<Arc<AnySession>, ToolError> {
        self.state.sessions.lock().await.get(id).cloned().ok_or_else(|| {
            ToolError::new(
                ErrorCode::NoSession,
                format!("no session '{id}'; call session_status to list sessions"),
            )
        })
    }

    /// Registered KiCad GUIs that still answer. Records of instances that are gone are removed.
    async fn live_registrations(&self) -> Vec<Registration> {
        let dir = registry::registry_dir();
        let mut live = Vec::new();
        for r in registry::list(&dir) {
            if registry::is_reachable(&r, std::time::Duration::from_secs(3)).await {
                live.push(r);
            } else {
                let _ = registry::remove(&dir, &r.socket_path);
            }
        }
        live
    }

    /// The registered GUI to use: the one with `schematic`'s project open, or the only one.
    async fn pick_registration(&self, schematic: Option<&std::path::Path>) -> Result<Registration, ToolError> {
        let live = self.live_registrations().await;
        if live.is_empty() {
            return Err(ToolError::new(
                ErrorCode::NoSession,
                "no KiCad editor is registered: open the project in KiCad 11 and press the \"KiCad AI\" toolbar button",
            ));
        }
        if let Some(schematic) = schematic {
            let folder = schematic.parent().map(|p| p.to_string_lossy().to_lowercase());
            let stem = schematic.file_stem().map(|s| s.to_string_lossy().to_lowercase());
            let matches = |r: &&Registration| {
                r.documents.iter().any(|d| {
                    d.project.as_ref().map(|p| p.to_lowercase()) == stem
                        && d.project_path
                            .as_ref()
                            .map(|p| p.trim_end_matches(['\\', '/']).to_lowercase())
                            == folder
                })
            };
            if let Some(r) = live.iter().find(matches) {
                return Ok(r.clone());
            }
        }
        match live.as_slice() {
            [only] => Ok(only.clone()),
            _ => Err(ToolError::new(
                ErrorCode::InvalidArgument,
                "several KiCad editors are registered; pass schematic_path to choose one",
            )),
        }
    }

    fn instructions(&self) -> String {
        let groups = &self.state.options.tools;
        if groups.contains(&ToolGroup::Review) {
            return REVIEW_INSTRUCTIONS.to_owned();
        }
        if groups.is_empty() {
            return INSTRUCTIONS.to_owned();
        }
        let names: Vec<_> = ToolGroup::ALL
            .iter()
            .filter(|(_, g)| groups.contains(g))
            .map(|(n, _)| *n)
            .collect();
        format!(
            "Only the tools for {} are served here; others named below are not available. {INSTRUCTIONS}",
            names.join(" and ")
        )
    }

    fn refuse_if_read_only(&self) -> Result<(), ToolError> {
        if self.state.options.read_only {
            Err(ToolError::new(
                ErrorCode::ReadOnlyMode,
                "the server runs in read-only mode",
            ))
        } else {
            Ok(())
        }
    }

    /// A private scratch folder for one tool call (ERC copies, renders).
    fn scratch_dir(&self, session_id: &str, purpose: &str, cid: &str) -> Result<PathBuf, ToolError> {
        let dir = self
            .state
            .options
            .session
            .runtime_dir
            .join(session_id)
            .join(format!("{purpose}-{cid}"));
        std::fs::create_dir_all(&dir)
            .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cannot create {}: {e}", dir.display())))?;
        Ok(dir)
    }

    /// Validates, lays out, and stores a plan; returns its client view.
    /// A circuit plan for one sheet instance (Phase 17.5): new references avoid every sheet's,
    /// the layout goes below what is on the sheet, ports get their labels, and names their path.
    async fn make_plan_on(
        &self,
        session: &Arc<AnySession>,
        spec: CircuitSpec,
        sheet: Option<&str>,
    ) -> Result<serde_json::Value, ToolError> {
        let target = self.sheet_of(session, sheet).await?;
        let tree = session.hierarchy().await?;
        if !tree.is_hierarchical() && target.is_none() && spec.nets.iter().all(|n| n.port.is_none()) {
            return self.make_plan(session, spec).await;
        }
        if let Some(t) = &target {
            if tree.instances_of(&t.file).len() > 1 {
                return Err(ToolError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "{} is used by {} sheets; build the circuit on a sheet used once, then add instances \
                         (sch_sheet_plan) and annotate (sch_annotate_plan)",
                        t.file,
                        tree.instances_of(&t.file).len()
                    ),
                ));
            }
        }
        let ids = kicad_domain::library_ids_for(&spec);
        let library = session.library_symbols(&ids).await?;
        let mut references = std::collections::BTreeSet::new();
        for i in tree.instances() {
            let s = if i.is_root() { None } else { Some(i) };
            references.extend(session.list_symbols_on(s).await?.into_iter().map(|s| s.reference));
        }
        let here = session.list_symbols_on(target.as_ref()).await?;
        let existing = kicad_domain::plan::ExistingDocument {
            references,
            max_y: here
                .iter()
                .map(|s| kicad_domain::Nm::from_mm(s.position_mm.y).unwrap_or_default())
                .max(),
        };
        let mut plan = plan_circuit(&spec, &library, &existing);
        kicad_domain::hierarchy::finish_circuit_plan(&mut plan, &spec, &library, target.as_ref());
        self.store_plan(session, plan).await
    }

    async fn make_plan(&self, session: &Arc<AnySession>, spec: CircuitSpec) -> Result<serde_json::Value, ToolError> {
        let ids = kicad_domain::library_ids_for(&spec);
        let library = session.library_symbols(&ids).await?;
        let existing = session.existing_document().await?;
        let plan = plan_circuit(&spec, &library, &existing);
        self.store_plan(session, plan).await
    }

    /// Stores a plan against the document's current fingerprint and returns its client view.
    async fn store_plan(&self, session: &Arc<AnySession>, plan: OperationPlan) -> Result<serde_json::Value, ToolError> {
        let fingerprint = session.fingerprint().await?;
        let mut plans = self.state.plans.lock().await;
        let stored = StoredPlan {
            session_id: session.id().to_owned(),
            plan,
            fingerprint,
            applied_with: None,
        };
        let view_plan = stored.plan.clone();
        let id = plans.insert(stored);
        Ok(plan_view(&id, &view_plan))
    }

    /// The library symbols a redraw of `design` needs: its own parts, and the power symbols for
    /// the net names once the circuit can be read at all.
    async fn redraw_library(
        &self,
        session: &Arc<AnySession>,
        design: &kicad_domain::SchematicDesign,
        nets: &[kicad_domain::NetInfo],
    ) -> Result<BTreeMap<kicad_domain::LibraryId, kicad_domain::plan::LibrarySymbol>, ToolError> {
        let mut ids = kicad_domain::design_library_ids(design);
        let mut library = session.library_symbols(&ids).await?;
        if let Ok(spec) = kicad_domain::tidy_spec(design, nets) {
            ids.extend(kicad_domain::library_ids_for(&spec));
            ids.sort();
            ids.dedup();
            library = session.library_symbols(&ids).await?;
        }
        Ok(library)
    }

    /// The sheet instance a tool's `sheet` argument names; `None` for the root (or no argument).
    async fn sheet_of(
        &self,
        session: &Arc<AnySession>,
        sheet: Option<&str>,
    ) -> Result<Option<kicad_domain::hierarchy::SheetInstance>, ToolError> {
        let Some(sheet) = sheet.filter(|s| !s.trim().is_empty() && s.trim() != "/") else {
            return Ok(None);
        };
        let tree = session.hierarchy().await?;
        let found = tree.resolve(sheet)?.clone();
        Ok(if found.is_root() { None } else { Some(found) })
    }

    /// Every part of the project (Phase 17.8): one design with the symbols of every sheet
    /// instance, each with that instance's reference, for the BOM tools.
    async fn project_design(&self, session: &Arc<AnySession>) -> Result<kicad_domain::SchematicDesign, ToolError> {
        let (tree, designs) = self.all_sheets(session).await?;
        if !tree.is_hierarchical() {
            return session.design().await;
        }
        let mut all = designs.get("/").cloned().unwrap_or_default();
        for (path, d) in designs {
            if path != "/" {
                all.symbols.extend(d.symbols);
            }
        }
        Ok(all)
    }

    /// The tree and the designs of every instance, by path.
    async fn all_sheets(
        &self,
        session: &Arc<AnySession>,
    ) -> Result<
        (
            kicad_domain::hierarchy::SheetTree,
            BTreeMap<String, kicad_domain::SchematicDesign>,
        ),
        ToolError,
    > {
        let tree = session.hierarchy().await?;
        let mut designs = BTreeMap::new();
        for i in tree.instances() {
            let sheet = if i.is_root() { None } else { Some(i) };
            designs.insert(i.path.clone(), session.design_on(sheet).await?);
        }
        Ok((tree, designs))
    }

    /// What a plan on one sheet instance needs about the rest of the hierarchy (Phase 17.3): the
    /// other instances of its file with their references, and the parent's nets at each
    /// instance's sheet pins.
    async fn sheet_context(
        &self,
        session: &Arc<AnySession>,
        sheet: Option<&kicad_domain::hierarchy::SheetInstance>,
        design: &kicad_domain::SchematicDesign,
        nets: &[kicad_domain::NetInfo],
    ) -> Result<kicad_domain::hierarchy::SheetContext, ToolError> {
        let mut ctx = kicad_domain::hierarchy::SheetContext {
            target: sheet.cloned(),
            target_refs: design.symbols.iter().map(|s| s.reference.clone()).collect(),
            ..Default::default()
        };
        let Some(target) = sheet else { return Ok(ctx) };
        let tree = session.hierarchy().await?;
        let by_id: BTreeMap<&str, &str> = design
            .symbols
            .iter()
            .map(|s| (s.id.as_str(), s.reference.as_str()))
            .collect();
        for other in tree.instances_of(&target.file) {
            if other.ids != target.ids {
                let d = session.design_on(Some(other)).await?;
                let map = d
                    .symbols
                    .iter()
                    .filter_map(|s| Some((by_id.get(s.id.as_str())?.to_string(), s.reference.clone())))
                    .collect();
                ctx.others.push((other.clone(), map));
            }
            let Some(parent) = tree.parent_of(other) else { continue };
            let parent_sheet = if parent.is_root() { None } else { Some(parent) };
            let parent_design = session.design_on(parent_sheet).await?;
            let library = session
                .library_symbols(&kicad_domain::design_library_ids(&parent_design))
                .await?;
            let mut nets = nets.to_vec();
            kicad_domain::own_power_pins(&parent_design, &library, &mut nets);
            let Some(symbol) = parent_design
                .sheets
                .iter()
                .find(|s| other.ids.last().is_some_and(|id| id.eq_ignore_ascii_case(&s.id)))
            else {
                continue;
            };
            let ports = symbol
                .pins
                .iter()
                .map(|pin| {
                    let net =
                        kicad_domain::connectivity::net_at(&parent_design, &library, &nets, pin.position).map(|n| {
                            n.pins
                                .iter()
                                .filter(|p| !p.reference.starts_with('#'))
                                .map(|p| format!("{}.{}", p.reference, p.pin))
                                .collect::<std::collections::BTreeSet<_>>()
                        });
                    (pin.name.clone(), net.filter(|p| !p.is_empty()))
                })
                .collect();
            ctx.ports.insert(other.path.clone(), ports);
        }
        Ok(ctx)
    }

    /// One sheet, its nets, and the library symbols of its parts: what every planner that changes
    /// an existing drawing needs.
    async fn sheet_view(&self, session: &Arc<AnySession>, sheet: Option<&str>) -> Result<SheetView, ToolError> {
        let sheet = self.sheet_of(session, sheet).await?;
        self.sheet_view_on(session, sheet, session.netlist().await?).await
    }

    async fn sheet_view_on(
        &self,
        session: &Arc<AnySession>,
        sheet: Option<kicad_domain::hierarchy::SheetInstance>,
        nets: Vec<kicad_domain::NetInfo>,
    ) -> Result<SheetView, ToolError> {
        let design = session.design_on(sheet.as_ref()).await?;
        let library = session
            .library_symbols(&kicad_domain::design_library_ids(&design))
            .await?;
        let path = sheet.as_ref().map_or("/", |s| s.path.as_str());
        let (view, back) = kicad_domain::hierarchy::port_view(&design, &library, &nets, path);
        Ok(SheetView {
            sheet,
            design,
            library,
            nets,
            view,
            back,
        })
    }

    /// The references used on the sheets other than `sheet`.
    async fn references_elsewhere(
        &self,
        session: &Arc<AnySession>,
        sheet: Option<&kicad_domain::hierarchy::SheetInstance>,
    ) -> Result<std::collections::BTreeSet<String>, ToolError> {
        let tree = session.hierarchy().await?;
        let mut taken = std::collections::BTreeSet::new();
        for i in tree.instances() {
            if i.is_root() && sheet.is_none() || sheet.is_some_and(|s| s.ids == i.ids) {
                continue;
            }
            let on = (!i.is_root()).then_some(i);
            taken.extend(session.list_symbols_on(on).await?.into_iter().map(|s| s.reference));
        }
        Ok(taken)
    }

    /// Whether the sheet's file is drawn by several instances. New power symbols get a reference
    /// for one instance only, so such a sheet cannot be redrawn.
    async fn shared_sheet(
        &self,
        session: &Arc<AnySession>,
        sheet: Option<&kicad_domain::hierarchy::SheetInstance>,
    ) -> Result<Option<kicad_domain::Finding>, ToolError> {
        let Some(sheet) = sheet else { return Ok(None) };
        let tree = session.hierarchy().await?;
        let paths: Vec<String> = tree.instances_of(&sheet.file).iter().map(|i| i.path.clone()).collect();
        Ok((paths.len() > 1).then(|| kicad_domain::Finding {
            severity: kicad_domain::Severity::Error,
            code: "TIDY_SHARED_SHEET",
            message: format!(
                "{} is drawn by {} sheets, and new power symbols would have a reference on one of them only; move parts \
                 with sch_arrange_plan and wire them with sch_wire_plan instead",
                sheet.file,
                paths.len()
            ),
            objects: paths,
        }))
    }

    /// Where a sheet that is drawn again stands: the page it is on, and what the rest of the
    /// project holds.
    async fn redraw_scope(
        &self,
        session: &Arc<AnySession>,
        on: &SheetView,
        expected: Vec<kicad_domain::plan::ExpectedNet>,
    ) -> Result<kicad_domain::tidy::SheetScope, ToolError> {
        Ok(kicad_domain::tidy::SheetScope {
            taken: self.references_elsewhere(session, on.sheet.as_ref()).await?,
            // A page that cannot be read only means the drawing is not kept on it.
            page_mm: session
                .sheet_on(on.sheet.as_ref())
                .await
                .ok()
                .and_then(|s| kicad_domain::sheet::size_mm(&s.page)),
            sub_sheet: on.sheet.as_ref().map(|s| (s.path.clone(), expected)),
        })
    }

    /// Reads a sheet and plans how to lay it out again. Nothing is changed.
    async fn tidy_plan_on(
        &self,
        session: &Arc<AnySession>,
        hints: &kicad_domain::LayoutHints,
        sheet: Option<&str>,
    ) -> Result<(SheetView, OperationPlan), ToolError> {
        let on = self.sheet_view(session, sheet).await?;
        let library = self.redraw_library(session, &on.design, &on.view).await?;
        let scope = self
            .redraw_scope(session, &on, kicad_domain::edits::expected_from(&on.nets))
            .await?;
        let mut plan = kicad_domain::plan_tidy_on(&on.design, &on.view, &library, hints, &scope);
        plan.target_sheet = on.target();
        plan.findings
            .extend(self.shared_sheet(session, on.sheet.as_ref()).await?);
        Ok((on, plan))
    }

    /// Plans the wiring of a sheet again with its parts where they are.
    async fn reconnect_plan_on(
        &self,
        session: &Arc<AnySession>,
        sheet: Option<&str>,
        use_current_nets: bool,
    ) -> Result<OperationPlan, ToolError> {
        let mut on = self.sheet_view(session, sheet).await?;
        let path = on.sheet.as_ref().map_or("/", |s| s.path.as_str()).to_owned();
        let (remembered, others_moved) = {
            let intended = self.state.intended.lock().await;
            let key = (session.id().to_owned(), path.clone());
            let others = intended.keys().any(|k| k.0 == key.0 && k.1 != key.1);
            (intended.get(&key).cloned(), others)
        };
        let source = match remembered {
            Some(kept) if !use_current_nets => {
                on.nets = kept.nets;
                on.view = kept.view;
                "the circuit as it was before the parts were moved"
            }
            _ => "the circuit as KiCad reads it now",
        };
        let mut expected = kicad_domain::edits::expected_from(&on.nets);
        if others_moved {
            // Another sheet's parts have left their wires too: of a net that reaches beyond this
            // sheet, only the pins here can be checked until that sheet is connected again.
            let here: std::collections::BTreeSet<&str> =
                on.design.symbols.iter().map(|s| s.reference.as_str()).collect();
            for net in &mut expected {
                let all = net.pins.len();
                net.pins
                    .retain(|p| p.rsplit_once('.').is_some_and(|(r, _)| here.contains(r)));
                if net.pins.len() < all {
                    net.at_least = true;
                    net.name_open = true;
                }
            }
            expected.retain(|n| !n.pins.is_empty());
        }
        let library = self.redraw_library(session, &on.design, &on.view).await?;
        let scope = self.redraw_scope(session, &on, expected).await?;
        let mut plan = kicad_domain::plan_reconnect_on(&on.design, &on.view, &library, &scope);
        plan.circuit = "reconnect".into();
        plan.target_sheet = on.target();
        plan.findings
            .extend(self.shared_sheet(session, on.sheet.as_ref()).await?);
        plan.findings.push(kicad_domain::Finding {
            severity: kicad_domain::Severity::Warning,
            code: "RECONNECT_NETS_FROM",
            message: format!("the connections are drawn from {source}"),
            objects: vec![],
        });
        Ok(plan)
    }

    /// Keeps the circuit of a sheet as it is before its first arrange. Returns whether this call
    /// kept it.
    async fn remember_circuit(&self, session: &Arc<AnySession>, plan: &OperationPlan) -> bool {
        let path = plan.target_sheet.as_ref().map_or("/", |t| t.path.as_str());
        let key = (session.id().to_owned(), path.to_owned());
        let kept = {
            let intended = self.state.intended.lock().await;
            if intended.contains_key(&key) {
                return false;
            }
            // When another sheet waits to be connected again, KiCad no longer reports its nets.
            intended
                .iter()
                .find(|(k, _)| k.0 == key.0)
                .map(|(_, kept)| kept.nets.clone())
        };
        let nets = match kept {
            Some(nets) => nets,
            None => match session.netlist().await {
                Ok(nets) => nets,
                Err(_) => return false,
            },
        };
        let Ok(on) = self.sheet_view_on(session, plan.target_sheet.clone(), nets).await else {
            return false;
        };
        let kept = Intended {
            nets: on.nets,
            view: on.view,
        };
        self.state.intended.lock().await.insert(key, kept);
        true
    }

    /// The footprint libraries on this machine, with the session's project when one is given.
    async fn footprint_libraries(
        &self,
        session_id: Option<&str>,
    ) -> Result<kicad_session::footprints::FootprintLibraries, ToolError> {
        let project = match session_id {
            Some(id) => self
                .session(id)
                .await?
                .document_path()
                .parent()
                .map(std::path::Path::to_path_buf),
            None => None,
        };
        Ok(kicad_session::footprints::FootprintLibraries::discover(
            self.installs().await,
            project.as_deref(),
        ))
    }

    /// The symbol libraries on this machine, with the project's own when a session is given.
    async fn symbol_libraries(
        &self,
        session_id: Option<&str>,
    ) -> Result<kicad_session::symbols::SymbolLibraries, ToolError> {
        let project = match session_id {
            Some(id) => Some(match self.session(id).await {
                Ok(s) => s.document_path().parent().map(std::path::Path::to_path_buf),
                Err(_) => self
                    .board(id)
                    .await?
                    .document_path()
                    .parent()
                    .map(std::path::Path::to_path_buf),
            }),
            None => None,
        };
        Ok(kicad_session::symbols::SymbolLibraries::discover(
            self.installs().await,
            project.flatten().as_deref(),
        ))
    }

    /// The footprint libraries on this machine, with a project folder's own libraries.
    async fn footprint_libraries_in(
        &self,
        project: Option<&std::path::Path>,
    ) -> kicad_session::footprints::FootprintLibraries {
        kicad_session::footprints::FootprintLibraries::discover(self.installs().await, project)
    }

    /// Stores a planner's result and answers with the plan.
    async fn store_and_reply(
        &self,
        cid: &str,
        session: &Arc<AnySession>,
        plan: Result<OperationPlan, ToolError>,
    ) -> CallToolResult {
        match plan {
            Ok(plan) => match self.store_plan(session, plan).await {
                Ok(view) => envelope::ok(cid, view, live(session), vec![]),
                Err(e) => envelope::error(cid, &e),
            },
            Err(e) => envelope::error(cid, &e),
        }
    }

    async fn describe_layout(
        &self,
        session: &Arc<AnySession>,
        sheet: Option<&kicad_domain::hierarchy::SheetInstance>,
    ) -> Result<serde_json::Value, ToolError> {
        let design = session.design_on(sheet).await?;
        let nets = session.netlist().await?;
        let library = session
            .library_symbols(&kicad_domain::design_library_ids(&design))
            .await?;
        let net_of: BTreeMap<String, String> = nets
            .iter()
            .flat_map(|n| {
                n.pins.iter().map(move |p| {
                    (
                        format!("{}.{}", p.reference, p.pin),
                        n.name.trim_start_matches('/').to_owned(),
                    )
                })
            })
            .collect();
        let mm = |p: kicad_domain::Point| serde_json::json!({ "x": round2(p.x.to_mm()), "y": round2(p.y.to_mm()) });
        let facing = |d: kicad_domain::Dir| match d {
            kicad_domain::Dir::Left => "left",
            kicad_domain::Dir::Right => "right",
            kicad_domain::Dir::Up => "up",
            kicad_domain::Dir::Down => "down",
        };
        let mut parts = Vec::new();
        for s in design.symbols.iter().filter(|s| !s.reference.starts_with("#PWR")) {
            let def = kicad_domain::LibraryId::parse(&s.library_id)
                .ok()
                .and_then(|id| library.get(&id));
            let pins: Vec<_> = def
                .map(|d| {
                    d.pins
                        .iter()
                        .filter(|p| p.unit == 0 || p.unit == s.unit)
                        .filter_map(|p| {
                            let at = s.position + s.orientation.apply(p.local)?;
                            let mut pin = serde_json::json!({
                                "number": p.number, "name": p.name,
                                "x": round2(at.x.to_mm()), "y": round2(at.y.to_mm()),
                                "faces": facing(p.outward.transformed(s.orientation)),
                            });
                            if let Some(net) = net_of.get(&format!("{}.{}", s.reference, p.number)) {
                                pin["net"] = net.clone().into();
                            }
                            Some(pin)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let body = def
                .and_then(|d| d.body)
                .map(|b| b.transformed(s.orientation).translate(s.position));
            parts.push(serde_json::json!({
                "reference": s.reference, "value": s.value, "library_id": s.library_id,
                "at": mm(s.position),
                "rotation_deg": s.orientation.rotation_deg,
                "mirror": match (s.orientation.mirror_x, s.orientation.mirror_y) {
                    (false, false) => "none", (true, false) => "x", (false, true) => "y", (true, true) => "both" },
                "body": body.map(|b| serde_json::json!({ "min": mm(b.min), "max": mm(b.max) })),
                "text": s.fields.iter().map(|f| serde_json::json!({
                    "field": f.name, "text": f.text, "at": mm(f.position), "hidden": f.hidden,
                    "area": f.bounds().map(|b| serde_json::json!({ "min": mm(b.min), "max": mm(b.max) })) })).collect::<Vec<_>>(),
                "pins": pins,
            }));
        }
        let dir = |d: kicad_domain::Dir| facing(d);
        let port_labels = |labels: &[kicad_domain::schematic::DesignPortLabel]| {
            labels
                .iter()
                .map(|l| {
                    serde_json::json!({
                        "id": l.id, "text": l.text, "at": mm(l.position), "direction": dir(l.direction), "shape": l.shape })
                })
                .collect::<Vec<_>>()
        };
        Ok(serde_json::json!({
            "units": "mm; x grows right, y grows down; the grid is 1.27 mm",
            "parts": parts,
            "power_symbols": design.symbols.iter().filter(|s| s.reference.starts_with("#PWR")).count(),
            "power_symbol_items": design.symbols.iter().filter(|s| s.reference.starts_with('#')).map(|s| serde_json::json!({
                "id": s.id, "net": s.value, "at": mm(s.position) })).collect::<Vec<_>>(),
            "wires": design.wires.iter().map(|w| serde_json::json!({ "id": w.id, "from": mm(w.start), "to": mm(w.end) })).collect::<Vec<_>>(),
            "labels": design.labels.iter().map(|l| serde_json::json!({
                "id": l.id, "text": l.text, "at": mm(l.position), "direction": dir(l.direction) })).collect::<Vec<_>>(),
            "global_labels": port_labels(&design.global_labels),
            "hierarchical_labels": port_labels(&design.hier_labels),
            "junctions": design.junctions.iter().map(|j| serde_json::json!({ "id": j.id, "at": mm(j.position) })).collect::<Vec<_>>(),
            "no_connects": design.no_connects.iter().map(|n| mm(n.position)).collect::<Vec<_>>(),
            "sheet_symbols": design.sheets.iter().map(|s| serde_json::json!({
                "name": s.name, "min": mm(s.position), "max": mm(s.position + s.size),
                "pins": s.pins.iter().map(|p| serde_json::json!({ "name": p.name, "at": mm(p.position) })).collect::<Vec<_>>() })).collect::<Vec<_>>(),
            "notes": design.texts.iter().map(|t| serde_json::json!({
                "id": t.id, "text": t.text, "at": mm(t.position), "size": round2(t.size.to_mm()),
                "area": { "min": mm(t.bounds().min), "max": mm(t.bounds().max) } })).collect::<Vec<_>>(),
            "drawings": design.shapes.iter().map(|s| serde_json::json!({
                "id": s.id, "shape": s.kind, "filled": s.filled, "stroke": stroke_view(&s.stroke) })).collect::<Vec<_>>(),
        }))
    }

    /// Applies a stored plan once per idempotency key.
    async fn apply_planned(&self, cid: &str, session: &Arc<AnySession>, plan_id: &str, key: &str) -> CallToolResult {
        if !(8..=128).contains(&key.len()) {
            return envelope::error(
                cid,
                &ToolError::new(ErrorCode::InvalidArgument, "idempotency_key must be 8–128 characters"),
            );
        }
        let (plan, fingerprint) = {
            let plans = self.state.plans.lock().await;
            if let Some((previous_plan, envelope)) = plans.previous_apply(key) {
                if previous_plan == plan_id {
                    let mut replay = envelope.clone();
                    if let Some(w) = replay.get_mut("warnings").and_then(|w| w.as_array_mut()) {
                        w.push("replayed: this idempotency key was already applied; nothing was changed".into());
                    }
                    return CallToolResult::structured(replay);
                }
                return envelope::error(
                    cid,
                    &ToolError::new(
                        ErrorCode::InvalidArgument,
                        format!("idempotency_key was already used for {previous_plan}"),
                    ),
                );
            }
            let Some(stored) = plans.get(plan_id) else {
                return envelope::error(
                    cid,
                    &ToolError::new(ErrorCode::StalePlan, format!("no plan '{plan_id}'; make a new plan")),
                );
            };
            if stored.session_id != session.id() {
                return envelope::error(
                    cid,
                    &ToolError::new(
                        ErrorCode::InvalidArgument,
                        format!("{plan_id} belongs to another session"),
                    ),
                );
            }
            if let Some(used) = &stored.applied_with {
                return envelope::error(
                    cid,
                    &ToolError::new(
                        ErrorCode::StalePlan,
                        format!("{plan_id} was already applied (key {used}); make a new plan"),
                    ),
                );
            }
            (stored.plan.clone(), stored.fingerprint.clone())
        };

        // Moving or deleting parts leaves their wires behind, so KiCad stops reporting the circuit
        // the person meant. Keep what it reported just before the first such change.
        let kept = plan.circuit == "arrange" && self.remember_circuit(session, &plan).await;
        let result = session.apply_plan(&plan, &fingerprint).await;
        let connected = plan.circuit == "reconnect" && result.as_ref().is_ok_and(|r| r.verified);
        // An arrange that changed nothing leaves nothing to connect again.
        let refused = result.as_ref().is_err_and(|e| {
            matches!(
                e.mutation_state,
                kicad_domain::MutationState::NotStarted | kicad_domain::MutationState::NotApplied
            )
        });
        if connected || (kept && refused) {
            let path = plan.target_sheet.as_ref().map_or("/", |t| t.path.as_str());
            self.state
                .intended
                .lock()
                .await
                .remove(&(session.id().to_owned(), path.to_owned()));
        }
        let envelope = match &result {
            Ok(report) => {
                let (state, warnings) = if report.verified {
                    (ResultState::Done, vec![])
                } else {
                    (
                        ResultState::Partial,
                        vec!["applied, but KiCad's connectivity differs from the plan; see verification".to_owned()],
                    )
                };
                envelope::ok_with_state(cid, state, report, live(session), warnings)
            }
            Err(e) => envelope::error(cid, e),
        };
        // A refusal before anything changed may be retried with the same key; anything else is final.
        let final_outcome = match &result {
            Ok(_) => true,
            Err(e) => e.mutation_state != kicad_domain::MutationState::NotStarted,
        };
        if final_outcome {
            let mut plans = self.state.plans.lock().await;
            if let Some(stored) = plans.get_mut(plan_id) {
                stored.applied_with = Some(key.to_owned());
            }
            if let Some(value) = envelope::structured(&envelope) {
                plans.record_apply(key.to_owned(), plan_id.to_owned(), value.clone());
            }
        }
        envelope
    }
}

#[tool_router(router = tool_router)]
impl KicadAiServer {
    #[tool(
        name = "session_status",
        description = "List KiCad installs and open sessions, or report one session (schematic or board): KiCad version, document, \
liveness, unsaved changes, whether the file on disk changed since the session read it (file_changed_on_disk, with a note on what to do), and the capability matrix (which features are available and through which backend)."
    )]
    pub async fn session_status(&self, Parameters(args): Parameters<StatusArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Some(id) = args.session_id {
            let board = self.state.boards.lock().await.get(&id).cloned();
            if let Some(board) = board {
                return envelope::ok(&cid, board.status().await, pcb_tools::board_provenance(&board), vec![]);
            }
            return match self.session(&id).await {
                Ok(session) => {
                    let status = session.status().await;
                    let prov = provenance(&status);
                    envelope::ok(&cid, status, vec![prov], vec![])
                }
                Err(e) => envelope::error(&cid, &e),
            };
        }

        let installs: Vec<_> = self
            .installs()
            .await
            .iter()
            .map(|i| InstallInfo {
                cli: i.cli.display().to_string(),
                version: &i.version.full,
                series: i.version.series(),
                development_build: i.version.is_development_build(),
                found_via: i.source,
            })
            .collect();
        let sessions: Vec<_> = self.state.sessions.lock().await.values().cloned().collect();
        let mut statuses = Vec::new();
        for s in sessions {
            statuses.push(s.status().await);
        }
        let warnings = if installs.iter().any(|i| i.series >= 11) {
            vec![]
        } else {
            vec!["no KiCad 11 (or 10.99 nightly) install found: only file sessions are available".to_owned()]
        };
        // Registered KiCad editors (the token is never shown).
        let gui_editors: Vec<_> = self
            .live_registrations()
            .await
            .iter()
            .map(|r| {
                serde_json::json!({
                    "kicad_version": r.kicad_version,
                    "projects": r.documents.iter().filter(|d| d.kind == "schematic").map(|d| serde_json::json!({ "project": d.project, "folder": d.project_path })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let mut boards = Vec::new();
        for b in self.state.boards.lock().await.values().cloned().collect::<Vec<_>>() {
            boards.push(b.status().await);
        }
        envelope::ok(
            &cid,
            serde_json::json!({
                "boards": boards,
                "server": { "name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION") },
                "kicad_installs": installs,
                "autorouter": {
                    "configured": self.state.options.freerouting.is_some(),
                    "program": self.state.options.freerouting.as_ref().map(|f| f.program.display().to_string()),
                    "tool": "pcb_autoroute_plan",
                    "setup": "install.ps1 -FreeroutingOnly, then restart the server (see the README)",
                },
                "parts_lookup": {
                    "tool": "parts_lookup",
                    "source": kicad_domain::parts::active_source().describe(),
                },
                "gui_editors": gui_editors,
                "sessions": statuses,
            }),
            vec![],
            warnings,
        )
    }

    #[tool(
        name = "session_open",
        description = "Open a .kicad_sch file (or create a new one with create: true) in a new session. The \
headless provider starts a private KiCad 11 API server owned by this MCP server; the file provider works on \
the file directly (KiCad 10 or 11, no KiCad running) and checks every change with kicad-cli before it \
replaces the file; the gui provider drives the editor the user has open. Refuses a file that a KiCad editor \
has open, unless read_only is true (file provider: the file is then read, never written). Returns the session status, including its capability matrix."
    )]
    pub async fn session_open(&self, Parameters(args): Parameters<OpenArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let path = args.schematic_path.as_ref().map(PathBuf::from);
        if path.as_ref().is_some_and(|p| !p.is_absolute()) {
            return envelope::error(
                &cid,
                &ToolError::new(ErrorCode::InvalidArgument, "schematic_path must be an absolute path"),
            );
        }
        let installs = self.installs().await.to_vec();
        let opened: Result<AnySession, ToolError> = match args.provider {
            ProviderArg::Headless | ProviderArg::File => {
                let Some(path) = path else {
                    return envelope::error(
                        &cid,
                        &ToolError::new(
                            ErrorCode::InvalidArgument,
                            "schematic_path is required for headless and file sessions",
                        ),
                    );
                };
                let target = if args.create {
                    OpenTarget::New(path)
                } else {
                    OpenTarget::Existing(path)
                };
                if args.read_only && !matches!(args.provider, ProviderArg::File) {
                    return envelope::error(
                        &cid,
                        &ToolError::new(
                            ErrorCode::InvalidArgument,
                            "read_only is for the file provider (the headless and gui providers have no lock to get around)",
                        ),
                    );
                }
                if matches!(args.provider, ProviderArg::File) {
                    // A file session writes the new file straight away.
                    if args.create {
                        if let Err(e) = self.refuse_if_read_only() {
                            return envelope::error(&cid, &e);
                        }
                    }
                    FileSession::open_with(&self.state.options.session, &installs, target, args.read_only)
                        .await
                        .map(AnySession::from)
                } else {
                    Session::open_headless(&self.state.options.session, &installs, target)
                        .await
                        .map(AnySession::from)
                }
            }
            ProviderArg::Gui => {
                if args.create {
                    return envelope::error(
                        &cid,
                        &ToolError::new(
                            ErrorCode::InvalidArgument,
                            "create is only for headless sessions; create the project in KiCad",
                        ),
                    );
                }
                match self.pick_registration(path.as_deref()).await {
                    Ok(registration) => {
                        Session::open_gui(&self.state.options.session, &installs, &registration, path.as_deref())
                            .await
                            .map(AnySession::from)
                    }
                    Err(e) => Err(e),
                }
            }
        };
        match opened {
            Ok(session) => {
                let session = Arc::new(session);
                let status = session.status().await;
                self.state
                    .sessions
                    .lock()
                    .await
                    .insert(session.id().to_owned(), session);
                let prov = provenance(&status);
                envelope::ok(&cid, status, vec![prov], vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "session_close",
        description = "Close a session and stop its KiCad server. Refuses while the document has unsaved \
changes unless discard_unsaved is true."
    )]
    pub async fn session_close(&self, Parameters(args): Parameters<CloseArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        match session.close(args.discard_unsaved).await {
            Ok(discarded) => {
                self.state.sessions.lock().await.remove(&args.session_id);
                self.state.plans.lock().await.forget_session(&args.session_id);
                self.state.intended.lock().await.retain(|k, _| k.0 != args.session_id);
                self.forget_applies(&args.session_id).await;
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
        name = "session_reload",
        description = "Read the schematic of the session from its file again: after another program or a version \\ncontrol checkout changed the file, or to drop changes made in the open document. With unsaved changes it \\nrefuses and lists what would be lost; pass discard_unsaved: true to go ahead. Plans made before the \\nreload are dropped. A file session reads the file each time, so there is nothing to drop."
    )]
    pub async fn session_reload(&self, Parameters(args): Parameters<CloseArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        match session.reload(args.discard_unsaved).await {
            Ok(report) => {
                self.state.plans.lock().await.forget_session(&args.session_id);
                envelope::ok(&cid, report, live(&session), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "session_list_documents",
        description = "Documents open in the session's KiCad instance (schematics and boards), as KiCad reports them."
    )]
    pub async fn session_list_documents(&self, Parameters(args): Parameters<SessionArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        match self.session(&args.session_id).await {
            Ok(session) => match session.open_documents().await {
                Ok(docs) => envelope::ok(&cid, serde_json::json!({ "documents": docs }), live(&session), vec![]),
                Err(e) => envelope::error(&cid, &e),
            },
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_list_symbols",
        description = "Every placed symbol on one sheet of the session's schematic (the root unless \
`sheet` names another; `sheet: \"all\"` lists every sheet instance): id (stable UUID), reference, value, \
library id, footprint, position in mm, orientation, unit, and sheet path. In a sheet used several times, \
each instance has its own references. Read live from KiCad."
    )]
    pub async fn sch_list_symbols(&self, Parameters(args): Parameters<SheetArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let listed = async {
            if args.sheet.as_deref().map(str::trim) == Some("all") {
                let tree = session.hierarchy().await?;
                let mut all = Vec::new();
                for i in tree.instances() {
                    let sheet = if i.is_root() { None } else { Some(i) };
                    let mut symbols = session.list_symbols_on(sheet).await?;
                    for s in &mut symbols {
                        s.sheet_path = i.path.clone();
                    }
                    all.extend(symbols);
                }
                Ok::<_, ToolError>(all)
            } else {
                let sheet = self.sheet_of(&session, args.sheet.as_deref()).await?;
                session.list_symbols_on(sheet.as_ref()).await
            }
        }
        .await;
        match listed {
            Ok(symbols) => envelope::ok(
                &cid,
                serde_json::json!({ "count": symbols.len(), "symbols": symbols }),
                live(&session),
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_get_symbol_pins",
        description = "Pins of one symbol: number, name, electrical type, and connection point on the sheet \
in mm (after the symbol's rotation and mirroring). Wires must end exactly on these points to connect."
    )]
    pub async fn sch_get_symbol_pins(&self, Parameters(args): Parameters<SymbolPinsArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let pins = async {
            let sheet = self.sheet_of(&session, args.sheet.as_deref()).await?;
            session.symbol_pins_on(sheet.as_ref(), &args.symbol).await
        }
        .await;
        match pins {
            Ok(pins) => envelope::ok(&cid, pins, live(&session), vec![]),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_sheet_plan",
        description = "Plan changes to sub-sheets on one sheet (the root unless `sheet` names another): add a \
sheet symbol (a new file, or another instance of a file in use, which then gets its own references), with \
pins; add or remove pins; sync a sheet's pins from the hierarchical labels inside it (sync); move or resize \
a sheet (pins follow); rename; remove (delete_file also deletes an unshared file); and connect a sheet pin to \
a part pin's net on the parent with labels (connect). Sizes grow to fit the pins, which sit on a 2.54 mm \
pitch. Adding a sheet in a headless session saves and reloads the document (KiCad needs that to load the new \
sheet); in the editor it is refused. Every sheet and net is read back after sch_apply_plan. Returns a plan_id."
    )]
    pub async fn sch_sheet_plan(&self, Parameters(args): Parameters<SheetPlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let request = sheet_request(&args)?;
            let tree = session.hierarchy().await?;
            let parent = match args.sheet.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(s) => tree.resolve(s)?.clone(),
                None => tree.root.clone(),
            };
            let parent_sheet = if parent.is_root() { None } else { Some(&parent) };
            let design = session.design_on(parent_sheet).await?;
            let mut children = BTreeMap::new();
            for i in tree
                .instances()
                .into_iter()
                .filter(|i| i.path.starts_with(&parent.path) && i.path != parent.path)
            {
                children.insert(i.path.clone(), session.design_on(Some(i)).await?);
            }
            let nets = session.netlist().await?;
            let library = session
                .library_symbols(&kicad_domain::design_library_ids(&design))
                .await?;
            let mut pin_points = BTreeMap::new();
            for s in &design.symbols {
                let Some(def) = kicad_domain::LibraryId::parse(&s.library_id)
                    .ok()
                    .and_then(|id| library.get(&id))
                else {
                    continue;
                };
                for p in def.pins.iter().filter(|p| p.unit == 0 || p.unit == s.unit) {
                    if let Some(local) = s.orientation.apply(p.local) {
                        pin_points.insert(
                            format!("{}.{}", s.reference, p.number),
                            (s.position + local, p.outward.transformed(s.orientation)),
                        );
                    }
                }
            }
            let input = kicad_domain::sheet_edit::SheetPlanInput {
                tree: &tree,
                parent: &parent,
                design: &design,
                children: &children,
                nets: &nets,
                pin_points: &pin_points,
            };
            Ok::<_, ToolError>(kicad_domain::sheet_edit::plan_sheets(&input, &request))
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "sch_annotate_plan",
        description = "Give every part in the project its own reference. A sheet used several times gives \
each instance its own references, but a new instance, or a part placed in a shared sheet, starts with \
another instance's: those repeated references, and unannotated ones (R?), get new ones, the first instance \
(by page) keeping its own. scheme: sheet_x100 (default; page 3's parts become R301, C302, …) or first_free. \
Units of one part are renamed together. Checked after applying: no reference is repeated. Returns a plan_id."
    )]
    pub async fn sch_annotate_plan(&self, Parameters(args): Parameters<AnnotateArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let (tree, designs) = self.all_sheets(&session).await?;
            let scheme = match args.scheme {
                Some(AnnotateSchemeArg::FirstFree) => kicad_domain::annotate::Scheme::FirstFree,
                _ => kicad_domain::annotate::Scheme::SheetTimes100,
            };
            let (changes, mut findings) =
                kicad_domain::annotate::plan_annotation_with(&tree, &designs, scheme, args.renumber_all);
            if changes.is_empty() {
                findings.push(kicad_domain::Finding {
                    severity: kicad_domain::Severity::Warning,
                    code: "NOTHING_TO_CHANGE",
                    message: "every part already has its own reference".into(),
                    objects: vec![],
                });
            }
            Ok::<_, ToolError>(OperationPlan {
                circuit: "annotate".into(),
                reference_changes: changes,
                findings,
                ..Default::default()
            })
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "sch_hierarchy",
        description = "The sheets of a hierarchical schematic: every sheet instance with its path by names \
(`/CH1/`, which the `sheet` argument of other tools takes), file, page, and depth, and the files used by \
several instances (each instance has its own references). Per sheet symbol: its pins, which have a \
hierarchical label of the same name inside the sheet and which do not, and the labels with no pin. \
Findings: SHEET_PIN_UNMATCHED, HIER_LABEL_UNUSED, GLOBAL_LABEL_SINGLE. Read-only. A one-sheet schematic \
answers with just the root."
    )]
    pub async fn sch_hierarchy(&self, Parameters(args): Parameters<SessionArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let (tree, designs) = match self.all_sheets(&session).await {
            Ok(v) => v,
            Err(e) => return envelope::error(&cid, &e),
        };
        let mut sheet_symbols = Vec::new();
        for parent in tree.instances() {
            let Some(design) = designs.get(&parent.path) else {
                continue;
            };
            for s in &design.sheets {
                let child = parent
                    .children
                    .iter()
                    .find(|c| c.ids.last().map(String::as_str) == Some(s.id.as_str()));
                let labels: std::collections::BTreeSet<String> = child
                    .and_then(|c| designs.get(&c.path))
                    .map(|d| d.hier_labels.iter().map(|l| l.text.clone()).collect())
                    .unwrap_or_default();
                let pins: std::collections::BTreeSet<String> = s.pins.iter().map(|p| p.name.clone()).collect();
                sheet_symbols.push(serde_json::json!({
                    "on": parent.path,
                    "instance": child.map(|c| c.path.clone()),
                    "name": s.name,
                    "file": s.file,
                    "page": s.page,
                    "at_mm": { "x": round2(s.position.x.to_mm()), "y": round2(s.position.y.to_mm()) },
                    "size_mm": { "w": round2(s.size.x.to_mm()), "h": round2(s.size.y.to_mm()) },
                    "pins": s.pins.iter().map(|p| serde_json::json!({
                        "name": p.name, "side": p.side, "shape": p.shape,
                        "at_mm": { "x": round2(p.position.x.to_mm()), "y": round2(p.position.y.to_mm()) },
                        "has_label": labels.contains(&p.name),
                    })).collect::<Vec<_>>(),
                    "labels_without_pin": labels.difference(&pins).collect::<Vec<_>>(),
                }));
            }
        }
        let per_sheet: Vec<_> = tree
            .instances()
            .iter()
            .map(|i| {
                let d = designs.get(&i.path);
                serde_json::json!({
                    "path": i.path,
                    "parts": d.map(|d| d.symbols.iter().filter(|s| !s.reference.starts_with('#')).count()).unwrap_or(0),
                    "hierarchical_labels": d.map(|d| d.hier_labels.iter().map(|l| l.text.clone()).collect::<Vec<_>>()).unwrap_or_default(),
                    "global_labels": d.map(|d| d.global_labels.iter().map(|l| l.text.clone()).collect::<Vec<_>>()).unwrap_or_default(),
                })
            })
            .collect();
        let findings = kicad_domain::hierarchy::port_findings(&tree, &designs);
        envelope::ok(
            &cid,
            serde_json::json!({
                "hierarchical": tree.is_hierarchical(),
                "count": tree.instances().len(),
                "sheets": tree.summary(),
                "shared_files": tree.shared_files(),
                "contents": per_sheet,
                "sheet_symbols": sheet_symbols,
                "findings": findings,
                "note": "Pass a sheet's path as `sheet` to sch_list_symbols, sch_get_symbol_pins, sch_describe_layout, and sch_review. Net names are KiCad's: local and hierarchical names carry the sheet path (/CH1/OUT), global labels and power symbols do not.",
            }),
            live(&session),
            vec![],
        )
    }

    #[tool(
        name = "sch_get_netlist",
        description = "Connectivity as KiCad's netlister sees it, for the whole project (every sheet): each \
net with its symbol pins (reference, pin number, symbol id) and a count of other connected items such as \
wires and labels. In a hierarchical design, names named by local or hierarchical labels carry the sheet \
path (`/CH1/OUT`), global labels and power symbols do not (`GND`), and each sheet instance's pins carry that \
instance's references. Use it to verify that intended connections really exist."
    )]
    pub async fn sch_get_netlist(&self, Parameters(args): Parameters<SessionArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        match self.session(&args.session_id).await {
            Ok(session) => match session.netlist().await {
                Ok(nets) => {
                    let unconnected = nets.iter().filter(|n| n.name.starts_with("unconnected-")).count();
                    envelope::ok(
                        &cid,
                        serde_json::json!({ "count": nets.len(), "unconnected_pins": unconnected, "nets": nets }),
                        from_cli(&session),
                        vec![],
                    )
                }
                Err(e) => envelope::error(&cid, &e),
            },
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_plan_changes",
        description = "Turn a circuit (components and the nets connecting their pins) into an exact plan: \
which symbols are placed where, which references they get, and which wires and labels connect them. \
Nothing is changed. Returns a plan_id for sch_apply_plan, the operations in mm, the nets that must exist \
afterwards, and findings (errors block applying)."
    )]
    pub async fn sch_plan_changes(&self, Parameters(args): Parameters<PlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let spec: CircuitSpec = match serde_json::from_value(args.circuit) {
            Ok(spec) => spec,
            Err(e) => {
                return envelope::error(
                    &cid,
                    &ToolError::new(ErrorCode::InvalidArgument, format!("circuit: {e}")),
                )
            }
        };
        match self.make_plan_on(&session, spec, args.sheet.as_deref()).await {
            Ok(view) => envelope::ok(&cid, view, live(&session), vec![]),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_review",
        description = "Look at the whole drawing of an existing schematic and say what is untidy: symbols \
that overlap, wires that run through a part, power nets named by text instead of a power symbol. Also \
reports whether sch_tidy_plan can redraw it (it handles parts joined by wires, labels of every kind, \
and power symbols, with no-connect flags kept on their pins; buses and sheets with sheet symbols are refused) and how \
much it would change; `next` names the tool for each problem. `sheet` reviews one sheet of a hierarchical design (default the root); a \
hierarchical design also gets a `hierarchy` block with the checks between sheet pins and labels across \
every sheet. A `readiness` block gives the schematic's verdict (ready, candidate, blocked, needs_input) from these \
checks, KiCad's ERC, and hazard detection (mains, high-voltage, and battery nets and parts), each finding with \
the tool that fixes it. record: true keeps it in the project's journal. Read-only. Use sch_render to see it."
    )]
    pub async fn sch_review(&self, Parameters(args): Parameters<SchReviewArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let (on, plan) = match self
            .tidy_plan_on(&session, &Default::default(), args.sheet.as_deref())
            .await
        {
            Ok(v) => v,
            Err(e) => return envelope::error(&cid, &e),
        };
        let SheetView { sheet, design, .. } = on;
        let hierarchy = match self.all_sheets(&session).await {
            Ok((tree, designs)) if tree.is_hierarchical() => Some(serde_json::json!({
                "sheets": tree.instances().len(),
                "shared_files": tree.shared_files(),
                "findings": kicad_domain::hierarchy::port_findings(&tree, &designs),
            })),
            Ok(_) => None,
            Err(e) => return envelope::error(&cid, &e),
        };
        let power = design
            .symbols
            .iter()
            .filter(|s| s.reference.starts_with("#PWR"))
            .count();
        let problems: Vec<String> = match &plan.readability_before {
            Some(r) => r
                .overlapping_symbols
                .iter()
                .map(|(a, b)| format!("{a} and {b} overlap"))
                .chain(
                    r.wires_through_symbols
                        .iter()
                        .map(|(wire, part)| format!("{wire} passes through {part}")),
                )
                .chain(
                    r.labelled_power_nets
                        .iter()
                        .map(|n| format!("{n} is named by a label; a power symbol would be clearer")),
                )
                .chain(
                    r.text_overlaps
                        .iter()
                        .map(|(a, b)| format!("the text of {a} runs into {b}")),
                )
                .collect(),
            None => vec![],
        };
        let blockers: Vec<_> = plan
            .findings
            .iter()
            .filter(|f| f.severity == kicad_domain::Severity::Error)
            .collect();
        let counts = plan.counts();
        let tidy_possible = blockers.is_empty();
        let mut body = serde_json::json!({
            "sheet": sheet.as_ref().map(|s| s.path.clone()).unwrap_or_else(|| "/".into()),
            "hierarchy": hierarchy,
            "parts": design.symbols.len() - power,
            "power_symbols": power,
            "wires": design.wires.len(),
            "labels": design.labels.len(),
            "junctions": design.junctions.len(),
            "notes_and_graphics": design.annotations,
            "unsupported_items": design.unsupported,
            "problems": problems,
            "readability": plan.readability_before,
            "tidy": {
                "possible": tidy_possible,
                "blockers": blockers,
                "would_move": counts.moves,
                "would_remove": counts.removals,
                "would_remove_items": plan.removals.iter().map(|r| r.description.clone()).collect::<Vec<_>>(),
                "would_add": plan.operations.len(),
                "already_tidy": plan.findings.iter().any(|f| f.code == "NOTHING_TO_CHANGE"),
            },
        });
        body["next"] = after_review(&plan, &problems).into();
        body["readiness"] = self.sch_readiness(&session, &body).await;
        envelope::ok(&cid, body, live(&session), vec![])
    }

    #[tool(
        name = "sch_tidy_plan",
        description = "Plan a cleaner layout for an existing schematic: the parts are laid out again with \
signal flow left to right, power and ground as symbols, and wires instead of labels. Every part keeps its \
identity, value, footprint, and fields; the old wires, labels, junctions, and net-naming power symbols are \
replaced. Optional hints steer it: keep (parts that stay where they are), place (parts to put at x_mm, \
y_mm, optionally turned), near (a part next to another, on a side, with a gap). With hints the parts are \
placed as asked and wired by the router, which may join a net with labels where a wire would cross a part. \
Returns a plan_id for sch_apply_plan, with the moves, removals, and additions, the drawing's readability \
before and after, and the nets that must be identical afterwards. `sheet` tidies a sub-sheet from the root \
session: its global and hierarchical labels are drawn again, and every net of the project must stay the same. \
The drawing is kept on the page, or the plan says which page size it needs. Nothing is changed until the plan is \
applied with confirm: true; show it to the user first."
    )]
    pub async fn sch_tidy_plan(&self, Parameters(args): Parameters<TidyArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let hints = match tidy_hints(&args) {
            Ok(h) => h,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = match self.tidy_plan_on(&session, &hints, args.sheet.as_deref()).await {
            Ok((_, plan)) => plan,
            Err(e) => return envelope::error(&cid, &e),
        };
        let next = after_redraw(&plan);
        match self.store_plan(&session, plan).await {
            Ok(mut view) => {
                view["next"] = next.into();
                envelope::ok(&cid, view, live(&session), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_describe_layout",
        description = "Where everything is, for planning moves: each part's reference, value, library id, \
position (mm, y grows downward), rotation, mirroring, body rectangle, and every pin with its position, \
the direction it faces, and its net; plus the wires, labels of every kind, junctions, power symbols, no-connects, \
sheet symbols, notes, and drawings (with line width, style, and colour), with the ids sch_edit_items_plan takes. \
Read-only. Use it before sch_arrange_plan or the hints of sch_tidy_plan."
    )]
    pub async fn sch_describe_layout(&self, Parameters(args): Parameters<SheetArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let layout = async {
            let sheet = self.sheet_of(&session, args.sheet.as_deref()).await?;
            self.describe_layout(&session, sheet.as_ref()).await
        }
        .await;
        match layout {
            Ok(v) => envelope::ok(&cid, v, live(&session), vec![]),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_arrange_plan",
        description = "Plan bare edits of existing parts: move (to x_mm/y_mm or by dx_mm/dy_mm), turn \
(rotate_deg, counter-clockwise from now), mirror, or delete. Only the named parts change; wires, labels, \
and junctions stay where they are, so connections to moved parts BREAK (the plan says how many wires are \
left behind). Place every part where it belongs first, then call sch_reconnect_plan to draw the \
connections again: the circuit as it was before the first move is remembered for that, per sheet; or draw \
the wires you want with sch_wire_plan. `sheet` edits a sub-sheet. Suited to small \
circuits and the start of a design; for a whole sheet use sch_tidy_plan. Returns a plan_id for \
sch_apply_plan (confirm: true after the user has seen it)."
    )]
    pub async fn sch_arrange_plan(&self, Parameters(args): Parameters<ArrangeArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let edits = match arrange_edits(&args) {
            Ok(e) => e,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let sheet = self.sheet_of(&session, args.sheet.as_deref()).await?;
            let design = session.design_on(sheet.as_ref()).await?;
            let library = session
                .library_symbols(&kicad_domain::design_library_ids(&design))
                .await?;
            let mut plan = kicad_domain::plan_arrange(&design, &library, &edits, &args.delete);
            plan.target_sheet = sheet.map(|mut s| {
                s.children.clear();
                s
            });
            Ok::<_, ToolError>(plan)
        }
        .await;
        match plan {
            Ok(plan) => match self.store_plan(&session, plan).await {
                Ok(view) => envelope::ok(&cid, view, live(&session), vec![]),
                Err(e) => envelope::error(&cid, &e),
            },
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_reconnect_plan",
        description = "Plan the wiring again with every part where it is now: all old wires, labels, \
junctions, and net-naming power symbols are replaced by new ones that join exactly the pins of the circuit \
as it was before the first sch_arrange_plan (or as KiCad reads it now, with use_current_nets). Wires go \
around parts and other nets; a net that cannot be wired without crossing is joined by labels instead and \
reported. No part moves. `sheet` wires a sub-sheet from the root session; its global and hierarchical labels are \
drawn again. After sch_apply_plan the nets are verified against KiCad. Returns a plan_id."
    )]
    pub async fn sch_reconnect_plan(&self, Parameters(args): Parameters<ReconnectArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = self
            .reconnect_plan_on(&session, args.sheet.as_deref(), args.use_current_nets)
            .await;
        match plan {
            Ok(plan) => match self.store_plan(&session, plan).await {
                Ok(view) => envelope::ok(&cid, view, live(&session), vec![]),
                Err(e) => envelope::error(&cid, &e),
            },
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_declutter_plan",
        description = "Find text that runs into other text, a wire, or a part (part references and values, \
labels, notes) and plan moving it to the nearest free place beside its part, or turning a label to face \
another way. The text of a PWR_FLAG that cannot be placed anywhere is hidden. Only text changes, so every \
net stays as it is. Run it after sch_tidy_plan or sch_reconnect_plan, whose parts KiCad labels where it \
likes. The extent of text is estimated, so check the result with sch_render. Returns a plan_id."
    )]
    pub async fn sch_declutter_plan(&self, Parameters(args): Parameters<SheetArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let on = self.sheet_view(&session, args.sheet.as_deref()).await?;
            let plan = kicad_domain::plan_declutter(&on.design, &on.view, &on.library);
            Ok::<_, ToolError>(on.finish(plan))
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "sch_label_plan",
        description = "Add, rename, turn, or delete net labels. A label names the net it sits on (on a pin \
`R1.2`, or on a wire at x_mm/y_mm). `kind` makes a global label (joins every net of its name in the project) \
or a hierarchical label (in a sub-sheet: joins the net to the sheet symbol's pin of that name), with a \
`shape`; `sheet` labels a sub-sheet (every instance of a shared sheet gets the label, and each instance's \
nets are checked). Refused when it would give a net a second name, or join two nets by \
accident (pass allow_join to join on purpose). Ids come from sch_describe_layout. Every net is checked \
against KiCad after applying. Returns a plan_id."
    )]
    pub async fn sch_label_plan(&self, Parameters(args): Parameters<LabelPlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let edits = match label_edits(&args) {
            Ok(e) => e,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let sheet = self.sheet_of(&session, args.sheet.as_deref()).await?;
            let design = session.design_on(sheet.as_ref()).await?;
            let nets = session.netlist().await?;
            let library = session
                .library_symbols(&kicad_domain::design_library_ids(&design))
                .await?;
            let path = sheet.as_ref().map(|s| s.path.clone()).unwrap_or_else(|| "/".into());
            let (mut view, back) = kicad_domain::hierarchy::sheet_view(&nets, &path);
            kicad_domain::own_power_pins(&design, &library, &mut view);
            let mut plan = kicad_domain::plan_labels(&design, &view, &library, &edits);
            let ctx = self.sheet_context(&session, sheet.as_ref(), &design, &nets).await?;
            kicad_domain::hierarchy::scope_plan(&mut plan, &view, &back, &ctx);
            Ok::<_, ToolError>(plan)
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "sch_wire_plan",
        description = "Draw wires, and place power symbols, exactly where you say: each wire runs from one end to \
the other, an end being a pin (`U1.3`, or by name `U1.VCC`; `Power.VIN` for a sheet symbol's pin) or a place \
(x_mm, y_mm), through the corners in `via` or, without them, along a path found clear of parts and other nets. \
Junctions are added where they are needed. Refused when a wire would touch or join a net nobody named: joining \
two nets that both have names needs them in `join`. `power` puts symbols such as GND or +3V3 on a pin or a wire. \
Use it to wire a sheet by hand after sch_arrange_plan, or to add one connection; sch_reconnect_plan wires a \
whole sheet by itself. Works on any sheet (`sheet`). Every net is checked against KiCad after applying. Returns \
a plan_id."
    )]
    pub async fn sch_wire_plan(&self, Parameters(args): Parameters<WirePlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let mut request = match wire_request(&args) {
            Ok(r) => r,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let mut on = self.sheet_view(&session, args.sheet.as_deref()).await?;
            let mut shared = None;
            if !request.power.is_empty() {
                request.taken = self.references_elsewhere(&session, on.sheet.as_ref()).await?;
                shared = self.shared_sheet(&session, on.sheet.as_ref()).await?;
                let mut ids = kicad_domain::design_library_ids(&on.design);
                ids.extend(
                    request
                        .power
                        .iter()
                        .filter_map(|p| kicad_domain::LibraryId::parse(&format!("power:{}", p.net)).ok()),
                );
                ids.sort();
                ids.dedup();
                on.library = session.library_symbols(&ids).await?;
            }
            let mut plan = kicad_domain::wiring::plan_wires(&on.design, &on.view, &on.library, &request);
            let ctx = self
                .sheet_context(&session, on.sheet.as_ref(), &on.design, &on.nets)
                .await?;
            kicad_domain::hierarchy::scope_plan(&mut plan, &on.view, &on.back, &ctx);
            plan.findings.extend(shared);
            Ok::<_, ToolError>(plan)
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "sch_shift_plan",
        description = "Move the whole drawing of a sheet at once, by dx_mm and dy_mm or to the middle of its page \
(centre: true): parts, wires, labels, notes, drawings, and sheet symbols together, on the grid, so every \
connection stays. Use it after sch_page_plan made the page smaller or larger, or when a finding says the drawing \
is off the page. Works on any sheet (`sheet`). In a file session everything is moved in the file; in an editor or \
headless session parts are moved and the rest is drawn again, and a sheet with items KiCad's API cannot move \
(images, buses, sheet symbols) is refused. Every net is checked unchanged after applying. Returns a plan_id."
    )]
    pub async fn sch_shift_plan(&self, Parameters(args): Parameters<ShiftArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let to = match (args.centre, args.dx_mm, args.dy_mm) {
            (true, None, None) => Ok(kicad_domain::shift::ShiftTo::Centre),
            (false, dx, dy) if dx.is_some() || dy.is_some() => {
                mm_point(dx.unwrap_or(0.0), dy.unwrap_or(0.0)).map(kicad_domain::shift::ShiftTo::By)
            }
            _ => Err(ToolError::new(
                ErrorCode::InvalidArgument,
                "give dx_mm and dy_mm, or centre: true",
            )),
        };
        let to = match to {
            Ok(t) => t,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let on = self.sheet_view(&session, args.sheet.as_deref()).await?;
            let page = session
                .sheet_on(on.sheet.as_ref())
                .await
                .ok()
                .and_then(|s| kicad_domain::sheet::size_mm(&s.page));
            let in_file = matches!(session.as_ref(), AnySession::File(_));
            let plan = kicad_domain::shift::plan_shift(&on.design, &on.view, &on.library, to, page, in_file);
            Ok::<_, ToolError>(on.finish(plan))
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "sch_draw_plan",
        description = "Draw on the sheet: rectangles, circles, lines, text notes, and a titled box around \
named parts (kind box_around, e.g. title \"Power supply\"), with a line width, style (dash, dot, ...), and \
colour. `sheet` draws on a sub-sheet. Drawings carry no electrical meaning, so \
every net is checked unchanged after applying. Positions in mm (y grows downward) snap to the 1.27 mm \
grid. Returns a plan_id."
    )]
    pub async fn sch_draw_plan(&self, Parameters(args): Parameters<DrawArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let items = match draw_items(&args) {
            Ok(i) => i,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let on = self.sheet_view(&session, args.sheet.as_deref()).await?;
            let plan = kicad_domain::plan_draw(&on.design, &on.view, &on.library, &items);
            Ok::<_, ToolError>(on.finish(plan))
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "sch_edit_items_plan",
        description = "Delete wires, labels (local, global, hierarchical), power symbols, junctions, notes, and drawings \
by id, or move labels, notes, \
and drawings by an offset (a label may only move along its own wire). Wires and junctions cannot be moved: \
move parts with sch_arrange_plan and redraw with sch_reconnect_plan or sch_wire_plan. `sheet` edits a sub-sheet. Deleting a wire, label, or junction \
can split or rename nets, which the plan warns about. Ids come from sch_describe_layout. Returns a plan_id."
    )]
    pub async fn sch_edit_items_plan(&self, Parameters(args): Parameters<EditItemsArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let moves: Result<Vec<(String, kicad_domain::Point)>, ToolError> = args
            .moves
            .iter()
            .map(|m| Ok((m.id.clone(), mm_point(m.dx_mm, m.dy_mm)?)))
            .collect();
        let moves = match moves {
            Ok(m) => m,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let on = self.sheet_view(&session, args.sheet.as_deref()).await?;
            let plan = kicad_domain::plan_edit_items(&on.design, &on.view, &on.library, &args.remove, &moves);
            Ok::<_, ToolError>(on.finish(plan))
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "bom_get",
        description = "The bill of materials of the sheet as KiCad groups it: one line per set of parts \
with the same value, footprint, and custom fields (do-not-populate parts apart), with quantity, \
references, datasheet, description, every custom field (manufacturer, part numbers), and the parts left \
out by their own flag. Read-only."
    )]
    pub async fn bom_get(&self, Parameters(args): Parameters<BomGetArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        match self.project_design(&session).await {
            Ok(design) => {
                let bom = kicad_domain::bom::build(
                    &design,
                    &kicad_domain::bom::BomOptions {
                        group_by: args.group_by.clone(),
                        exclude_dnp: args.exclude_dnp,
                    },
                );
                envelope::ok(&cid, bom, live(&session), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "bom_review",
        description = "Review the BOM for what an order needs: parts with no footprint, placeholder values, \
the same value written two ways (10k and 10K), parts left out of the BOM that go on the board, parts drawn \
on top of each other, and parts with no manufacturer part number (field MPN), manufacturer, or supplier \
part number (field LCSC, Mouser, DigiKey). Returns the issues and a list of lookups to do, each with a \
search hint. The server looks nothing up itself: parts_lookup turns the lookups into the calls to make on \
the pcbparts MCP, then record the answers with sch_set_fields_plan. Also checks each part's rating against \
its rail (capacitor voltage, fuse and ferrite current, resistor power, with the derating factors; RATING_LOW, \
RATING_EXCEEDED, RATING_UNKNOWN) and its identity (thingsvu_source and thingsvu_check, written by lib_apply_plan \
and by recorded lookups: PART_UNVERIFIED, PART_CHANGED when its footprint or pins changed since it was checked). \
A `readiness` block gives the parts' verdict. record: true keeps it in the project's journal. Read-only."
    )]
    pub async fn bom_review(&self, Parameters(args): Parameters<BomReviewArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        match self.project_design(&session).await {
            Ok(design) => {
                let mut body = serde_json::to_value(kicad_domain::bom::review(&design)).unwrap_or_default();
                let readiness = self.bom_extras(&session, &design, &mut body).await;
                body["readiness"] = readiness;
                envelope::ok(&cid, body, live(&session), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_page_plan",
        description = "Plan the schematic's page and title block: size (A5 to A0, ANSI A to E, US Letter, Legal, \
Ledger, or a custom width_mm x height_mm), landscape or portrait, and the title block's title, date, revision, \
company, and comments 1 to 9 (an empty text clears one). `sheet` sets a sub-sheet's own page. Anything left out stays as it is. Nothing else on the \
sheet changes: a page that gets smaller does not move parts, so the plan warns when a part would end up off the \
page; sch_shift_plan with centre: true then brings the drawing onto it. Works on every provider; the result is read back from KiCad or the file. Returns a plan_id; apply it with \
sch_apply_plan, then sch_save (a file session is saved when applied)."
    )]
    pub async fn sch_page_plan(&self, Parameters(args): Parameters<PagePlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let mut comments = std::collections::BTreeMap::new();
        for (key, text) in &args.comments {
            match key.trim().parse::<u8>() {
                Ok(n) => {
                    comments.insert(n, text.clone());
                }
                Err(_) => {
                    return envelope::error(
                        &cid,
                        &ToolError::new(
                            ErrorCode::InvalidArgument,
                            format!("comments are keyed \"1\" to \"9\", not \"{key}\""),
                        ),
                    )
                }
            }
        }
        let request = kicad_domain::sheet::SheetRequest {
            size: args.size.clone(),
            width_mm: args.width_mm,
            height_mm: args.height_mm,
            orientation: args.orientation.clone(),
            title: args.title.clone(),
            date: args.date.clone(),
            revision: args.revision.clone(),
            company: args.company.clone(),
            comments,
        };
        let plan = async {
            let sheet = self.sheet_of(&session, args.sheet.as_deref()).await?;
            let current = session.sheet_on(sheet.as_ref()).await?;
            let mut plan = kicad_domain::sheet::plan_sheet(&current, &request);
            // A smaller page leaves parts off the sheet; say so rather than move anything.
            if let Some(change) = &plan.sheet {
                if let Some((w, h)) = kicad_domain::sheet::size_mm(&change.to.page) {
                    let design = session.design_on(sheet.as_ref()).await?;
                    let off = kicad_domain::sheet::parts_off_page(&design, w, h);
                    if !off.is_empty() {
                        plan.findings.push(kicad_domain::validation::Finding {
                            severity: kicad_domain::validation::Severity::Warning,
                            code: "PARTS_OFF_PAGE",
                            message: format!(
                                "{} part(s) lie outside the new {w:.0} x {h:.0} mm page; move the drawing with sch_shift_plan (centre: true) or choose a larger page",
                                off.len()
                            ),
                            objects: off,
                        });
                    }
                }
            }
            plan.target_sheet = sheet.map(|mut s| {
                s.children.clear();
                s
            });
            Ok::<_, ToolError>(plan)
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "parts_lookup",
        description = "Turn the BOM's missing part data into the exact calls to make on the parts service, and the fields to record afterwards. For each BOM line that lacks a manufacturer part number or a supplier part number (the same lines as bom_review) it returns steps: the tool to call (jlc_search with a query and package from the value and footprint, or jlc_get_part for a known MPN, both on the pcbparts MCP), and record: which fields (MPN, Manufacturer, LCSC) take which answer. This server makes no network call itself; the pcbparts MCP (https://pcbparts.dev/mcp, no key) is a separate server the assistant calls, and a part's value and package go to it. When the assistant has no pcbparts tools, source.if_missing says what to ask the user to add. Then record the answers for every line in one sch_set_fields_plan. If this server gets its own parts data, this tool answers itself (status answered) and nothing else changes. Optional references limits it to some parts. Read-only."
    )]
    pub async fn parts_lookup(&self, Parameters(args): Parameters<PartsLookupArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        match self.project_design(&session).await {
            Ok(design) => {
                let review = kicad_domain::bom::review(&design);
                let lookup =
                    kicad_domain::parts::plan_lookups(kicad_domain::parts::active_source(), &review, &args.references);
                envelope::ok(&cid, lookup, live(&session), vec![])
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_set_fields_plan",
        description = "Plan setting fields on parts, many at once and on any sheet of the project in one plan (all \
sheets are changed, or none): Value, Footprint, Datasheet, Description, \
custom fields such as MPN, Manufacturer, LCSC (added hidden, so the drawing does not change), and the flags \
DNP, Exclude from BOM, and Exclude from board (yes or no). The reference cannot be set here. Nothing \
else changes and every net is checked unchanged after applying; each field is read back. Use it for the BOM's missing data after bom_review (MPN, Manufacturer, LCSC), for footprints on many parts (sch_footprint_plan suggests them), and for DNP flags; sch_set_field is for a single field. Returns a plan_id."
    )]
    pub async fn sch_set_fields_plan(&self, Parameters(args): Parameters<SetFieldsPlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let edits: Vec<kicad_domain::bom::FieldEdit> = args
            .edits
            .iter()
            .map(|e| kicad_domain::bom::FieldEdit {
                reference: e.reference.clone(),
                fields: e.fields.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            })
            .collect();
        let plan = async {
            let mut edits = edits;
            let identity_fields = [kicad_domain::identity::SOURCE_FIELD, kicad_domain::identity::CHECK_FIELD];
            if edits
                .iter()
                .any(|e| e.fields.iter().any(|(k, _)| identity_fields.contains(&k.as_str())))
            {
                return Err(ToolError::new(
                    ErrorCode::InvalidArgument,
                    "thingsvu_source and thingsvu_check are written by the tools (lib_apply_plan, or source here for a lookup's answers)",
                ));
            }
            // Parts of any sheet, unless one is named (Phase 27.3).
            let named = args.sheet.as_deref().filter(|s| !s.trim().is_empty());
            let sheet = self.sheet_of(&session, named).await?;
            let design = match named {
                Some(_) => session.design_on(sheet.as_ref()).await?,
                None => self.project_design(&session).await?,
            };
            // A lookup's answers carry where they came from (Phase 22.5).
            if let Some(source) = args.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if source.len() > 40 || source.contains(char::is_whitespace) {
                    return Err(ToolError::new(ErrorCode::InvalidArgument, "source is one short word, e.g. pcbparts"));
                }
                for e in &mut edits {
                    let get = |k: &str| e.fields.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone());
                    let Some(number) = get("LCSC").or_else(|| get("MPN")).filter(|n| !n.trim().is_empty()) else {
                        continue;
                    };
                    let Some(s) = design.symbols.iter().find(|s| s.reference == e.reference) else { continue };
                    // A part with a record (an import's, with its checks) keeps it.
                    if s.properties.contains_key(kicad_domain::identity::SOURCE_FIELD) {
                        continue;
                    }
                    let footprint = get("Footprint").unwrap_or_else(|| s.footprint.clone());
                    let ids = kicad_domain::identity::fields(
                        &format!("{source}:{}", number.trim()),
                        "lookup",
                        &kicad_domain::stamp::today(),
                        &s.library_id,
                        &footprint,
                        None,
                    );
                    e.fields.extend(ids);
                }
            }
            let nets = session.netlist().await?;
            if named.is_none() {
                let (tree, designs) = self.all_sheets(&session).await?;
                return Ok(kicad_domain::bom::plan_set_fields_everywhere(
                    &tree, &designs, &nets, &edits,
                ));
            }
            let mut plan = kicad_domain::bom::plan_set_fields(&design, &nets, &edits);
            plan.target_sheet = sheet.map(|mut s| {
                s.children.clear();
                s
            });
            Ok::<_, ToolError>(plan)
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "sym_search",
        description = "Search the KiCad symbol libraries (the install's, and the project's when a session_id is given) \
for symbols whose name, description, or keywords contain every word of the query, e.g. `ldo 3.3v` or \
`usb c receptacle`, best matches first (an exact name, then names, then keywords, then descriptions). \
Returns the id (Library:Name), description, keywords, the default footprint and its filters, the \
datasheet, the number of pins and units, and whether it is a power symbol, without placing anything. \
The first search reads the libraries and takes a few seconds. A user's global library table is not \
read. Read-only."
    )]
    pub async fn sym_search(&self, Parameters(args): Parameters<SymSearchArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let libs = match self.symbol_libraries(args.session_id.as_deref()).await {
            Ok(l) => l,
            Err(e) => return envelope::error(&cid, &e),
        };
        let limit = args.limit.unwrap_or(15).clamp(1, 50);
        let query = args.query.clone();
        let library = args.library.clone();
        // Reading the libraries is blocking work.
        let hits = match tokio::task::spawn_blocking(move || libs.search(&query, library.as_deref(), limit)).await {
            Ok(h) => h,
            Err(e) => return envelope::error(&cid, &ToolError::new(ErrorCode::KicadError, e.to_string())),
        };
        envelope::ok(
            &cid,
            serde_json::json!({ "count": hits.len(), "symbols": hits.iter().map(|e| serde_json::json!({
                "id": e.id(), "description": e.description, "keywords": e.keywords,
                "footprint": e.footprint, "footprint_filters": e.footprint_filters, "datasheet": e.datasheet,
                "pins": e.pins, "units": e.units, "power": e.power, "derived_from": e.extends,
            })).collect::<Vec<_>>() }),
            vec![],
            if hits.is_empty() {
                vec!["nothing matched; try fewer or other words".to_owned()]
            } else {
                vec![]
            },
        )
    }

    #[tool(
        name = "sym_get",
        description = "One symbol from the libraries without placing it: its fields (description, keywords, default \
footprint, footprint filters, datasheet), reference prefix, units, and every pin (number, name, \
electrical type, unit, place in mm, and the way it points). Use it to learn a part's pin numbers before \
writing a circuit. Read-only."
    )]
    pub async fn sym_get(&self, Parameters(args): Parameters<SymGetArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let libs = match self.symbol_libraries(args.session_id.as_deref()).await {
            Ok(l) => l,
            Err(e) => return envelope::error(&cid, &e),
        };
        let id = args.id.clone();
        match tokio::task::spawn_blocking(move || libs.get(&id)).await {
            Ok(Ok(d)) => envelope::ok(
                &cid,
                serde_json::json!({
                    "id": d.id, "description": d.entry.description, "keywords": d.entry.keywords,
                    "footprint": d.entry.footprint, "footprint_filters": d.entry.footprint_filters,
                    "datasheet": d.entry.datasheet, "reference_prefix": d.reference_prefix,
                    "units": d.entry.units, "power": d.entry.power, "derived_from": d.entry.extends,
                    "pin_count": d.pins.len(), "pins": d.pins,
                    "units_note": "unit 0 pins belong to every unit",
                }),
                vec![],
                vec![],
            ),
            Ok(Err(e)) => envelope::error(&cid, &e),
            Err(e) => envelope::error(&cid, &ToolError::new(ErrorCode::KicadError, e.to_string())),
        }
    }

    #[tool(
        name = "sch_pin_net_plan",
        description = "Plan moving one pin to another net (move: {pin: U1.3, to_net: GND}), or swapping the nets of \
two pins (swap: [U1.3, U1.4]), changing only those pins' wires, labels, and power symbols: the pin's own \
wire and the name at its end go, and a short stub that names the new net (a power symbol, or a label) \
is drawn. Where the pin is wired into the middle of other wires, the wiring of the nets involved is \
drawn again and the rest of the sheet is left alone. Refused when the new wiring would cross \
something that is drawn. Every net is read back from KiCad after sch_apply_plan. Returns a plan_id."
    )]
    pub async fn sch_pin_net_plan(&self, Parameters(args): Parameters<PinNetArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let plan = async {
            let request = match (&args.move_pin, &args.swap) {
                (Some(m), None) => kicad_domain::pin_net::PinNetRequest::Move {
                    pin: m.pin.clone(),
                    to_net: m.to_net.clone(),
                },
                (None, Some(s)) if s.len() == 2 => kicad_domain::pin_net::PinNetRequest::Swap {
                    a: s[0].clone(),
                    b: s[1].clone(),
                },
                _ => {
                    return Err(ToolError::new(
                        ErrorCode::InvalidArgument,
                        "give move: {pin, to_net} or swap: [pin, pin], one of them",
                    ))
                }
            };
            let design = session.design().await?;
            let nets = session.netlist().await?;
            let library = self.redraw_library(&session, &design, &nets).await?;
            kicad_domain::pin_net::plan_pin_net(&design, &nets, &library, &request)
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "fp_search",
        description = "Search the KiCad footprint libraries (the install's, and the project's when a \
session_id is given) for names containing every word of the query, e.g. `r 0603` or `sot-23-5`, \
optionally in one library or with a given pad count. Returns the id, pad count, and description. A \
user's global library table is not read. Read-only."
    )]
    pub async fn fp_search(&self, Parameters(args): Parameters<FpSearchArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let libs = match self.footprint_libraries(args.session_id.as_deref()).await {
            Ok(l) => l,
            Err(e) => return envelope::error(&cid, &e),
        };
        let limit = args.limit.unwrap_or(15).clamp(1, 50);
        let hits = libs.search(&args.query, args.library.as_deref(), args.pad_count, limit);
        let warnings = if libs.library_names().is_empty() {
            vec!["no footprint libraries were found: is KiCad installed?".to_owned()]
        } else {
            vec![]
        };
        envelope::ok(
            &cid,
            serde_json::json!({ "count": hits.len(), "footprints": hits }),
            vec![],
            warnings,
        )
    }

    #[tool(
        name = "fp_get",
        description = "One footprint: its pads (number, kind, position, size in mm), courtyard size, \
description, and tags. Read-only."
    )]
    pub async fn fp_get(&self, Parameters(args): Parameters<FpGetArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let libs = match self.footprint_libraries(args.session_id.as_deref()).await {
            Ok(l) => l,
            Err(e) => return envelope::error(&cid, &e),
        };
        match libs.get(&args.id) {
            Some(fp) => {
                let mm =
                    |p: kicad_domain::Point| serde_json::json!({ "x": round2(p.x.to_mm()), "y": round2(p.y.to_mm()) });
                envelope::ok(
                    &cid,
                    serde_json::json!({
                        "id": fp.id, "description": fp.description, "tags": fp.tags,
                        "pad_count": fp.pad_numbers().len(),
                        "pads": fp.pads.iter().map(|p| serde_json::json!({
                            "number": p.number, "kind": p.kind, "at": mm(p.at),
                            "size": { "x": round2(p.size.0.to_mm()), "y": round2(p.size.1.to_mm()) } })).collect::<Vec<_>>(),
                        "courtyard": fp.courtyard.map(|c| serde_json::json!({
                            "width": round2(c.width().to_mm()), "height": round2(c.height().to_mm()) })),
                    }),
                    vec![],
                    vec![],
                )
            }
            None => envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::SymbolNotFound,
                    format!("no footprint '{}' in the KiCad libraries (use fp_search)", args.id),
                ),
            ),
        }
    }

    #[tool(
        name = "sch_footprint_plan",
        description = "Check every part's footprint, and plan assigning footprints. Reports parts with no \
footprint (with a suggestion for plain resistors, capacitors, inductors, and LEDs), footprints that are not \
in the libraries, footprints with no pad for one of the part's pins (an error), extra pads, and a package \
named in the value or description (0603, SOT-23-5) that the footprint is not. Choose footprints with \
fp_search first. With no assign list it is a check only. Returns a plan_id."
    )]
    pub async fn sch_footprint_plan(&self, Parameters(args): Parameters<FootprintPlanArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let assign: Vec<(String, String)> = args
            .assign
            .iter()
            .map(|a| (a.reference.clone(), a.footprint.clone()))
            .collect();
        let plan = async {
            let on = self.sheet_view(&session, args.sheet.as_deref()).await?;
            let design = &on.design;
            let libs = self.footprint_libraries(Some(session.id())).await?;
            let mut ids: std::collections::BTreeSet<String> = design
                .symbols
                .iter()
                .filter(|s| !s.footprint.is_empty())
                .map(|s| s.footprint.clone())
                .collect();
            ids.extend(assign.iter().map(|(_, f)| f.clone()).filter(|f| !f.is_empty()));
            let footprints: BTreeMap<String, kicad_domain::FootprintInfo> = ids
                .into_iter()
                .filter_map(|id| Some((id.clone(), libs.get(&id)?)))
                .collect();
            let plan = kicad_domain::plan_footprints(design, &on.view, &on.library, &footprints, &assign);
            Ok::<_, ToolError>(on.finish(plan))
        }
        .await;
        self.store_and_reply(&cid, &session, plan).await
    }

    #[tool(
        name = "bom_export",
        description = "Write the BOM as a CSV file inside the schematic's folder, through kicad-cli. Preset \
generic: reference, value, footprint, datasheet, every custom field, quantity, DNP. Preset jlcpcb: Comment, \
Designator, Footprint, LCSC Part # (from the field LCSC), do-not-populate parts left out. Nothing is \
uploaded. Returns the path and the number of lines."
    )]
    pub async fn bom_export(&self, Parameters(args): Parameters<BomExportArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let output = PathBuf::from(&args.output_path);
        let folder = session.document_path().parent().map(PathBuf::from).unwrap_or_default();
        let inside = output.is_absolute() && std::path::absolute(&output).is_ok_and(|p| p.starts_with(&folder));
        if !inside || output.extension().and_then(|e| e.to_str()) != Some("csv") {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::InvalidArgument,
                    format!("output_path must be an absolute .csv path inside {}", folder.display()),
                ),
            );
        }
        let Some(cli) = session.cli().cloned() else {
            return envelope::error(
                &cid,
                &ToolError::new(ErrorCode::FeatureUnavailable, "no matching kicad-cli install"),
            );
        };
        let dir = match self.scratch_dir(session.id(), "bom", &cid) {
            Ok(d) => d,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let design = self.project_design(&session).await?;
            let bom = kicad_domain::bom::build(&design, &Default::default());
            let settings = bom_settings(args.preset, &bom, &design);
            let copy = session.save_copy(&dir).await?;
            kicad_cli_runner::export::export_bom(&cli, &copy, &output, &settings, std::time::Duration::from_secs(180))
                .await
                .map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?;
            let lines = std::fs::read_to_string(&output)
                .map(|t| t.lines().count().saturating_sub(1))
                .unwrap_or(0);
            Ok::<_, ToolError>((lines, bom.rows.len()))
        }
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        match result {
            Ok((lines, rows)) => envelope::ok(
                &cid,
                serde_json::json!({ "path": output.display().to_string(), "lines": lines, "bom_lines": rows }),
                from_cli(&session),
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_apply_plan",
        description = "Apply a plan from sch_plan_changes or sch_tidy_plan after the user has reviewed it \
(confirm: true). Refused if the schematic changed since planning. Places or moves symbols, sets values, \
adds and removes wires, labels, and junctions, then reads connectivity back from KiCad and compares it \
with the plan's expected nets. On failure the changes are undone where KiCad allows it; in a live editor a \
partly applied plan is reported with how many undo steps to take. save: true also saves a verified change, \
check: true also runs ERC and returns only what is new since before: use both in place of sch_save and sch_run_erc \
after each change. Repeating the same idempotency_key returns the earlier result."
    )]
    pub async fn sch_apply_plan(&self, Parameters(args): Parameters<ApplyArgs>) -> CallToolResult {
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
                &ToolError::new(ErrorCode::InvalidArgument, "idempotency_key must be 8–128 characters"),
            );
        }
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let (plan_id, key) = (args.plan_id.as_str(), args.idempotency_key.as_str());
        let then = apply_tools::Then {
            save: args.save,
            check: args.check,
        };
        let target = apply_tools::Target::Schematic(session.clone());
        self.apply_then(&cid, &target, plan_id, key, then, async {
            if plan_id.starts_with("repairplan-") {
                self.apply_repair(&args.session_id, plan_id, key, None, false).await
            } else {
                self.apply_planned(&cid, &session, plan_id, key).await
            }
        })
        .await
    }

    #[tool(name = "sch_save", description = "Save the session's schematic to its file.")]
    pub async fn sch_save(&self, Parameters(args): Parameters<SessionArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        match self.session(&args.session_id).await {
            Ok(session) => match session.save().await {
                Ok(()) => envelope::ok(
                    &cid,
                    serde_json::json!({ "saved": session.document_path().display().to_string() }),
                    live(&session),
                    vec![],
                ),
                Err(e) => envelope::error(&cid, &e),
            },
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_set_field",
        description = "Change the value (e.g. 10k to 4k7) or the footprint of one part, and nothing else: \
the part keeps its place and connections. Needs confirm: true. In a live editor it is one undo step; in a \
file session the new file must load in kicad-cli before it replaces the old one. Returns the part as it is \
now. For anything bigger (moving parts, redrawing), use a plan."
    )]
    pub async fn sch_set_field(&self, Parameters(args): Parameters<SetFieldArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        if !args.confirm {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::InvalidArgument,
                    "confirm must be true; the user asked for this change",
                ),
            );
        }
        if args.text.chars().count() > 256 || args.text.chars().any(char::is_control) {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::InvalidArgument,
                    "text must be at most 256 characters with no control characters",
                ),
            );
        }
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let field = match args.field {
            FieldArg::Value => kicad_session::SymbolField::Value,
            FieldArg::Footprint => kicad_session::SymbolField::Footprint,
        };
        match session.set_field(&args.symbol, field, &args.text).await {
            Ok(info) => envelope::ok(&cid, info, live(&session), vec![]),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_run_erc",
        description = "Run KiCad's electrical rules check on the schematic as it is now (unsaved changes \
included). Returns error and warning counts and every violation with its position in mm. Zero errors does \
not prove the circuit works."
    )]
    pub async fn sch_run_erc(&self, Parameters(args): Parameters<SessionArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = self.run_erc(&cid, &session).await;
        match result {
            Ok(report) => {
                let violations: Vec<_> = report
                    .violations()
                    .map(|(sheet, v)| {
                        serde_json::json!({
                            "sheet": sheet.path,
                            "severity": v.severity,
                            "type": v.kind,
                            "description": v.description,
                            "items": v.items.iter().map(|i| serde_json::json!({ "description": i.description, "position_mm": i.pos })).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                let provenance = vec![Provenance {
                    origin: Origin::KicadCli,
                    kicad_version: session.cli().map(|c| c.version.full.clone()),
                    provider: None,
                    document: Some(session.document_path().display().to_string()),
                    revision: None,
                }];
                envelope::ok(
                    &cid,
                    serde_json::json!({
                        "errors": report.count("error"),
                        "warnings": report.count("warning"),
                        "violations": violations,
                    }),
                    provenance,
                    vec![match session.provider() {
                        Provider::File => "ERC ran on a copy of the schematic file".to_owned(),
                        _ => "ERC ran on a snapshot of the in-memory schematic".to_owned(),
                    }],
                )
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_export_netlist",
        description = "Write a KiCad netlist (.net, s-expression format) of the schematic as it is now to \
output_path, which must be inside the schematic's folder. Returns the net and component counts."
    )]
    pub async fn sch_export_netlist(&self, Parameters(args): Parameters<ExportArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let output = PathBuf::from(&args.output_path);
        let folder = session.document_path().parent().map(PathBuf::from).unwrap_or_default();
        let inside = output.is_absolute()
            && std::path::absolute(&output)
                .is_ok_and(|p| p.parent() == Some(folder.as_path()) || p.starts_with(&folder));
        if !inside || output.extension().and_then(|e| e.to_str()) != Some("net") {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::InvalidArgument,
                    format!("output_path must be an absolute .net path inside {}", folder.display()),
                ),
            );
        }
        let Some(cli) = session.cli().cloned() else {
            return envelope::error(
                &cid,
                &ToolError::new(ErrorCode::FeatureUnavailable, "no matching kicad-cli install"),
            );
        };
        let dir = match self.scratch_dir(session.id(), "netlist", &cid) {
            Ok(d) => d,
            Err(e) => return envelope::error(&cid, &e),
        };
        // KiCad's IPC export jobs read the saved file, so export from a snapshot of the in-memory
        // document instead (docs/tasks.md, 3.7).
        let result = async {
            let copy = session.save_copy(&dir).await?;
            kicad_cli_runner::netlist::export_netlist(&cli, &copy, &output, std::time::Duration::from_secs(180))
                .await
                .map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))
        }
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        match result {
            Ok(netlist) => envelope::ok(
                &cid,
                serde_json::json!({
                    "path": output.display().to_string(),
                    "components": netlist.components.len(),
                    "nets": netlist.nets.len(),
                }),
                from_cli(&session),
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    #[tool(
        name = "sch_render",
        description = "Render the schematic as it is now to a PNG image and return it, so the layout can be \
checked visually. By default the image is cropped to the drawing (parts, wires, labels, text) with margin_mm \
around it (10), without the page frame; crop: false renders the whole page. width (pixels) or zoom sets the \
size, else dpi (150). `sheet` renders a sub-sheet, from its file (save first in an editor or headless session). A \
snapshot of the open document is rendered, so unsaved changes on the root sheet show, and a file the \
editor has locked can be rendered from a read-only file session (session_open with read_only: true)."
    )]
    pub async fn sch_render(&self, Parameters(args): Parameters<RenderArgs>) -> CallToolResult {
        use base64::Engine;
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let bad = |m: &str| envelope::error(&cid, &ToolError::new(ErrorCode::InvalidArgument, m));
        let crop = args.crop.unwrap_or(true);
        let margin = args.margin_mm.unwrap_or(10.0);
        if !(0.0..=100.0).contains(&margin) {
            return bad("margin_mm is 0 to 100");
        }
        if args.width.is_some() && (args.dpi.is_some() || args.zoom.is_some()) {
            return bad("give width, or dpi and zoom, not both");
        }
        if let Some(w) = args.width {
            if !(200..=4000).contains(&w) {
                return bad("width is 200 to 4000 pixels");
            }
        }
        if let Some(z) = args.zoom {
            if !(0.25..=4.0).contains(&z) {
                return bad("zoom is 0.25 to 4");
            }
        }
        let base = args.dpi.unwrap_or(150);
        if !(72..=600).contains(&base) {
            return bad("dpi must be 72–600");
        }
        let sheet = match self.sheet_of(&session, args.sheet.as_deref()).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        // What part of the sheet goes in the image, mm: the drawing and its margin, or the page.
        let area = if crop {
            match session.design_on(sheet.as_ref()).await {
                Ok(d) => d
                    .drawing_extent()
                    .map(|r| r.inflate(kicad_domain::Nm((margin * 1e6) as i64))),
                Err(e) => return envelope::error(&cid, &e),
            }
        } else {
            None
        };
        let dpi = match (args.width, area) {
            (Some(w), Some(a)) => ((w as f64 / (a.width().to_mm() / 25.4)).round() as u32).clamp(20, 1200),
            // The whole page: its width decides.
            (Some(w), None) => match session
                .sheet_on(sheet.as_ref())
                .await
                .ok()
                .and_then(|s| kicad_domain::sheet::size_mm(&s.page))
                .map(|(w, _)| w)
            {
                Some(pw) => ((w as f64 / (pw / 25.4)).round() as u32).clamp(20, 1200),
                None => base,
            },
            (None, _) => ((base as f64 * args.zoom.unwrap_or(1.0)).round() as u32).clamp(20, 1200),
        };
        let dir = match self.scratch_dir(session.id(), "render", &cid) {
            Ok(d) => d,
            Err(e) => return envelope::error(&cid, &e),
        };
        let Some(cli) = session.render_cli().cloned() else {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::FeatureUnavailable,
                    "no kicad-cli that can export PNG (KiCad 10's cannot); install KiCad 11 or the 10.99 nightly",
                ),
            );
        };
        // Render a snapshot of the in-memory document (IPC plot jobs read the saved file).
        let result = async {
            let snapshot = dir.join("snapshot");
            let images = dir.join("png");
            for d in [&snapshot, &images] {
                std::fs::create_dir_all(d).map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?;
            }
            let mut copy = session.save_copy(&snapshot).await?;
            if let Some(s) = &sheet {
                copy = snapshot.join(&s.file);
            }
            let pngs = kicad_cli_runner::export::export_png_with(
                &cli,
                &copy,
                &images,
                dpi,
                area.is_some(),
                std::time::Duration::from_secs(180),
            )
            .await
            .map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?;
            let page = std::fs::read(&pngs[0]).map_err(|e| ToolError::new(ErrorCode::KicadError, e.to_string()))?;
            match area {
                // The page is plotted at `dpi` from its top left corner, which is the sheet's origin.
                Some(a) => {
                    let px = |nm: i64| ((nm.max(0) as f64 / 1e6) / 25.4 * dpi as f64).round() as u32;
                    let (bytes, w, h) = kicad_cli_runner::export::crop_png(
                        &page,
                        px(a.min.x.0),
                        px(a.min.y.0),
                        px(a.max.x.0),
                        px(a.max.y.0),
                    )
                    .map_err(|e| ToolError::new(ErrorCode::KicadError, format!("cropping the image: {e}")))?;
                    Ok((bytes, w, h, Some(a)))
                }
                None => Ok((page, 0, 0, None)),
            }
        }
        .await;
        let _ = std::fs::remove_dir_all(&dir);
        match result {
            Ok((bytes, w, h, cropped)) => {
                let mm = |n: kicad_domain::Nm| (n.to_mm() * 100.0).round() / 100.0;
                let mut r = envelope::ok(
                    &cid,
                    serde_json::json!({
                        "format": "png", "dpi": dpi, "bytes": bytes.len(),
                        "cropped_to": cropped.map(|a| serde_json::json!({
                            "x_mm": mm(a.min.x), "y_mm": mm(a.min.y), "width_mm": mm(a.width()), "height_mm": mm(a.height()),
                        })),
                        "width": (w > 0).then_some(w),
                        "height": (h > 0).then_some(h),
                    }),
                    from_cli(&session),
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
        name = "sch_create_demo_circuit",
        description = "Plan (and with apply: true, confirm: true, and an idempotency_key, also apply) the \
two-resistor series chain INPUT - R1 10k - MID - R2 10k - OUTPUT. A quick end-to-end check of planning, \
applying, and verification."
    )]
    pub async fn sch_create_demo_circuit(&self, Parameters(args): Parameters<DemoArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let session = match self.session(&args.session_id).await {
            Ok(s) => s,
            Err(e) => return envelope::error(&cid, &e),
        };
        let spec = CircuitSpec::from_json(DEMO_CIRCUIT).expect("bundled demo circuit is valid");
        let view = match self.make_plan(&session, spec).await {
            Ok(v) => v,
            Err(e) => return envelope::error(&cid, &e),
        };
        if !args.apply {
            return envelope::ok(
                &cid,
                view,
                live(&session),
                vec!["plan only; pass apply: true to build it".into()],
            );
        }
        if let Err(e) = self.refuse_if_read_only() {
            return envelope::error(&cid, &e);
        }
        let (true, Some(key)) = (args.confirm, args.idempotency_key.as_deref()) else {
            return envelope::error(
                &cid,
                &ToolError::new(
                    ErrorCode::InvalidArgument,
                    "apply: true needs confirm: true and an idempotency_key",
                ),
            );
        };
        let plan_id = view["plan_id"].as_str().unwrap_or_default().to_owned();
        self.note_plan("sch_create_demo_circuit", &view).await;
        self.apply_planned(&cid, &session, &plan_id, key).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for KicadAiServer {
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        let name = request.name.to_string();
        let args = request.arguments.clone().unwrap_or_default();
        // The reviews only read, apart from this.
        if args.get("record") == Some(&serde_json::Value::Bool(true)) {
            if let Err(e) = self.refuse_if_read_only() {
                return Ok(envelope::error(&envelope::correlation_id(), &e).into());
            }
        }
        let running = self.viewer_before(&name, &args).await;
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        let response = self.tool_router.call(tcc).await?;
        if let rmcp::model::CallToolResponse::Complete(result) = &response {
            self.after_tool(&name, &args, result).await;
            if let Some(running) = running {
                self.viewer_after(running, &name, &args, result).await;
            }
        }
        Ok(response)
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")))
            .with_instructions(self.instructions())
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn mm_point(x: f64, y: f64) -> Result<kicad_domain::Point, ToolError> {
    kicad_domain::Point::from_mm(x, y)
        .map_err(|e| ToolError::new(ErrorCode::InvalidArgument, format!("({x}, {y}) mm: {e}")))
}

fn tidy_hints(args: &TidyArgs) -> Result<kicad_domain::LayoutHints, ToolError> {
    let mut hints = kicad_domain::LayoutHints {
        keep: args.keep.clone(),
        ..Default::default()
    };
    for p in &args.place {
        hints.place.push(kicad_domain::PlaceHint {
            reference: p.reference.clone(),
            position: mm_point(p.x_mm, p.y_mm)?,
            rotate_deg: p.rotate_deg,
            mirror: p.mirror.map(Into::into),
        });
    }
    for n in &args.near {
        let gap = kicad_domain::Nm::from_mm(n.gap_mm.unwrap_or(10.0))
            .map_err(|e| ToolError::new(ErrorCode::InvalidArgument, format!("gap_mm: {e}")))?;
        hints.near.push(kicad_domain::NearHint {
            reference: n.reference.clone(),
            to: n.to.clone(),
            side: match n.side {
                SideArg::Left => kicad_domain::Dir::Left,
                SideArg::Right => kicad_domain::Dir::Right,
                SideArg::Above => kicad_domain::Dir::Up,
                SideArg::Below => kicad_domain::Dir::Down,
            },
            gap,
        });
    }
    Ok(hints)
}

fn arrange_edits(args: &ArrangeArgs) -> Result<Vec<kicad_domain::PartEdit>, ToolError> {
    let bad = |m: String| ToolError::new(ErrorCode::InvalidArgument, m);
    args.edits
        .iter()
        .map(|e| {
            let at = match (e.x_mm, e.y_mm) {
                (Some(x), Some(y)) => Some(mm_point(x, y)?),
                (None, None) => None,
                _ => return Err(bad(format!("{}: give both x_mm and y_mm", e.reference))),
            };
            let by = match (e.dx_mm, e.dy_mm) {
                (None, None) => None,
                (dx, dy) => Some(mm_point(dx.unwrap_or(0.0), dy.unwrap_or(0.0))?),
            };
            Ok(kicad_domain::PartEdit {
                reference: e.reference.clone(),
                at,
                by,
                rotate_deg: e.rotate_deg,
                mirror: e.mirror.map(Into::into),
            })
        })
        .collect()
}

fn sheet_request(args: &SheetPlanArgs) -> Result<kicad_domain::sheet_edit::SheetRequest, ToolError> {
    use kicad_domain::sheet_edit as se;
    let size = |w: Option<f64>, h: Option<f64>| -> Result<Option<kicad_domain::Point>, ToolError> {
        match (w, h) {
            (None, None) => Ok(None),
            (w, h) => Ok(Some(mm_point(w.unwrap_or(25.4), h.unwrap_or(12.7))?)),
        }
    };
    let pins = |p: &[SheetPinArgs]| {
        p.iter()
            .map(|p| {
                (
                    p.name.clone(),
                    p.side.map(Into::into),
                    p.shape.map(Into::into).unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>()
    };
    let mut r = se::SheetRequest::default();
    for a in &args.add {
        r.add.push(se::AddSheet {
            name: a.name.clone(),
            file: a.file.clone(),
            position: mm_point(a.x_mm, a.y_mm)?,
            size: size(a.width_mm, a.height_mm)?,
            pins: pins(&a.pins),
        });
    }
    for p in &args.pins {
        r.pins.push(se::PinRequest {
            sheet: p.sheet.clone(),
            add: pins(&p.add),
            remove: p.remove.clone(),
        });
    }
    for s in &args.sync {
        r.sync.push(se::SyncRequest {
            sheet: s.sheet.clone(),
            remove_unmatched: s.remove_unmatched,
        });
    }
    for m in &args.moves {
        let to = match (m.x_mm, m.y_mm) {
            (Some(x), Some(y)) => Some(mm_point(x, y)?),
            (None, None) => None,
            _ => {
                return Err(ToolError::new(
                    ErrorCode::InvalidArgument,
                    "move: give both x_mm and y_mm, or neither",
                ))
            }
        };
        r.moves.push(se::MoveRequest {
            sheet: m.sheet.clone(),
            to,
            size: size(m.width_mm, m.height_mm)?,
        });
    }
    r.rename = args.rename.iter().map(|x| (x.sheet.clone(), x.to.clone())).collect();
    r.remove = args.remove.iter().map(|x| (x.sheet.clone(), x.delete_file)).collect();
    r.connect = args
        .connect
        .iter()
        .map(|c| se::ConnectRequest {
            sheet: c.sheet.clone(),
            pin: c.pin.clone(),
            to: c.to.clone(),
        })
        .collect();
    Ok(r)
}

fn label_edits(args: &LabelPlanArgs) -> Result<kicad_domain::LabelEdits, ToolError> {
    let bad = |m: String| ToolError::new(ErrorCode::InvalidArgument, m);
    let mut edits = kicad_domain::LabelEdits::default();
    for a in &args.add {
        let at = match (&a.pin, a.x_mm, a.y_mm) {
            (Some(pin), None, None) => {
                let (reference, number) = pin
                    .split_once('.')
                    .ok_or_else(|| bad(format!("pin '{pin}': write it as REF.PIN, e.g. R1.2")))?;
                kicad_domain::LabelAt::Pin {
                    reference: reference.to_owned(),
                    pin: number.to_owned(),
                }
            }
            (None, Some(x), Some(y)) => kicad_domain::LabelAt::Point(mm_point(x, y)?),
            _ => {
                return Err(bad(format!(
                    "label '{}': give either pin, or both x_mm and y_mm",
                    a.text
                )))
            }
        };
        edits.add.push(kicad_domain::LabelAdd {
            text: a.text.clone(),
            at,
            direction: a.direction.map(Into::into),
            allow_join: a.allow_join,
            scope: a
                .kind
                .map(Into::into)
                .unwrap_or(kicad_domain::hierarchy::LabelScope::Local),
            shape: a.shape.map(Into::into).unwrap_or_default(),
        });
    }
    edits.rename = args.rename.iter().map(|r| (r.id.clone(), r.text.clone())).collect();
    edits.turn = args.turn.iter().map(|t| (t.id.clone(), t.direction.into())).collect();
    edits.remove = args.remove.clone();
    Ok(edits)
}

/// The findings' own tools, each once, with the finding that names it.
fn fixes_named(findings: &[kicad_domain::Finding]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    findings
        .iter()
        .filter_map(|f| Some((f.code, kicad_domain::findings::entry(f.code)?.fix)))
        .filter(|(_, fix)| *fix != "sch_tidy_plan" && *fix != "sch_reconnect_plan" && seen.insert(*fix))
        .map(|(code, fix)| format!("{code}: {fix}"))
        .collect()
}

/// What to do once a sheet was planned to be drawn again.
fn after_redraw(plan: &OperationPlan) -> Vec<String> {
    let mut next = fixes_named(&plan.findings);
    if !kicad_domain::validation::has_errors(&plan.findings) {
        next.push(
            "sch_apply_plan once the user agrees; then sch_declutter_plan for text that runs into other text, \
             sch_render to look at it, and sch_run_erc"
                .into(),
        );
        next.push("to change single parts or wires afterwards: sch_arrange_plan, sch_wire_plan, sch_label_plan".into());
    }
    next
}

/// The tools that deal with what a review found.
fn after_review(plan: &OperationPlan, problems: &[String]) -> Vec<String> {
    let blocked = kicad_domain::validation::has_errors(&plan.findings);
    let mut next = fixes_named(&plan.findings);
    if problems.iter().any(|p| p.starts_with("the text of")) {
        next.push("text that runs into other text: sch_declutter_plan".into());
    }
    if problems.iter().any(|p| !p.starts_with("the text of")) {
        next.push(if blocked {
            "parts that overlap and wires through parts: sch_arrange_plan, then sch_wire_plan".into()
        } else {
            "parts that overlap and wires through parts: sch_tidy_plan lays the whole sheet out again; sch_arrange_plan \
             and sch_reconnect_plan keep your placement"
                .into()
        });
    }
    next.push("connections and pin types: sch_run_erc; parts and part numbers: bom_review".into());
    next
}

fn wire_request(args: &WirePlanArgs) -> Result<kicad_domain::wiring::WireRequest, ToolError> {
    use kicad_domain::wiring::{PowerAdd, WireAdd, WireEnd, WireRequest};
    let bad = |m: String| ToolError::new(ErrorCode::InvalidArgument, m);
    let end = |e: &WireEndArgs| match (&e.pin, e.x_mm, e.y_mm) {
        (Some(pin), None, None) => {
            let (reference, pin) = pin
                .split_once('.')
                .ok_or_else(|| bad(format!("pin '{pin}': write it as REF.PIN, e.g. U1.3 or U1.VCC")))?;
            Ok(WireEnd::Pin {
                reference: reference.to_owned(),
                pin: pin.to_owned(),
            })
        }
        (None, Some(x), Some(y)) => Ok(WireEnd::Point(mm_point(x, y)?)),
        _ => Err(bad("an end is either pin, or both x_mm and y_mm".into())),
    };
    Ok(WireRequest {
        wires: args
            .wires
            .iter()
            .map(|w| {
                Ok(WireAdd {
                    from: end(&w.from)?,
                    via: w
                        .via
                        .iter()
                        .map(|p| mm_point(p.x_mm, p.y_mm))
                        .collect::<Result<_, _>>()?,
                    to: end(&w.to)?,
                })
            })
            .collect::<Result<_, ToolError>>()?,
        power: args
            .power
            .iter()
            .map(|p| {
                Ok(PowerAdd {
                    net: p.net.clone(),
                    at: end(&p.at)?,
                    direction: p.direction.map(Into::into),
                })
            })
            .collect::<Result<_, ToolError>>()?,
        join: args.join.clone(),
        taken: Default::default(),
    })
}

fn draw_items(args: &DrawArgs) -> Result<Vec<kicad_domain::DrawItem>, ToolError> {
    let nm = |mm: f64| {
        kicad_domain::Nm::from_mm(mm).map_err(|e| ToolError::new(ErrorCode::InvalidArgument, format!("{mm} mm: {e}")))
    };
    let stroke = |width: Option<f64>, style: Option<LineStyleArg>, color: &Option<String>| {
        use kicad_domain::schematic::{LineStyle, Rgba, Stroke};
        Ok::<_, ToolError>(Stroke {
            width: match width {
                Some(v) if v >= 0.0 => nm(v)?,
                Some(v) => {
                    return Err(ToolError::new(
                        ErrorCode::InvalidArgument,
                        format!("stroke_mm {v} is negative"),
                    ))
                }
                None => kicad_domain::edits::DEFAULT_STROKE,
            },
            style: match style {
                None | Some(LineStyleArg::Default) => LineStyle::Default,
                Some(LineStyleArg::Solid) => LineStyle::Solid,
                Some(LineStyleArg::Dash) => LineStyle::Dash,
                Some(LineStyleArg::Dot) => LineStyle::Dot,
                Some(LineStyleArg::DashDot) => LineStyle::DashDot,
                Some(LineStyleArg::DashDotDot) => LineStyle::DashDotDot,
            },
            color: color
                .as_deref()
                .map(|c| {
                    Rgba::parse(c).ok_or_else(|| {
                        ToolError::new(
                            ErrorCode::InvalidArgument,
                            format!("'{c}' is not a colour; write #RRGGBB or a common name such as red"),
                        )
                    })
                })
                .transpose()?,
        })
    };
    args.items
        .iter()
        .map(|item| {
            Ok(match item {
                DrawItemArgs::Rectangle {
                    x_mm,
                    y_mm,
                    width_mm,
                    height_mm,
                    stroke_mm,
                    style,
                    color,
                    filled,
                } => kicad_domain::DrawItem::Rectangle {
                    min: mm_point(*x_mm, *y_mm)?,
                    max: mm_point(x_mm + width_mm, y_mm + height_mm)?,
                    stroke: stroke(*stroke_mm, *style, color)?,
                    filled: *filled,
                },
                DrawItemArgs::Circle {
                    x_mm,
                    y_mm,
                    radius_mm,
                    stroke_mm,
                    style,
                    color,
                    filled,
                } => kicad_domain::DrawItem::Circle {
                    center: mm_point(*x_mm, *y_mm)?,
                    radius: nm(*radius_mm)?,
                    stroke: stroke(*stroke_mm, *style, color)?,
                    filled: *filled,
                },
                DrawItemArgs::Line {
                    x1_mm,
                    y1_mm,
                    x2_mm,
                    y2_mm,
                    stroke_mm,
                    style,
                    color,
                } => kicad_domain::DrawItem::Line {
                    start: mm_point(*x1_mm, *y1_mm)?,
                    end: mm_point(*x2_mm, *y2_mm)?,
                    stroke: stroke(*stroke_mm, *style, color)?,
                },
                DrawItemArgs::Text {
                    x_mm,
                    y_mm,
                    text,
                    size_mm,
                    rotate_deg,
                    align,
                } => kicad_domain::DrawItem::Text {
                    text: text.clone(),
                    position: mm_point(*x_mm, *y_mm)?,
                    size: match size_mm {
                        Some(v) if *v > 0.0 => nm(*v)?,
                        Some(v) => {
                            return Err(ToolError::new(
                                ErrorCode::InvalidArgument,
                                format!("size_mm {v} must be positive"),
                            ))
                        }
                        None => kicad_domain::text::DEFAULT_SIZE,
                    },
                    angle_deg: rotate_deg.unwrap_or(0),
                    h: match align {
                        Some(AlignArg::Center) => kicad_domain::text::HAlign::Center,
                        Some(AlignArg::Right) => kicad_domain::text::HAlign::Right,
                        _ => kicad_domain::text::HAlign::Left,
                    },
                    v: kicad_domain::text::VAlign::Bottom,
                },
                DrawItemArgs::BoxAround {
                    parts,
                    margin_mm,
                    title,
                    stroke_mm,
                    style,
                    color,
                } => kicad_domain::DrawItem::BoxAround {
                    parts: parts.clone(),
                    margin: nm(margin_mm.unwrap_or(5.08).max(0.0))?,
                    title: title.clone(),
                    stroke: stroke(*stroke_mm, *style, color)?,
                },
            })
        })
        .collect()
}

/// The columns of a BOM export.
fn bom_settings(
    preset: BomPreset,
    bom: &kicad_domain::bom::Bom,
    design: &kicad_domain::SchematicDesign,
) -> kicad_cli_runner::export::BomSettings {
    let names = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    match preset {
        BomPreset::Generic => {
            let mut fields = names(&["Reference", "Value", "Footprint", "Datasheet"]);
            fields.extend(bom.custom_fields.iter().cloned());
            fields.extend(names(&["${QUANTITY}", "${DNP}"]));
            let mut labels = names(&["Refs", "Value", "Footprint", "Datasheet"]);
            labels.extend(bom.custom_fields.iter().cloned());
            labels.extend(names(&["Qty", "DNP"]));
            let mut group_by = names(&["Value", "Footprint"]);
            group_by.extend(bom.custom_fields.iter().cloned());
            kicad_cli_runner::export::BomSettings {
                fields,
                labels,
                group_by,
                exclude_dnp: false,
            }
        }
        BomPreset::Jlcpcb => {
            // The field the part numbers are kept in; LCSC unless the parts use another spelling.
            let field = ["LCSC", "LCSC Part", "LCSC Part #", "JLCPCB Part #"]
                .into_iter()
                .find(|f| {
                    design
                        .symbols
                        .iter()
                        .any(|s| s.properties.get(*f).is_some_and(|v| !v.is_empty()))
                })
                .unwrap_or("LCSC");
            kicad_cli_runner::export::BomSettings {
                fields: names(&["Value", "Reference", "Footprint"])
                    .into_iter()
                    .chain([field.to_owned()])
                    .collect(),
                labels: names(&["Comment", "Designator", "Footprint", "LCSC Part #"]),
                group_by: names(&["Value", "Footprint"])
                    .into_iter()
                    .chain([field.to_owned()])
                    .collect(),
                exclude_dnp: true,
            }
        }
        BomPreset::Pcbway => {
            let pick = |names: &[&'static str]| -> String {
                names
                    .iter()
                    .find(|f| {
                        design
                            .symbols
                            .iter()
                            .any(|s| s.properties.get(**f).is_some_and(|v| !v.is_empty()))
                    })
                    .copied()
                    .unwrap_or(names[0])
                    .to_owned()
            };
            let mfr = pick(&["Manufacturer", "MFR", "Mfr"]);
            let mpn = pick(&["MPN", "Manufacturer Part Number", "Mfr Part #"]);
            kicad_cli_runner::export::BomSettings {
                fields: vec![
                    "Reference".into(),
                    "${QUANTITY}".into(),
                    "Value".into(),
                    "Footprint".into(),
                    mfr.clone(),
                    mpn.clone(),
                ],
                labels: names(&[
                    "Designator",
                    "Quantity",
                    "Value",
                    "Package",
                    "Manufacturer",
                    "Manufacturer Part Number",
                ]),
                group_by: vec!["Value".into(), "Footprint".into(), mpn],
                exclude_dnp: true,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install() -> KicadInstall {
        KicadInstall {
            cli: PathBuf::from("kicad-cli"),
            version: kicad_cli_runner::KicadVersion::parse("Version: 11.0.0, release build").unwrap(),
            source: kicad_cli_runner::InstallSource::Path,
        }
    }

    #[tokio::test]
    async fn detection_is_retried_until_an_install_is_found() {
        let installs = Installs::default();
        assert!(installs.get(|| async { vec![] }).await.is_empty());
        assert_eq!(installs.get(|| async { vec![install()] }).await, [install()]);
        // Once found, installs are kept and detection does not run again.
        let kept = installs.get(|| async { panic!("detected again") }).await;
        assert_eq!(kept, [install()]);
    }

    #[tokio::test]
    async fn calls_that_wait_for_a_detection_share_an_empty_result() {
        let installs = Installs::default();
        let slow_and_empty = || async {
            tokio::task::yield_now().await;
            vec![]
        };
        let (first, waiting) = tokio::join!(
            installs.get(slow_and_empty),
            installs.get(|| async { panic!("a waiting call detected again") }),
        );
        assert!(first.is_empty() && waiting.is_empty());
        // A later call looks again.
        assert_eq!(installs.get(|| async { vec![install()] }).await, [install()]);
    }
}
