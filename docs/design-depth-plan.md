# Plan: hierarchy, real parts, board setup, intent-driven routing, and estimates (Phases 17 to 21)

Status: planned 30 Nov 2026, after v0.11.0; X1, X4, and X8 decided the same day; Phase 17 (v0.12.0) and Phase 18 (v0.13.0) done on 30 Nov 2026, Phase 19 (v0.14.0), Phase 20 (v0.15.0), and Phase 21 (v0.16.0) on 1 Dec 2026; 21b (full estimates) is for later, planned on its own. The task lists are in [tasks.md](tasks.md), Phases 17 to 21. This page holds the reasoning: what each feature is for, what already exists, what KiCad 11 offers, the order to build in, and the decisions that need the project owner's review (X1 to X10).

## The six features

| | Feature | Size | Value | Phase |
|---|---|---|---|---|
| F1 | **Hierarchical sheets and scoped nets**: read, create, and edit sub-sheets, global and hierarchical labels, and repeated instances | L | Highest: real designs need it, and it is our biggest gap | 17 (v0.12.0) |
| F2 | **Real parts into the project**: a part found through the pcbparts MCP brought in as a symbol, footprint, and 3D model, so a plan can use it without a hand-built library | M | High: the step after `parts_lookup` (15.0) | 18 (v0.13.0) |
| F4 | **Stackup and rules write**: set the stackup, the layer count, and the board's DRC rules (custom rules, severities, exclusions) from a plan, with our read-back | M | High: F3 needs it | 19 (v0.14.0) |
| F5 | **Long operations that can be waited on and cancelled**: autoroute is the first user | S to M | Medium: an autoroute now blocks a tool call for up to 15 minutes | 19 (v0.14.0) |
| F3 | **Intent-driven routing**: net-class intent for power current, impedance, and differential pairs, turned into rules and handed to the router. It replaces the 16.1 and 16.2 workflow; their tools stay as the building blocks | L | High once F4 exists | 20 (v0.15.0) |
| F6 | **Electrical and thermal estimates**: a first version with trace current, temperature rise, voltage drop, and the impedance from 16.2; the full version later | S (first) / L (full) | Medium | 21 (v0.16.0); full version 21b, later |

F2 and F4 do not depend on F1, so Phases 18 and 19 could run alongside 17 in separate sessions (they touch different crates' files: libraries and the schematic plan's part lookup for F2, the board rules and the job runner for F4 and F5). F3 needs F4, and F6 reads F3's intent. The planned order is the safe one: one phase at a time, each released.

```mermaid
flowchart LR
    V11["v0.11.0<br/>(Phase 16)"] --> P17["Phase 17 (v0.12.0)<br/>hierarchical sheets,<br/>scoped nets,<br/>repeated instances"]
    V11 --> P18["Phase 18 (v0.13.0)<br/>real parts:<br/>symbol, footprint,<br/>3D into a project library"]
    V11 --> P19["Phase 19 (v0.14.0)<br/>stackup, layers,<br/>custom rules write;<br/>jobs: wait and cancel"]
    P19 --> P20["Phase 20 (v0.15.0)<br/>intent per net class:<br/>current, impedance, pairs<br/>→ rules → router → checks"]
    P20 --> P21["Phase 21 (v0.16.0)<br/>estimates: current,<br/>temperature rise,<br/>voltage drop, impedance"]
    P17 -.->|"scoped net names<br/>in board tools"| P20
    P18 -.->|"imported parts<br/>in sheet plans"| P20
```

## What already exists

| Feature | Already there | What is missing |
|---|---|---|
| F1 | `GetSchematicHierarchy` is probed and the `sch.read_hierarchy` capability exists (live only). `GetItems` reads global and hierarchical labels and sheet symbols, but `design.rs` and `kicad_sexpr::sch` count them as unsupported. The tidy refuses sheets, buses, and global labels. The live netlist (`GetSchematicNetlist`) already lists nets per sheet path. The page and title block (15.1) are per file | A model of the sheet tree, per-instance references, nets across sheets named as KiCad names them, tools that take a sheet, labels of every kind in plans, sheet symbols and pins in plans, multi-sheet circuit plans, repeated sheets, multi-file writes for the file provider, and board updates keyed by sheet path |
| F2 | `parts_lookup` (15.0) turns `bom_review`'s lookups into pcbparts MCP calls. `sym_search`/`sym_get` and `fp_search`/`fp_get` read the install's libraries and the project's `sym-lib-table` and `fp-lib-table`. `sch_set_fields_plan` records part numbers | Taking symbol and footprint text in, checking it, writing it to a project library and registering that library, a 3D model, and linking the three |
| F4 | `pcb_rules_plan` (14.3) writes net classes, assignments, board minimums, and mask and paste margins, with read-back. `GetBoardStackup` and `(setup (stackup …))` are read (16.2) | Writing the stackup and the layer count, custom rules (`.kicad_dru`), DRC severities and exclusions, predefined sizes |
| F5 | `pcb_autoroute_plan` (14.8) has a time limit that kills the whole process tree; headless KiCad runs in a kill-on-close job object | A job that outlives the tool call, its progress, waiting with a bound, and cancelling |
| F3 | Net classes with diff pair width and gap (14.3, 16.1); `pcb_impedance` gives widths and gaps per layer for a target (16.2); `layout_checks::width_for_current` (16.3); the autorouter takes per-class widths in the DSN (14.8); pairs routed with `pcb_diff_pair_plan` and locked, then the rest autorouted (16.1) | One place to say what each class of nets needs, the rules derived from it per layer, a routing order that follows it, and checks against it |
| F6 | IPC-2221 width for a current (16.3), the stackup's copper thickness, track and via geometry per net, `pcb_impedance` for a width | Resistance along a net, the drop from a source to each load, the heat in each track, the impedance a routed net actually has, all in one report |

## What KiCad 11 (10.99) offers

From the vendored protos; each is probed before it is relied on, as in Phases 14 to 16 (17.0, 19.0, 20.0).

| Need | API, file, or CLI | Known state |
|---|---|---|
| The sheet tree | `GetSchematicHierarchy` → `SheetInstance{path, name, filename, page_number, children}` | Handled for the root (Phase 0); sub-sheets not tried |
| Items on a sub-sheet | `GetItems` with the sheet path in the request header; `SchematicSymbolInstance.path` reports the sheet | Not tried on a sub-sheet |
| Sheet symbols and pins | `SheetSymbol{position, size, name_field, filename_field, pins, page_number, path}`, `SheetPin{text, side, shape}` through `CreateItems`/`UpdateItems`/`DeleteItems` | Not tried. Unknown: whether creating a sheet symbol for a file that does not exist makes the file |
| Labels | `GlobalLabel`, `HierarchicalLabel`, `DirectiveLabel` (net class directives) | Read in Phase 8; create not tried |
| Nets across sheets | `GetSchematicNetlist` → `SchematicNet{name, sheets[{path, items}]}`; `kicad-cli sch export netlist` for files | Handled on one sheet |
| Board side | footprints carry `symbol_path` (a `SheetPath`) and `(sheetname)`/`(sheetfile)` in the file | Read, not used |
| Custom rules | `GetCustomDesignRules`/`SetCustomDesignRules` with `CustomRule{name, condition, constraints[{type, min, opt, max}], layer, severity}`; 41 constraint types including `LENGTH`, `SKEW`, `DIFF_PAIR_GAP`, `MAX_UNCOUPLED`, `TRACK_WIDTH`, `VIA_COUNT`, and (since 11.0) a return path setting | Handled with an empty list; a non-empty list not tried |
| Severities, exclusions, predefined sizes | `BoardDesignRules{severities, exclusions, predefined_sizes}` in `SetBoardDesignRules` | Minimums handled (14.3); these fields not tried |
| Layer count | `GetBoardEnabledLayers`/`SetBoardEnabledLayers` | Get handled; set not tried |
| Stackup write | `UpdateBoardStackup` | **Documented "not yet implemented"**: the file's `(setup (stackup …))` must be written instead (X6) |
| Library files | `kicad-cli sym upgrade` and `fp upgrade` bring older library formats to the current one; `kicad-cli fp export svg` and `pcb render` show a footprint and its 3D model | Not tried |
| Long operations, MCP side | rmcp 3.7 has progress notifications, `notifications/cancelled`, and SEP-2663 tasks (`tasks/get`, `tasks/cancel`) | Clients differ in what they support (X7) |

## Phase 17: hierarchical sheets and scoped nets (F1, v0.12.0)

**Goal.** An assistant can read any hierarchical KiCad design, including the `complex_hierarchy` and `multichannel` demos that ship with KiCad, and can build and edit one: sub-sheets with ports, global and hierarchical labels, and a sheet used several times, each instance with its own references, all checked by ERC and the netlist read back.

**The model.** A project is a tree of sheet *instances* (a path of sheet-symbol ids from the root) over sheet *files*. One file can appear at several paths. Symbols live in files; their references, units, and per-instance fields live at paths. Net names follow KiCad's rules, which the netlist read-back checks:

| Connection | Scope | KiCad's name |
|---|---|---|
| Wire, local label | The sheet instance | `/Sub/NET` (path of sheet names, then the label) |
| Hierarchical label ↔ sheet pin of the same name | Joins a child instance's net to the parent's net at that pin | The highest-level driver's name wins, per KiCad's priority |
| Global label, power symbol | The whole project | `NET` (no path) |
| Unnamed net | The sheet instance | `Net-(R1-Pad1)` with that instance's reference |

**Tasks.**

| | Task | Notes |
|---|---|---|
| 17.0 | Probe on 10.99: the hierarchy of both demos; `GetItems` on a sub-sheet by path; per-instance references on `multichannel`; `CreateItems` of a sheet symbol (new file and existing file), sheet pins, global and hierarchical labels; the netlist's names for each kind of connection; how the file stores instances (`(instances (project (path …)))` per symbol, `(sheet_instances)`); headless save of every changed file | Results go in kicad-api-compatibility.md. If a new sheet file cannot be made through the API, the server writes an empty sheet file first (as KiCad's own template), then places the sheet symbol |
| 17.1 | Read model: `kicad_domain::hierarchy` (`SheetTree`, `SheetInstance`, `InstancePath`, per-instance `Reference`); net naming across sheets as above, unit-tested against the demos' `kicad-cli` netlists; the file provider reads every file the root names (today it reads only the root) | `sch.read_hierarchy` becomes `project_file` for the file provider |
| 17.2 | Read tools: `sch_hierarchy` (the tree with names, files, pages, each sheet's pins and the labels they match, pins with no label and labels with no pin, files used more than once); every schematic read tool takes `sheet` (a path such as `/Power/` or a sheet name); `sch_get_netlist` gives scoped names and, per net, the sheets it crosses; `sch_review` per sheet and across sheets (new findings: `SHEET_PIN_UNMATCHED`, `HIER_LABEL_UNUSED`, `GLOBAL_LABEL_SINGLE`, `NET_NAME_CONFLICT` for two names on one net) | Default `sheet` is the root, so existing calls keep their meaning |
| 17.3 | Labels of every kind in plans: `sch_label_plan` and the draw plan take `kind: local | global | hierarchical` and a label shape (input, output, bidirectional, passive); the reconnect router and the tidy treat global and hierarchical labels as connection points, and sheet symbols as blocks with pins, instead of refusing them | The tidy keeps a sheet symbol's place unless asked; its pins move with it |
| 17.4 | `sch_sheet_plan`: add a sub-sheet (new or existing file), with name, place, size (grown to fit its pins), page number; add, remove, rename, and move sheet pins; **sync pins from the child's hierarchical labels** (as KiCad's own "sync sheet pins"); remove a sheet (its file kept unless `delete_file: true` and no other instance uses it); wire a sheet pin on the parent to a net with the reconnect router | The plan lists every file it writes |
| 17.5 | Multi-sheet circuit plans: `sch_plan_changes` takes `sheets: [{name, file?, components, nets, ports}]` plus the root's own parts and nets; a port is a net that leaves the sheet (a hierarchical label inside, a pin on the sheet symbol outside); `global_nets` for nets every sheet sees (power is global already). Each sheet is laid out by the existing engine; the root lays out sheet symbols as blocks in the signal-flow order; the 150-part limit applies per sheet | One plan, one apply; the read-back compares the whole netlist with scoped names |
| 17.6 | Repeated instances: `instances: n` (or a list of names) on a sheet entry; references annotated per instance (X4); a plan that edits a file used by several instances says so and lists every instance (X5); per-instance fields (`sch_set_fields_plan` with `sheet`), so channel 2 can have a different value | DNP and value per instance through instance fields; variants are not in scope |
| 17.7 | File provider: a plan that changes several files writes them all to a staging folder, checks the root with `kicad-cli` (netlist and ERC), and replaces all of them or none, each with its backup | Same rule as one file (Phase 6), widened |
| 17.8 | Board side: `pcb_update_from_schematic_plan` matches footprints by symbol path, not reference, so repeated channels and re-annotation keep their footprints; board tools accept scoped net names (`/Ch1/OUT`); `bom_get` lists each instance's references; checkpoints (14.6) include every sheet file | The netlist import already carries paths; the planner must keep them |
| 17.9 | Tests, docs, release (v0.12.0) | New fixtures: a two-level design made by the tools; the two demos read only |

**Exit criteria.** (1) Both demos read: `sch_hierarchy` matches their trees, and `sch_get_netlist` matches `kicad-cli`'s netlist net for net with scoped names. (2) One plan builds a root with a power sheet and a channel sheet used twice (ports in and out, a global `VBUS`), ERC clean, every instance annotated, the netlist read back as planned. (3) A pin added to the channel sheet's file is synced to both sheet symbols and wired on the root. (4) The board updated from it has one footprint per instance with the right references, and survives a re-annotation. (5) The same on KiCad 10 through the file provider, written all-or-nothing.

## Phase 18: real parts into the project (F2, v0.13.0)

**Goal.** From a part number to a part a plan can place: the assistant fetches the symbol and footprint text through the pcbparts MCP (`cse_get_kicad`), hands it to our tool, and gets a checked project library entry with its fields and 3D model linked. The server still makes no network call (W1, X2).

**Flow.**

```mermaid
sequenceDiagram
    participant A as Assistant
    participant P as pcbparts MCP
    participant T as thingsvu-tools
    participant L as Project library
    A->>T: parts_lookup (15.0)
    T-->>A: calls to make, now including cse_get_kicad
    A->>P: jlc_get_part / cse_get_kicad (MPN)
    P-->>A: symbol and footprint text, datasheet, LCSC, package
    A->>T: lib_import_plan (texts, MPN, fields, 3D source)
    T-->>A: plan: names, checks, files to write
    A->>T: lib_apply_plan (confirm)
    T->>L: thingsvu.kicad_sym, thingsvu.pretty, thingsvu.3dshapes, lib tables
    T-->>A: read back, sym_get / fp_get of the new part
    A->>T: sch_plan_changes with thingsvu:MPN
```

**Tasks.**

| | Task | Notes |
|---|---|---|
| 18.0 | Probe: what `cse_get_kicad` returns for three parts (an IC, a connector, a passive): symbol and footprint format and version, field names, any 3D reference; what `jlc_get_part` says about packages and 3D; `kicad-cli sym upgrade`/`fp upgrade` on what comes back; whether a running editor sees a new project library without a restart | Kept to a few calls, because pcbparts shares a daily download limit. Findings go in kicad-api-compatibility.md |
| 18.1 | The project library (X3): created on first use as `<project>/libraries/thingsvu.kicad_sym`, `thingsvu.pretty/`, `thingsvu.3dshapes/`, registered in the project's `sym-lib-table` and `fp-lib-table` with `${KIPRJMOD}` paths; other entries in those tables kept byte for byte | |
| 18.2 | `lib_import_plan` / `lib_apply_plan`: takes symbol text, footprint text (or file paths the assistant saved), MPN, manufacturer, LCSC or other supplier numbers, datasheet; older formats upgraded with `kicad-cli`; names normalised (symbol and footprint named by MPN, or by package for a footprint several parts share); fields set (MPN, Manufacturer, LCSC, Datasheet, Description); the symbol's `Footprint` field points at `thingsvu:<footprint>`; replacing an existing entry needs `replace: true` and shows the difference | One plan per part or a batch of parts; every file written atomically with backups |
| 18.3 | Checks before writing (also a read-only `lib_check` for any library part): symbol pin numbers against footprint pad numbers (missing, extra, duplicates, exposed pads); pin electrical types present; footprint has courtyard, fab, and silkscreen; pad sizes and drills plausible for the package; the footprint's pin 1 marked; the 3D model's box roughly over the pads | Findings, not silent fixes; an import with errors needs `accept_findings` |
| 18.4 | 3D model (X2): a model file the user or assistant saved (STEP or WRL), copied into `thingsvu.3dshapes`; or a model from KiCad's own 3D library matched by package and pitch (said how sure); or a generated VRML box from the courtyard and a `height_mm`, marked as a placeholder in the footprint's model entry and in every BOM and review that lists it | A STEP box is not generated: the board's STEP export would carry a placeholder unnoticed |
| 18.5 | Use in plans and reviews: `sym_search`/`fp_search` rank project-library parts first; `sch_plan_changes` and `sch_footprint_plan` accept them; `bom_review` knows the imported fields; `parts_lookup` adds the `cse_get_kicad` → `lib_import_plan` step for parts with no library symbol; `pcb_review` warns about placeholder 3D models | |
| 18.6 | Tests, docs, release (v0.13.0) | Fixtures: saved pcbparts answers (text only) for offline tests, so CI makes no network call |

**Exit criteria.** An ESP32-S3 module, a USB-C connector, and a regulator, none in KiCad's libraries under their part numbers, imported from pcbparts answers into a project library, checked, placed by a circuit plan, updated onto the board, shown in a 3D render, and listed in the BOM with their part numbers; a broken footprint (a missing pad) is refused with a finding.

## Phase 19: stackup and rules write, and long operations (F4 and F5, v0.14.0)

### Stackup and rules write (F4)

**Goal.** A board's physical setup comes from a plan: layer count, stackup (thickness, dielectric, copper weight, finish), custom DRC rules, severities, exclusions, and predefined sizes, each read back after it is written and checked with DRC.

| | Task | Notes |
|---|---|---|
| 19.0 | Probe: `SetCustomDesignRules` with real rules (each constraint type F3 will use, with layer and condition); `SetBoardDesignRules` severities, exclusions, predefined sizes; `SetBoardEnabledLayers` adding two inner layers and removing an empty one; `UpdateBoardStackup` still unimplemented; writing `(setup (stackup …))` to a saved board then reopening (headless) or reverting (gui, W3) | |
| 19.1 | `kicad_domain::stackup_edit`: a request (copper layer count, finished thickness, per dielectric thickness, εr, loss tangent, material, per copper layer weight in oz or µm, finish, mask) checked for symmetry, total thickness against the target, and εr ranges; presets as data (KiCad's default 2- and 4-layer, and fab stackups the user names, labelled "check with your fab") | |
| 19.2 | `pcb_stackup_plan`: the plan shows layer by layer what changes and what each changes for the impedances (`pcb_impedance` before and after). Applied by the stackup write path (X6); read back with `GetBoardStackup`; layer removal only for layers with nothing on them, unless named and `remove_content: true` | Impedance-based net classes are flagged stale after a stackup change (F3 re-derives them) |
| 19.3 | `pcb_rules_plan` gains `custom_rules` (name, condition, constraints with min, opt, max, layer, severity, comment) and `remove_custom_rules`; live through `SetCustomDesignRules`, file sessions write `.kicad_dru` (other rules kept byte for byte); a condition KiCad cannot parse is refused with KiCad's own error (from the response status or a DRC run) | Rules written by F3 carry a `thingsvu:` name prefix, so they can be found and replaced without touching the user's own |
| 19.4 | Severities (error, warning, ignore per DRC type), exclusions (add or remove one marker, with a reason), and predefined track, via, and pair sizes, in `pcb_rules_plan` | |
| 19.5 | `pcb_rules` (read) lists custom rules, severities, exclusions, and predefined sizes next to the classes and minimums; checkpoint diffs (14.6) include the stackup and custom rules | |

### Long operations (F5)

**Goal.** A long tool call returns at once with a job; the assistant can ask how it is going, wait for it with a bound, and cancel it, and the result is the same as the blocking call's.

| | Task | Notes |
|---|---|---|
| 19.6 | `kicad-ai-mcp::jobs`: a job registry in the server (id, kind, session, state `queued | running | done | failed | cancelled`, progress text and fraction, start time, deadline, the final envelope, a cancel token); one job per board at a time; a job's processes in a kill-on-close job object; jobs end with the server (said so) | |
| 19.7 | `job_status` (one or all), `job_wait` (blocks up to `wait_s`, at most 50 s so a client's call timeout is not hit, then returns the state), `job_cancel` (kills the process tree, deletes temporary files, applies nothing) | |
| 19.8 | `pcb_autoroute_plan` takes `background: true` and returns `job_id`; progress from Freerouting's output (pass number, unrouted count); the finished job holds the usual plan id, bound to the board's revision as now, so a board changed during routing is refused at apply | Without `background`, the call behaves as today |
| 19.9 | MCP protocol (X7): progress notifications when the client sends a progress token; `notifications/cancelled` cancels the job behind a call; SEP-2663 tasks when the client declares support. The job tools work in every client | |
| 19.10 | Other long calls as jobs: DRC on large boards, `pcb_fab_package`, STEP export, renders | Each by a `background` flag |
| 19.11 | Tests, docs, release (v0.14.0) | |

**Exit criteria.** The regulator board goes from two to four layers with a 1.6 mm fab stackup, read back and DRC clean; a custom rule (a length limit on a net class) and a severity change are written, read back, and seen in DRC; the same through the file provider on a closed board. An autoroute run in the background reports progress, is waited on in steps, and a second run is cancelled with no Freerouting process left and nothing applied.

## Phase 20: intent-driven routing (F3, v0.15.0)

**Goal.** The user says what each group of nets needs; the tools turn it into rules, route in the order it implies, and check the result against it. Today an assistant has to call `pcb_impedance`, translate the answer into `pcb_rules_plan`, route pairs with `pcb_diff_pair_plan`, autoroute the rest, and check by hand (the 16.1 and 16.2 workflow). Intent replaces that sequence; those tools stay as the parts it is built from.

**Intent per net class.**

| Kind | What the user gives | What the tools derive |
|---|---|---|
| `power` | current (A), allowed temperature rise (default 10 °C), optional source pad, loads, and allowed drop | Width per layer (IPC-2221, outer and inner differ), via size and how many vias per layer change, clearance; F6 uses source and loads |
| `impedance` | single-ended Z0 (Ω), tolerance | Width per layer from the stackup (16.2) |
| `diff_pair` | differential Z (Ω), max skew (mm or ps), max uncoupled length | Width and gap per layer (16.2), custom rules for gap, skew, and uncoupled length |
| `length` | a match group, a target or max length, tolerance | Custom rules for length and skew; meanders (16.1) for single nets as well as pairs |
| `plane` | the net poured on given layers | Pour plans (15.5) and stitching (15.6) suggested, return-path checks (16.3) on |
| `default` | nothing | The board's minimums |

Where KiCad has a place for a value (class width, clearance, via, pair width and gap; custom rules for per-layer widths, length, skew, gap, uncoupled length, via count), it goes there, so KiCad's own DRC checks it. What KiCad has no place for (current, Z targets, source and loads) is kept in a project file next to it (X1).

| | Task | Notes |
|---|---|---|
| 20.0 | Probe: KiCad's DRC with the custom rules above on the pair fixture (does each fire as expected); Freerouting with per-class widths and clearances from the DSN, with locked pairs already on the board | X8 decided: no wide-track probe |
| 20.1 | `kicad_domain::intent`: the kinds above, assignment by class, net, or pattern, validation (a net in two intents, a pair with one side, a current with no stackup), and the derivation, each derived value with its formula and inputs | |
| 20.2 | `pcb_intent_plan`: set or remove intent; the plan shows each class's derived rules per layer and the rules plan it implies (net classes, assignments, `thingsvu:` custom rules); applied through `pcb_rules_plan`'s apply and read back. `pcb_intent` (read): the intent, the derived rules, and whether they are stale (the stackup or a class changed by hand) | |
| 20.3 | Intent from the schematic: net class directive labels (KiCad's own), and `sch_plan_changes` nets with `class` and `intent`, carried to the board by the update | |
| 20.4 | Routing by intent: `pcb_autoroute_plan` with `by_intent: true` checks that every pair with intent is already routed (with `pcb_diff_pair_plan`, from waypoints) and locked, and refuses with the pairs still to route otherwise; then Freerouting routes power classes at their widths and the rest around the locked pairs; length groups are meandered after; one plan, applied with DRC before and after as now. Runs as a job (F5) | X8 |
| 20.5 | Checks by intent in `pcb_review`: `INTENT_WIDTH` (a track narrower than its layer's derived width), `INTENT_IMPEDANCE` (the Z0 of the width actually routed), `INTENT_SKEW`, `INTENT_UNCOUPLED`, `INTENT_LENGTH`, `INTENT_VIAS` (too few vias for a current), next to KiCad's DRC of the custom rules | |
| 20.6 | Tool descriptions and the server instructions point to intent first; `pcb_impedance`, `pcb_diff_pair_plan`, and `pcb_length_match_plan` are described as the lower-level tools (X9) | |
| 20.7 | Tests, docs, release (v0.15.0) | |

**Exit criteria.** On a four-layer test board with a 2 A power rail, a 50 Ω signal, and a 90 Ω USB pair: one intent plan gives the widths per layer and the custom rules, which DRC reads; routing by intent routes the pair together, the power rail at its width, and the rest; `pcb_review` reports no intent findings; then a stackup change (19.2) marks the impedance rules stale and a new intent plan fixes them.

## Phase 21: electrical and thermal estimates, first version (F6, v0.16.0)

**Goal.** Numbers an engineer would otherwise work out by hand for each power rail and controlled net, from the routed board and the stackup, each labelled as an estimate with its method and assumptions (X10). Not a simulator.

| | Task | Notes |
|---|---|---|
| 21.1 | `kicad_domain::estimates::resistance`: DC resistance of each track segment (copper resistivity at temperature, thickness from the stackup, width, length) and via (barrel plating thickness assumed 25 µm unless given); a net as a resistor network between its pads | Pours are not modelled in the first version: a path through a pour is reported as "through a pour, not estimated" |
| 21.2 | Voltage drop: for a net with a source and loads (from intent, 20.1, or given in the call), a nodal solve of the network gives the drop to each load, the current in each segment, and the worst path | Works for meshes, not only trees |
| 21.3 | Heat: I²R per segment and per via, and the temperature rise from IPC-2221 for each segment's current (the same formula as 16.3, and its known conservatism said) | |
| 21.4 | Impedance as routed: for each net with an impedance or pair intent, the Z0 of each segment's width on its layer, and where it changes (a neck-down at a pad, a layer change) | Uses 16.2 |
| 21.5 | `pcb_estimate`: per net or for every net with intent; `pcb_review` gains an `estimates` block and findings `DROP_TOO_HIGH`, `TRACK_HOT`, `IMPEDANCE_STEP` | |
| 21.6 | Tests, docs, release (v0.16.0) | Hand-worked examples in unit tests (a 10 mm × 0.25 mm 1 oz track is about 20 mΩ at 25 °C) |

**The full version (21b, later, planned on its own):** pours as a grid of resistors (current density, hot spots, the drop across a plane), parts' heat from a power the user gives and their package (θJA) with the copper around them, via arrays' current, crosstalk from parallel run length and spacing, and a hand-off to a SPICE or field-solver tool for anything that needs one.

**Exit criteria.** For the regulator board, `pcb_estimate` gives each power rail's drop to each load and the hottest segment, matching hand calculations within 5%; a deliberately narrowed track is reported as too hot and too lossy; each controlled-impedance net's routed Z0 is listed with any step.

## Decisions for the project owner's review

| | Decision | Proposal |
|---|---|---|
| X1 | Where intent lives (F3) | KiCad's own stores for everything KiCad can hold (net classes, custom rules with a `thingsvu:` name prefix), and `<project>/.thingsvu/intent.json` for the rest (currents, Z targets, sources and loads). The intent file is the source; the rules are derived and can be re-derived. Alternative: encode everything in custom rule comments (fragile, KiCad may rewrite them). **Decided (project owner, 30 Nov 2026):** as proposed |
| X2 | 3D models without network calls (F2) | Keep W1: the server downloads nothing. Models come from a file the user or assistant saved, KiCad's own 3D library by package, or a generated VRML placeholder box, always marked as such. Alternative: allow downloads from the pcbparts host only (changes W1, so not proposed) |
| X3 | The project library | One library per project named `thingsvu` under `<project>/libraries/`, registered with `${KIPRJMOD}` paths, so the project folder carries its parts. The name is a server setting |
| X4 | References in repeated sheets | KiCad's "sheet number × 100" scheme (R101, R201, …) for repeated sheets, first free number elsewhere; `annotation: first_free` to opt out. **Decided (project owner, 30 Nov 2026):** as proposed |
| X5 | Editing a sheet file used by several instances | Allowed: the plan says that every instance changes and lists them. Per-instance differences only through instance fields (value, DNP, part number). Splitting an instance into its own file is a separate plan step (`make_unique: true` in `sch_sheet_plan`) |
| X6 | Writing the stackup while `UpdateBoardStackup` is unimplemented | File sessions: write `(setup (stackup …))` directly, checked by DRC. Headless: save, write the file, reopen (the 14.5 reload). GUI: only with no unsaved changes, then revert, after telling the user (W3). Switch to `UpdateBoardStackup` when a KiCad build implements it (the 19.0 probe re-runs at each re-pin) |
| X7 | Which protocol for long operations | Job tools always, because every client can call tools; MCP progress and `notifications/cancelled` where the client uses them; SEP-2663 tasks when the client declares support. Jobs are lost if the server exits, and say so |
| X8 | Pairs and the autorouter under intent (W6) | **Decided (project owner, 30 Nov 2026):** pairs keep the 16.1 workflow: each pair is routed with `pcb_diff_pair_plan` from waypoints, locked, and then Freerouting routes the rest of the board around them (`keep_existing`). W6 stays: no router of our own. The wide-track probe through Freerouting is dropped |
| X9 | What happens to the 16.1 and 16.2 tools | Kept as lower-level tools; intent calls them. Not removed, so existing assistants and tests keep working |
| X10 | How far estimates go | First version: DC resistance, drop, I²R, IPC-2221 rise, routed Z0; closed-form or a small linear solve, labelled with method and assumptions. Pours, part heat, and crosstalk in 21b. No claim of accuracy beyond the formulas' |

## Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Sheet symbols or sub-sheet edits are unhandled over the API in the pinned build | F1 cannot edit live | 17.0 probes first; the file provider path (17.7) works without the API; a headless session can save, edit files, and reopen as for the stackup |
| Our net names across sheets differ from KiCad's | Wrong read-back, false mismatches | Names taken from KiCad's netlist wherever one is available; our naming only for planning, unit-tested against both demos |
| Repeated instances confuse the board update | Footprints lost or duplicated on re-annotation | 17.8 matches by symbol path; a re-annotation test in the exit criteria |
| Imported symbols or footprints are wrong (pins swapped, wrong package) | A board that does not work | 18.3 checks pins against pads and pads against the package; the plan lists what came from where; a library part never replaces another silently |
| pcbparts limits or format changes | Imports fail | Saved answers for tests; 18.0 records the formats; `lib_import_plan` takes plain text from any source, not only pcbparts |
| A running editor does not see a new project library | A plan cannot place the part live | 18.0 probes; the fallback reopens the headless session or tells the GUI user to reload libraries |
| A stackup or layer change destroys content | Lost copper on removed layers | Removal refused for layers with content unless named; a checkpoint before every stackup apply |
| Custom rule conditions are a language of their own | Bad rules break DRC | Rules we write come from templates; free-form rules are checked by KiCad before they are kept |
| Estimates are taken as exact | Bad design decisions | Every number says its method, inputs, and assumptions; the docs give the formulas' known errors |
