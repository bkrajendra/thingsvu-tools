# Architecture

How thingsvu-tools is built **as of version 0.1**. The design plan ([kicad-ai-mcp-design-plan.md](kicad-ai-mcp-design-plan.md)) holds the reasoning and the history; where the two differ, this page is right. [Changes from the plan](#changes-from-the-original-plan) lists what moved.

## The pieces

```mermaid
flowchart TB
    LLM["AI assistant<br/>(MCP host)"]

    subgraph MCP["kicad-ai-mcp: one process per assistant, stdio"]
        TOOLS["MCP tools<br/>session_*  sch_*<br/>plan store, idempotency keys,<br/>result envelope"]
    end

    DOMAIN["kicad-domain<br/>circuit spec, plans, layout engine,<br/>readability checks, capabilities, results"]
    ANY["kicad-session<br/>AnySession"]

    subgraph API["API sessions: KiCad 11"]
        SESS["Session<br/>headless or gui"]
        IPC["kicad-ipc<br/>protobuf over a native NNG client"]
        REG[("instance registry<br/>one JSON file per editor")]
    end

    subgraph FILE["File sessions: KiCad 10, or no KiCad running"]
        FS["FileSession<br/>verified copy, atomic replace"]
        SEXPR["kicad-sexpr<br/>parser, library reader,<br/>in-place writer"]
    end

    CLIR["kicad-cli-runner<br/>discovery, ERC, netlist, PNG"]
    CLI["kicad-cli"]
    HL["kicad-cli api-server<br/>headless, a child of the MCP process"]
    GUI["KiCad 11 editor"]
    PLUGIN["kicad-ai-plugin<br/>toolbar button: registers the editor"]
    FILES[("schematic files")]

    LLM <-->|"MCP JSON-RPC over stdio"| TOOLS
    TOOLS --> DOMAIN
    TOOLS --> ANY
    ANY --> SESS
    ANY --> FS
    SESS --> IPC
    IPC <-->|"private named pipe or socket"| HL
    IPC <-->|"socket and token from the registry"| GUI
    GUI -->|"runs it on a button press"| PLUGIN
    PLUGIN -->|"writes socket, token, version"| REG
    SESS -->|"reads"| REG
    FS --> SEXPR
    SEXPR <--> FILES
    SESS --> CLIR
    FS --> CLIR
    CLIR --> CLI
    CLI --> FILES
    HL <--> FILES
    GUI <--> FILES
```

Every provider produces the same kind of session, so the tools do not care which one they are talking to. What each can do is probed (API sessions) or fixed (file sessions) and reported in the capability matrix: [capability-matrix.md](capability-matrix.md).

## Crates

```mermaid
flowchart LR
    mcp["kicad-ai-mcp<br/>(binary)"] --> session
    mcp --> domain
    mcp --> runner
    plugin["kicad-ai-plugin<br/>(binary)"] --> session
    plugin --> ipc
    plugin --> domain
    plugin --> runner
    session["kicad-session"] --> ipc
    session --> sexpr
    session --> runner
    session --> domain
    sexpr["kicad-sexpr"] --> domain
    mcp --> sexpr
    domain --> mech["mech-model"]
    ipc["kicad-ipc"]
    runner["kicad-cli-runner"]
    domain["kicad-domain"]
    mock["kicad-ipc-mock<br/>(tests)"] -.-> ipc
    faults["kicad-fault-tests<br/>(tests)"] -.-> session
    faults -.-> mock
```

| Crate | Responsibility | Must not |
|---|---|---|
| `kicad-domain` | Circuit spec, validation, geometry, plans and their operations, the layout engine and its readability checks, the tidy planner, the arrange planner, and the router for existing designs, capability and result types | Depend on a transport, KiCad, or the file system |
| `kicad-ipc` | KiCad's protobuf API (vendored protos), the NNG `ipc` transport written in Rust, request deadlines, status mapping | Leak protobuf types upward |
| `kicad-cli-runner` | Finds KiCad installs; runs `kicad-cli` with fixed argument arrays (ERC, DRC, netlist, PNG, Gerbers, drill, positions, STEP, plots, Gerber read-back) and Freerouting; parses reports | Use a shell, or treat exit code 0 as proof of correctness |
| `kicad-sexpr` | Parses KiCad files keeping source positions; reads symbol libraries and schematics; writes a plan into a schematic by editing only the text the plan names (inserting new items, deleting old ones, changing a symbol's numbers) | Re-print a file; change its format version |
| `kicad-session` | `Session` (headless or gui, over the API), `FileSession`, and `AnySession` over both; capability probing; applying a plan and verifying it; the editor registry | Fall back to another backend after KiCad rejected a request |
| `kicad-ai-mcp` | The MCP tools, plan store, idempotency, result envelopes, logging | Write anything but MCP messages to stdout |
| `kicad-ai-plugin` | Runs when the user presses the toolbar button; registers the editor | Serve requests; stay running |
| `mech-model` | The board as a neutral mechanical model (outline, holes, keep-outs, connectors, heights), millimetres, versioned | Depend on KiCad or any other crate here |

## Sessions

| Provider | KiCad | Opened with | What it works on | Edits via |
|---|---|---|---|---|
| `headless` | 11 | `session_open` (a file, or `create: true`) | A private `kicad-cli api-server` the MCP process starts and owns | The API, in two commits |
| `gui` | 11 | The user presses **KiCad AI: connect**, then `session_open` with `provider: gui` | The user's open Schematic Editor | The API, in two commits; each is one undo step in the editor |
| `file` | 10 or 11 | `session_open` with `provider: file` | The `.kicad_sch` file, when no editor has it open | Text edits, verified in a copy first |

One provider works on a document at a time. A file that an editor has open (its `~name.kicad_sch.lck` lock file) is never edited through the headless or file provider.

### How the editor registration works

There is no protocol between the MCP server and the plugin. KiCad only passes its API socket and token to a plugin it launches, so the plugin writes them down and the MCP server picks them up.

```mermaid
sequenceDiagram
    actor User
    participant KiCad as KiCad 11 editor
    participant Plugin as kicad-ai-plugin
    participant Registry as instance registry (files)
    participant MCP as kicad-ai-mcp

    User->>KiCad: presses "KiCad AI: connect"
    KiCad->>Plugin: runs it (socket path and token in its environment)
    Plugin->>KiCad: GetVersion, GetOpenDocuments
    Plugin->>Registry: writes socket, token, version, open projects
    Plugin-->>User: "connected" dialog, then exits
    MCP->>Registry: session_open (provider gui) reads the records
    MCP->>KiCad: connects to the socket, pins the token
    Note over MCP,KiCad: records of editors that no longer answer are removed
```

## Planning and applying a change

An assistant describes **what** the circuit is (parts and which pins share a net). The tools decide **where** things go, show the plan, and only change the design after the user confirms.

```mermaid
flowchart LR
    SPEC["Circuit spec<br/>parts + nets"] --> VAL["Validate<br/>ids, pins, limits"]
    VAL --> LIB["Library check<br/>symbols exist, pins exist"]
    LIB --> ROLES["Roles<br/>power / ground / signal nets<br/>main / shunt / attached parts"]
    ROLES --> LAYOUT["Layout<br/>signal flow, power symbols,<br/>wires, hub layout for ICs"]
    LAYOUT --> READ["Readability checks<br/>shorts, overlaps,<br/>wires through parts"]
    READ --> PLAN["Operation plan<br/>shown to the user"]
```

Applying differs by provider, but both end in the same check: KiCad's own netlist must show exactly the planned nets.

```mermaid
sequenceDiagram
    participant Agent as AI assistant
    participant MCP as kicad-ai-mcp
    participant S as Session (API)
    participant K as KiCad (headless or editor)

    Agent->>MCP: sch_apply_plan (confirm: true, idempotency key)
    MCP->>S: apply_plan
    S->>K: commit 1: place symbols
    S->>K: commit 2: values, wires, labels, junctions
    S->>K: read the netlist back
    K-->>S: nets
    S-->>MCP: verified, or a mismatch report
    MCP-->>Agent: result with provenance
```

```mermaid
sequenceDiagram
    participant Agent as AI assistant
    participant MCP as kicad-ai-mcp
    participant F as FileSession
    participant CLI as kicad-cli
    participant File as schematic file

    Agent->>MCP: sch_apply_plan (confirm: true, idempotency key)
    MCP->>F: apply_plan
    F->>File: still the version the plan was made for? no editor lock file?
    F->>File: write a verification copy next to it
    F->>CLI: export the copy's netlist
    CLI-->>F: nets
    alt exactly the planned nets
        F->>File: unchanged since? then keep a backup and replace the file in one step
        F-->>MCP: verified
    else anything else (crash, hang, wrong nets, file changed)
        F->>File: delete the copy, change nothing
        F-->>MCP: error, nothing was changed
    end
```

## Tidying an existing schematic

The same engine that lays out a new circuit can lay out an existing one. The circuit is read back from the sheet (the parts, and the nets KiCad reports), laid out again, and the difference becomes a plan of **moves** (each part keeps its identity, values, footprint, and fields), **removals** (the old wires, labels, junctions, and net-naming power symbols), and **additions** (the new drawing). One plan store and one apply tool serve both new circuits and tidies.

```mermaid
flowchart LR
    SHEET["The sheet<br/>parts, wires, labels,<br/>junctions, notes"] --> CHECK{"Anything tidying<br/>cannot redraw?<br/>buses, global labels,<br/>sheets"}
    CHECK -->|yes| REFUSE["Refused, nothing changed<br/>the reason is reported"]
    CHECK -->|no| SPEC["Circuit spec<br/>parts + KiCad's nets"]
    NETS["Nets<br/>(power symbols and flags<br/>attached from the drawing)"] --> SPEC
    SPEC --> LAYOUT["Layout engine<br/>(same as for new circuits)<br/>keeps clear of text notes"]
    LAYOUT --> DIFF["Plan<br/>moves, removals, additions<br/>identical items cancel out"]
    DIFF --> REVIEW["User reviews it<br/>before and after readability"]
    REVIEW --> APPLY["sch_apply_plan<br/>nets must be identical,<br/>ERC no worse"]
```

### Placing parts by hand, then reconnecting

Moving parts and drawing the connections are separate steps, so an assistant can place everything where it belongs and wire once. `sch_arrange_plan` changes only the named parts (wires stay and break); the server remembers the nets KiCad reported just before the first such change; `sch_reconnect_plan` then removes the old wiring and draws it again around the parts where they are, with a router that never crosses a part or touches another net (and falls back to labels). The same router draws the wires when `sch_tidy_plan` is given layout hints.

**Sheets and single wires (Phase 27).** The schematic tools take a `sheet`. The server then plans on a view of that sheet: its design, the nets under their names on it, and the references used elsewhere; the expected nets are turned back into the names of the whole project before the plan is applied and read back. `sch_wire_plan` (`kicad_domain::wiring`) draws only the wires asked for. It works out which connected pieces of the drawing each wire would join, refuses to join two named nets unless both are named in `join`, and expects exactly the nets that follow.

```mermaid
flowchart LR
    DESCRIBE["sch_describe_layout<br/>positions, bodies, pins, nets"] --> ARRANGE["sch_arrange_plan<br/>move, turn, mirror, delete<br/>(wires stay and break)"]
    ARRANGE -->|"apply: nets remembered<br/>from just before"| BROKEN["Parts in place,<br/>connections broken"]
    BROKEN --> RECONNECT["sch_reconnect_plan<br/>router: stubs, power symbols,<br/>wires around parts, labels as fallback"]
    RECONNECT --> VERIFY["sch_apply_plan<br/>nets must match the remembered circuit"]
    HINTS["sch_tidy_plan hints<br/>keep, place, near"] --> ROUTER["Layout engine places the rest,<br/>router draws the wires"]
    ROUTER --> VERIFY
```

### Text, labels, and drawings (Phase 9)

KiCad decides where a part's reference and value text lands, and its API cannot report how far text extends (`GetBoundingBox` is not handled for schematics). The server therefore reads where the text is (position, angle, size, justification), estimates the area it covers, and checks it against other text, wires, and other parts' bodies. `sch_declutter_plan` moves the text that runs into something; the label, drawing, and item planners are ordinary plans, so they use the same confirm, apply, and verify flow. After applying, every position, turn, and text move is read back and compared with the plan.

```mermaid
flowchart LR
    READ["Read the sheet<br/>parts + field text, labels,<br/>notes, drawings (file or API)"] --> BOXES["Text boxes<br/>estimated from string, size,<br/>angle, justification"]
    BOXES --> CHECK["TEXT_OVERLAP<br/>in sch_review and plans"]
    BOXES --> DECLUTTER["sch_declutter_plan<br/>move field text, turn labels,<br/>hide PWR_FLAG text"]
    READ --> LABELS["sch_label_plan<br/>add, rename, turn, delete<br/>refuses a second name or a join"]
    READ --> DRAW["sch_draw_plan<br/>shapes, notes, titled box"]
    READ --> ITEMS["sch_edit_items_plan<br/>delete or move by id"]
    DECLUTTER --> APPLY["sch_apply_plan"]
    LABELS --> APPLY
    DRAW --> APPLY
    ITEMS --> APPLY
    APPLY --> VERIFY["Nets checked against KiCad,<br/>positions and text read back"]
```

### Parts, footprints, and BOM (Phase 10)

The server reads every field of every part (standard and custom) and the do-not-populate and exclude flags, from the API or the file. The BOM is built from that; footprints are read from the library files on disk. Part data that does not exist yet (manufacturer, part numbers) comes from outside: the review hands the assistant a list of lookups, `parts_lookup` (`kicad-domain::parts`) turns each into the calls to make on the pcbparts MCP, which is a separate server the installer offers to add, and the answers are written back as hidden fields by an ordinary plan. The server itself makes no network call. A `PartsSource` says where answers come from, so a source built into the server can take over the same tool without a change for the assistant.

```mermaid
flowchart LR
    SHEET["The sheet<br/>all fields, DNP and<br/>exclude flags"] --> BOM["bom_get<br/>grouped lines"]
    SHEET --> REVIEW["bom_review<br/>what is missing,<br/>lookups to do"]
    LIBS["Footprint libraries<br/>install + project<br/>(.kicad_mod files)"] --> FP["fp_search, fp_get<br/>sch_footprint_plan<br/>pads vs pins, package"]
    REVIEW -->|"lookup list"| PL["parts_lookup (stub)<br/>calls to make, fields<br/>to record; no network"]
    PL -->|"source: pcbparts MCP<br/>(later: built in)"| ASSISTANT["Assistant calls the<br/>pcbparts MCP<br/>(outside the server)"]
    ASSISTANT -->|"part numbers"| FIELDS["sch_set_fields_plan<br/>hidden fields, flags"]
    FP --> APPLY["sch_apply_plan<br/>nets unchanged,<br/>every field read back"]
    FIELDS --> APPLY
    APPLY --> EXPORT["bom_export<br/>CSV via kicad-cli<br/>generic or JLCPCB"]
```

### Boards (Phases 11 to 13)

A board is a second kind of session, with its own tools (`pcb_*`) and its own model. One board model (footprints with placed pads, tracks, vias, zones, outline, nets) is filled from a live KiCad (the headless server or the PCB editor, through the API) or from the `.kicad_pcb` file (KiCad 10 or 11). DRC and the 3D render run through `kicad-cli` on a snapshot of the live board. The review compares the board with the schematic next to it. Updating the board uses KiCad's own netlist import: a dry run is the plan, and applying it is read back and compared with the netlist.

Board edits (Phase 12: outline, mounting holes, moves) are planned in `kicad-domain::board_edit` from the board model: the plan lists the operations and the board it should leave, measured (overlaps, parts outside the outline) before and after. `pcb_apply_plan` applies a plan in one API commit (dropped on any failure, so nothing stays half done) and `verify_edit` compares the board read back with the plan, down to every pad's place and net. Because KiCad moves only a footprint's anchor when its position changes, the session turns and shifts every item inside the footprint itself (`kicad-session::board::edit`). The placement engine (`kicad-domain::placement`) produces the same kind of plan: a constructive pass and a deterministic improvement loop over one cost (wire length, overlaps, outline, decoupling, connector edges, hints), with blocks taken from rectangles drawn on the schematic. Routing (`kicad-domain::routing`) checks each planned track and via against every other net's copper (pads by their turned copper box and layers, tracks, vias, holes) and the board edge, with clearances and sizes read from the board's net classes and minimums (`BoardSession::routing_rules`); applying a route plan runs DRC before and after. Copper pours (`kicad-domain::zones`) are created in the same commit with every setting given, refilled right after it (a refill inside the commit does not see the new zone), and judged by DRC the same way. The optional autorouter (`kicad-cli-runner::freerouting`) runs Freerouting headless in its own process on a DSN exported by `kicad-cli` from a snapshot of the live board (KiCad's own export job reads the file on disk); `pcb_apply_plan` imports the session through the API and checks that no part moved and DRC is no worse.

Every board change is recorded before it is applied (`BoardSession::snapshot`: footprints, tracks, vias, zones, drawings as KiCad sends them). The KiCad API has no undo, so a change that fails its read-back or makes DRC worse is put back by a change of its own (`restore`: delete what was added, recreate what was removed, flip and re-send what moved), and the board is read again to confirm it is as it was.

```mermaid
flowchart LR
    LIVE["Live board<br/>headless server or<br/>PCB editor (API)"] --> MODEL["Board model<br/>footprints + pads,<br/>tracks, vias, zones, outline"]
    FILE[".kicad_pcb file<br/>KiCad 10 or 11<br/>(kicad-sexpr)"] --> MODEL
    MODEL --> READ["pcb_info, pcb_list_*,<br/>pcb_get_footprint"]
    MODEL --> REVIEW["pcb_review<br/>overlaps, outline, edge and<br/>decoupling rules, vs schematic"]
    LIVE -->|"snapshot"| CLI["kicad-cli<br/>pcb drc, pcb render"]
    FILE --> CLI
    CLI --> REVIEW
    SCH["Schematic file<br/>next to the board"] -->|"netlist export"| PLAN["pcb_update_from_schematic_plan<br/>ImportNetlist dry run"]
    PLAN --> APPLY["pcb_apply_plan<br/>real import, read back,<br/>every pad net checked"]
    APPLY --> LIVE
    MODEL --> EDIT["pcb_outline_plan, pcb_move_plan,<br/>pcb_footprint_attrs_plan,<br/>pcb_footprint_edit_plan<br/>(footprint_edit.rs),<br/>pcb_footprint_update_plan<br/>(footprint_update.rs),<br/>pcb_silk_plan, pcb_silk_tidy_plan<br/>(silkscreen.rs),<br/>pcb_stitch_plan (stitching.rs),<br/>pcb_connectivity (pockets.rs,<br/>spokes.rs),<br/>pcb_impedance (impedance.rs),<br/>pcb_diff_pairs, pcb_diff_pair_plan,<br/>pcb_length_match_plan (diff_pairs.rs),<br/>pcb_track_edit_plan<br/>pcb_rules_plan (rules.rs)<br/>board_edit: operations +<br/>expected board, measured"]
    MODEL --> PLACE["pcb_place_plan<br/>placement: constructive pass,<br/>improvement loop, one cost"]
    SCH -->|"boxes drawn<br/>around parts"| PLACE
    PLACE -->|"move plan"| APPLYE
    MODEL --> ROUTE["pcb_route_plan<br/>routing: paths, clearance<br/>vs other nets and edge"]
    RULES["Net classes and minimums<br/>(GetNetClassForNets,<br/>GetBoardDesignRules)"] --> ROUTE
    ROUTE -->|"tracks + vias"| APPLYE
    MODEL --> ZONE["pcb_zone_plan<br/>zones: net, layers, area,<br/>clearance, thermals<br/>pcb_zone_edit_plan<br/>(zone_edit.rs)"]
    RULES --> ZONE
    ZONE -->|"zones; refill after<br/>the commit"| APPLYE
    LIVE -->|"snapshot"| DSN["kicad-cli pcb export<br/>specctra"]
    DSN -->|"nets to route, rip-up:<br/>text edits (dsn.rs)"| FR["Freerouting (optional,<br/>own process tree, no network)"]
    FR -->|"session (.ses)"| AUTO["pcb_autoroute_plan<br/>summary per net,<br/>what really changes"]
    AUTO -->|"ImportSpecctraSession"| LIVE
    APPLYE -->|"every plan but a move"| DRCBA["DRC before and after<br/>unrouted count, no new errors"]
    DRCBA -->|"problems"| ROLL["Rollback<br/>snapshot restored,<br/>board read again"]
    EDIT --> APPLYE["pcb_apply_plan<br/>one commit: shapes, holes,<br/>flips, footprints moved<br/>with every item"]
    APPLYE --> LIVE
    APPLYE -->|"read back"| VERIFY["verify_edit<br/>outline, places, turns,<br/>sides, locks, pads, nets"]
```

### Working on a board you do not own alone (Phase 14)

An editor, another program, or a version control checkout can change the files while a session is open, and a plan can delete things. Four pieces keep that safe, each reached by a tool, so no project file is edited by hand.

- **Freshness.** Every session keeps the modified time and size of its file as it last read or saved it (`kicad-session::freshness`). `pcb_info` and `session_status` report `unsaved_changes` (the editor's own flag for a live session), `file_changed_on_disk`, and `read_only`. `pcb_reload` and `session_reload` read the file again (`RevertDocument` for a live session, which does read a file changed on disk; the file provider reads it at every call), and refuse while there are unsaved changes unless told to drop them, listing what would be lost.
- **Checkpoints.** `checkpoint_create` copies the project's `.kicad_pcb`, `.kicad_sch`, and `.kicad_pro` (a live session's open documents are saved to a copy first) into `.thingsvu/checkpoints/<time>/` with a manifest of hashes. `checkpoint_diff` compares two of them, or one with the project now, in terms of parts, nets, tracks, zones, and rules (`kicad-domain::changes`), and `checkpoint_restore` writes them back through temporary files, after taking a checkpoint of the present, and reloads the sessions on the project. `pcb_apply_plan` can take one itself (`checkpoint`).
- **Track and rule edits.** `pcb_track_edit_plan` (`kicad-domain::track_edit`) selects copper by net, layer, area, or id and deletes it, widens it, or locks it; locked copper is skipped and listed. `pcb_rules_plan` (`kicad-domain::rules`) changes net classes, assignments, and minimums through the API in a live session and through the `.kicad_pro` JSON, checked with `kicad-cli` DRC, in a file session. Both go through `pcb_apply_plan`, so they are read back and rolled back like any board change (the rollback also puts back tracks that were changed in place).
- **The viewer (off by default).** With `--viewer`, `viewer.rs` shows applied changes in a running Tamra; the contract is `docs/bridge.md` in the Tamra repository. `call_tool` leaves a note after each tool that changes, saves, or lets go of a document, in a queue that never makes it wait. A task of its own then copies the document with `save_copy` and posts it whole to the viewers that show the project, over loopback. It copies only while no such tool runs, and again if one started meanwhile, so no half-applied change is shown. A copy does hold the session's KiCad connection, so a call that arrives during one waits for that one request. Sub-sheets with unsaved changes are not in KiCad's copy and show once saved.
- **Autorouting under control.** `pcb_autoroute_plan` edits the Specctra file as text (`kicad-sexpr::dsn`): a net given no pins is left alone, and with `keep_existing: false` the unlocked tracks of the routed nets are taken out of the wiring. Freerouting is given the time limit (`router.job_timeout`), stops there, and writes what it has; the plan is then `partial` and lists the connections left, worked out from the session (`kicad_domain::pockets`). A router that has not ended 45 s later is killed with every process it started (`kicad-cli-runner`).
- **Rerouting an area (Phase 28).** With `area` the router gets the whole board with the space outside the rectangle closed by keepouts (`dsn::with_only_area`), and only the nets that reach into it have pins. It runs first with the tracks there kept, and again with the unlocked ones inside taken out if something stays open; the run that leaves fewer connections open is planned, and none if neither beats the board as it is. The session is not imported: `kicad_domain::area_route` takes what is new in it and makes it an edit of the tracks and vias inside, so everything outside keeps its id. The apply compares the outside with the board before, and the open connections DRC counts must go down.

```mermaid
flowchart LR
    SESSION["Board or schematic<br/>session"] --> FRESH["Freshness stamp<br/>file time + size,<br/>unsaved flag"]
    FRESH -->|"file_changed_on_disk"| RELOAD["pcb_reload, session_reload<br/>RevertDocument or reread;<br/>unsaved work listed first"]
    SESSION --> CKPT["checkpoint_create<br/>.thingsvu/checkpoints/<br/>files + hashes"]
    CKPT --> CDIFF["checkpoint_diff<br/>parts, nets, tracks,<br/>zones, rules"]
    CKPT --> CREST["checkpoint_restore<br/>checkpoint of now first,<br/>then write and reload"]
    CREST --> RELOAD
    PLAN["pcb_track_edit_plan<br/>pcb_rules_plan"] -->|"pcb_apply_plan<br/>checkpoint: label"| CKPT
    PLAN --> SESSION
```

### Finishing a board (Phase 15)

The Phase 15 tools reuse the board edit path (a plan of `BoardOp`s, one commit, read back, DRC before and after, rolled back if it gets worse) and add three things KiCad has to measure, which the planners in `kicad-domain` take as plain data:

- **Text as drawn.** `BoardSession::measure_texts` sends every footprint field and board text to `GetTextAsShapes` in one call and keeps the box of the strokes (`GetTextExtents` gives a box half again as tall). `silkscreen.rs` finds text off the board, on pads, over other parts, or over other text, plans the tidy (moves as 15.2's `EditText`), and plans board text (`AddText`, `RemoveText`).
- **The filled copper.** `BoardSession::zone_fills` reads each pour's filled pieces per layer. `zones::fill_report` turns them into pieces and islands after every refill, `stitching.rs` places vias only where a pour is filled on both outer layers (checked against other copper by the router's own `ViaChecker`), and `pockets.rs` groups a net's pads, tracks, vias, and pour pieces into the pockets `pcb_connectivity` reports.
- **The library copy.** `footprint_update.rs` compares a footprint's pads with its library entry (or another one) by number, and the session sends the footprint back with the library's definition placed where it is, keeping its id, fields, attributes, and pad nets (a back-side footprint is flipped to the front for the update and back in a second commit).

```mermaid
flowchart LR
    LIVE["Live board<br/>(API)"] -->|"GetTextAsShapes"| INK["Text ink<br/>measure_texts"]
    LIVE -->|"Zone.filled_polygons"| FILLS["Pour pieces<br/>zone_fills"]
    LIVE -->|"GetItemsFromLibrary"| LIB["Library definition"]
    INK --> SILK["silkscreen.rs<br/>findings, tidy,<br/>board text"]
    FILLS --> ISL["zones::fill_report<br/>pieces, islands"]
    FILLS --> STITCH["stitching.rs<br/>grid or edge row,<br/>ViaChecker"]
    FILLS --> POCK["pockets.rs<br/>pcb_connectivity"]
    LIB --> FPU["footprint_update.rs<br/>pads compared,<br/>nets kept"]
    SILK --> APPLY["pcb_apply_plan<br/>one commit, refill,<br/>read back, DRC"]
    STITCH --> APPLY
    FPU --> APPLY
    APPLY -->|"refilled"| ISL
    APPLY --> LIVE
    LIVE -->|"snapshot"| CLI["kicad-cli<br/>render (isometric, zoom),<br/>sch png (cropped),<br/>ipc2581, odb, ipcd356"]
```

### Signal integrity and layout checks (Phase 16)

Phase 16 adds numbers the board's geometry and stackup give, each from a closed-form formula that says it is an estimate:

- **The stackup** (`kicad_domain::impedance::Stackup`) comes from `GetBoardStackup` in a live session and from `(setup (stackup …))` in the file (`kicad_sexpr::stackup`). Each copper layer is a microstrip (an outer layer over its nearest copper) or a stripline (between two), and `pcb_impedance` gives impedances, the widths for a target, and net class checks.
- **Layout checks** (`kicad_domain::layout_checks`) run in `pcb_review` on the pours' fill (now with holes): signals over gaps in the pour next to them, unstitched squares and layer changes with no return via, and tracks too narrow for a given current (IPC-2221, with the stackup's copper).
- **Differential pairs** (`kicad_domain::diff_pairs`) are measured from the tracks; a pair is routed as two offsets of one centre line, and a meander lengthens the shorter side. Both plans go through the router's clearance check (`routing::plan_routes`) and `pcb_apply_plan`. KiCad's Specctra export has no pair information, so Freerouting routes around pairs drawn this way.

```mermaid
flowchart LR
    LIVE["Live board (API)"] -->|"GetBoardStackup"| STACK["Stackup<br/>copper, dielectrics, εr"]
    FILE[".kicad_pcb<br/>(setup (stackup))"] --> STACK
    STACK --> IMP["impedance.rs<br/>microstrip, stripline,<br/>coupled pairs"]
    IMP --> PIMP["pcb_impedance<br/>widths, class checks"]
    LIVE -->|"zone_fills<br/>(pieces + holes)"| LC["layout_checks.rs<br/>return path, stitching,<br/>current (IPC-2221)"]
    STACK --> LC
    LC --> REVIEW["pcb_review"]
    MODEL["Board model<br/>tracks, vias, pads"] --> DP["diff_pairs.rs<br/>measure, pair paths,<br/>meander"]
    IMP -->|"delay"| DP
    DP --> PDP["pcb_diff_pairs"]
    DP --> PLAN["pcb_diff_pair_plan<br/>pcb_length_match_plan"]
    PLAN -->|"routing::plan_routes<br/>clearance"| APPLY["pcb_apply_plan<br/>DRC before and after"]
```

**Through series parts (Phase 28).** `diff_pairs::sections` follows both sides through the parts named in `through`, so the nets after them come from the pads and not from names. Between its first and last waypoint a section runs coupled, and each pad gets its own lead to the end of that run (straight, dogleg, or L, whichever keeps its clearance), which may pass between the pads of the other side's part. Lengths are summed over all sections and the way across each part; one meander on the shorter side makes up the difference (`lengthened` tries the longest runs at several places and heights).

### Hierarchical schematics (Phase 17)

A project is a tree of sheet instances over sheet files (`kicad_domain::hierarchy::SheetTree`); one file can be used by several instances, each with its own references.

- **Reading.** Live, every read names its sheet: without a sheet path KiCad answers with the symbols of every instance at once, so `design`, `list_symbols`, and `symbol_pins` take an instance (the root by default), and the netlist's pins are resolved per instance. From files, `kicad_sexpr::hierarchy::load` reads the root and every sheet it names, and takes each symbol's reference from its instance record. Both give the same tree, references, and netlist on KiCad's demos.
- **Planning on a sheet.** A plan carries its `target_sheet`. Labels are planned on a view of the nets from that sheet (`sheet_view`), and `scope_plan` turns the expected nets back into KiCad's names: scoped by sheet path, repeated in every instance of a shared file, joined across the project by a global label, or through the sheet pin by a hierarchical one. Circuits on a sub-sheet (`finish_circuit_plan`) get their ports as labels.
- **Sheet symbols** (`kicad_domain::sheet_edit`) are added, given pins, synced from the labels inside, moved, renamed, removed, and connected. KiCad does not load a sheet symbol made over the API until the document is saved and reloaded, so a live plan that adds one does that (headless only).
- **References** (`kicad_domain::annotate`): repeated or unannotated references get new ones, by the page times 100 by default; live, each instance's symbols are updated with that instance's sheet path; in files, each symbol's instance record.
- **Files.** The file provider stages the whole project with every changed, new, and deleted file, checks it with `kicad-cli`, and only then writes them all. Copies made for ERC and exports include every sheet (KiCad's own copy of a live document holds only the root, so the sub-sheets come from disk).
- **Board.** The update from the schematic matches footprints by symbol path, so each instance has its footprints and a re-annotation renames them.

```mermaid
flowchart LR
    LIVE["Live KiCad<br/>GetSchematicHierarchy,<br/>GetItems per sheet path"] --> TREE["SheetTree<br/>instances, paths,<br/>per-instance references"]
    FILES[".kicad_sch files<br/>hierarchy::load"] --> TREE
    TREE --> READ["sch_hierarchy,<br/>sheet on read tools,<br/>BOM over every sheet"]
    TREE --> PLANS["sch_label_plan (kinds),<br/>sch_sheet_plan,<br/>sch_plan_changes on a sheet,<br/>sch_annotate_plan"]
    PLANS -->|"scope_plan:<br/>names and instances"| APPLY["sch_apply_plan<br/>live: sheet path in each request,<br/>save + reload for new sheets<br/>file: stage all files, check, write"]
    APPLY --> CHECK["read back: netlist,<br/>sheets, references"]
    TREE --> BOARD["pcb_update_from_schematic_plan<br/>match by symbol path"]
```

### Parts into the project library (Phase 18)

A part that KiCad's libraries lack comes into the project's own library, `libraries/thingsvu.*`, registered in the project's library tables. The server downloads nothing (W1, X2): the symbol and footprint text come from the pcbparts MCP through the assistant, or from files.

- **Planning** (`kicad_session::library_import::plan_import`): each text goes through `kicad-cli sym upgrade` and `fp upgrade`, so any KiCad format works; `kicad_sexpr::library` renames the symbol (and its units) by the part number, sets its fields, renames the footprint, and points it at its 3D model; `kicad_domain::library_import::check_part` checks pins against pads, the footprint's layers, and its pads.
- **3D models**: a saved file is copied in, a KiCad library footprint's model is referenced, or a VRML box of the courtyard and the part's height is written and marked as a placeholder (`pcb_review` reports it on the board).
- **Applying**: every file is written beside its target and moved in together, replaced files kept; the parts are read back from the library. A running headless KiCad does not see a new library (18.0), so a headless session on the project restarts its server in place (`Session::restart`); an editor user reloads the libraries.

```mermaid
flowchart LR
    PP["pcbparts MCP<br/>cse_get_kicad<br/>(through the assistant)"] --> PLAN["lib_import_plan"]
    FILES["saved .kicad_sym, .kicad_mod,<br/>.step / .wrl"] --> PLAN
    PLAN -->|"kicad-cli sym/fp upgrade"| PREP["library.rs<br/>rename, fields,<br/>model path"]
    PREP --> CHECK["check_part<br/>pins vs pads, layers,<br/>pad sizes"]
    CHECK --> APPLY["lib_apply_plan<br/>write all, back up,<br/>read back"]
    APPLY --> LIB["libraries/thingsvu.kicad_sym<br/>thingsvu.pretty, thingsvu.3dshapes<br/>sym-lib-table, fp-lib-table"]
    APPLY -->|"restart"| HEAD["headless session"]
    LIB --> USE["sch_plan_changes thingsvu:MPN,<br/>board update, BOM"]
```

### Manufacturing outputs (Phase 13)

`pcb_export` and `pcb_fab_package` work on one snapshot of the board (the live board saved as a copy, or the file itself), so the checks, the outputs, and their read-back all see the same board. What the board model leaves out (the `Edge.Cuts` shapes, silkscreen extents, drilled holes, rule areas, footprint attributes, fields, and 3D models, the board thickness) is read from that copy by `kicad-sexpr::fab`. The checks (`kicad-domain::fab`) come first; a failed one stops the export unless the user accepts it, and the acceptance is written to the checks report. The outputs are made by `kicad-cli` into a scratch folder, read back (the Gerber job file for the layer count and outline, `kicad-cli gerber info --strict` for every Gerber and drill file, the drill hits against the board's holes, the placement rows against the parts, the zips reopened) and only then copied into the project. `pcb_mechanical_info` turns the same facts into the neutral `mech-model`, which has no KiCad types, for the enclosure tools to come.

```mermaid
flowchart LR
    BOARD["Board session<br/>live or file"] -->|"snapshot"| COPY[".kicad_pcb copy"]
    COPY --> FACTS["kicad-sexpr::fab<br/>edges, silkscreen, holes,<br/>rule areas, attributes"]
    COPY -->|"kicad-cli pcb drc"| DRC["DRC summary"]
    SCH["Schematic file"] -->|"BOM"| CHECKS
    FACTS --> CHECKS["Pre-export checks<br/>outline closed, DRC,<br/>BOM lines, silkscreen"]
    DRC --> CHECKS
    CHECKS -->|"a failure, not accepted"| STOP["Nothing written;<br/>failures returned"]
    CHECKS -->|"pass, or accepted"| OUT["kicad-cli pcb export<br/>gerbers, drill, pos, step,<br/>pdf, svg, ipc2581, odb,<br/>ipcd356; sch export bom"]
    OUT --> BACK["Read back<br/>job file, gerber info --strict,<br/>holes, parts, zips"]
    BACK -->|"all as expected"| PROJ[("fab folder<br/>files, zips,<br/>checks report")]
    FACTS --> MECH["kicad-domain::mechanical"]
    MECH --> MODEL["mech-model<br/>outline, holes, keep-outs,<br/>connectors, heights"]
```

How the three providers apply it:

| Provider | Applying | If it fails |
|---|---|---|
| `gui` | Two commits through the API (two undo steps); each part's text is moved with it, because the API leaves it behind | Before the first commit: nothing changed. After it: the error says how many times to press Ctrl+Z |
| `headless` | The same two commits; refuses to start with unsaved changes | The saved file is reloaded, undoing everything |
| `file` | The text edits go into a verified copy, which replaces the file in one step | The file is untouched |

### Board setup and long work (Phase 19)

**The stackup** (`pcb_stackup_plan`): `kicad_domain::stackup_edit` turns a preset or changes into the stackup wanted and the changes layer by layer. KiCad's API does not write a stackup (`UpdateBoardStackup` is unhandled, 19.0), so `kicad-session::board::stackup` changes the layer count over the API (`SetBoardEnabledLayers`), saves, writes `(setup (stackup …))` into the file (`kicad_sexpr::stackup::write_stackup`), reloads, and reads back (X6). A file session writes its file; the editor's board is refused. **Rules**: custom rules go through `SetCustomDesignRules` live and `kicad_sexpr::dru` (edits by rule name, every other byte kept) on a file; severities and predefined sizes through `SetBoardDesignRules` or `.kicad_pro`.

**Jobs** (`kicad-ai-mcp::jobs`): a long tool called with `background: true` runs itself in a task and returns a job; `job_wait` hands back the tool's own result. The autorouter takes a `RunControl` (a cancel signal and a line handler) down to the process, so progress comes from Freerouting's log and a cancel ends its process tree; a foreground call wires the same control to MCP progress notifications and `notifications/cancelled`.

```mermaid
flowchart LR
    CALL["pcb_autoroute_plan<br/>background: true"] --> JOB["jobs.rs<br/>one per board,<br/>state, progress, result"]
    FG["pcb_autoroute_plan<br/>(foreground)"] -->|"progress token,<br/>notifications/cancelled"| CTRL
    JOB --> CTRL["RunControl<br/>cancel + line handler"]
    CTRL --> FR["Freerouting<br/>route_with"]
    FR -->|"log lines"| PROG["router_progress<br/>pass N of M, unrouted"]
    PROG --> JOB
    PROG -->|"notifications/progress"| CLIENT["MCP client"]
    JOB --> TOOLS["job_status / job_wait /<br/>job_cancel"]
    CTRL -->|"cancel: end the<br/>process tree"| FR
```

### Routing by intent (Phase 20)

`kicad_domain::intent` holds what each net class needs and derives, from the stackup, a width per layer (IPC-2221 for power, the 16.2 formulas for impedance and pairs) with its formula, the class values, and custom rules named `thingsvu:<class>:…` (a width per layer as KiCad's single-layer condition, pair gap, skew, uncoupled length, length). `pcb_intent_plan` turns that into a rules plan, applied as any rules plan, and keeps the intent with what was derived in `.thingsvu/intent.json` (X1); comparing a fresh derivation with it shows what is stale. Routing by intent checks that every pair is routed and locked, leaves pairs and plane nets alone, and adds `(use_layer …)` to the DSN class of power and impedance classes so Freerouting keeps them where their widths hold. `pcb_review` measures the routing against the intent. The board snapshot that DRC and the router read now carries the live net classes and custom rules.

```mermaid
flowchart LR
    ASK["pcb_intent_plan<br/>power, impedance, diff_pair,<br/>length, plane"] --> DER["intent.rs derive<br/>width per layer + formula"]
    STK["stackup"] --> DER
    DER --> RULES["net classes, assignments,<br/>thingsvu: custom rules"]
    DER --> FILE[".thingsvu/intent.json<br/>intent + what was derived"]
    RULES --> BOARD["board (KiCad's DRC<br/>reads the rules)"]
    PAIR["pcb_diff_pair_plan<br/>locked"] --> BOARD
    BOARD --> AR["pcb_autoroute_plan by_intent<br/>pairs, planes left alone;<br/>use_layer per class"]
    AR --> BOARD
    BOARD --> REV["pcb_review<br/>INTENT_* findings"]
    FILE -->|"stale?"| REV
```

### Estimates (Phase 21)

`kicad_domain::estimates` turns a net into a resistor network: each track a resistor from its layer's copper, each via barrel one per pair of neighbouring layers (lengths from the stackup), joined where copper touches, split where a branch meets a track's side, with pads as ideal nodes. A rail's drop comes from a nodal solve with the source at 0 V and the loads drawing their currents (meshes included); each element's current gives its I²R and IPC-2221 rise; controlled nets get the impedance of each width they are routed in and the steps between connected tracks. `pcb_estimate` (estimate_tools.rs) reads the sources, loads, currents, and targets from the intent (or the call), and `pcb_review` adds an `estimates` block and its findings. Everything is read only and carries its method; pours are left for 21b.

```mermaid
flowchart LR
    BOARD["board: tracks, vias, pads"] --> NET["network()<br/>resistors and nodes"]
    STK["stackup: copper, z"] --> NET
    NET --> RAIL["rail()<br/>nodal solve:<br/>drop, current, I²R, rise"]
    NET --> Z["routed_impedance()<br/>Z per width, steps"]
    INT["intent.json<br/>amps, source, loads,<br/>Z targets"] --> RAIL
    INT --> Z
    CALL["pcb_estimate rails"] --> RAIL
    RAIL --> F["findings: DROP_TOO_HIGH,<br/>TRACK_HOT, IMPEDANCE_STEP"]
    Z --> F
    F --> OUT["pcb_estimate /<br/>pcb_review estimates"]
```

### Readiness, journal, safety, repairs, part identity (Phase 22)

Built on top of the reviews; the plan and its decisions (Y1 to Y6) are in [readiness-plan.md](readiness-plan.md).

| Piece | Crate and module | Fits in as |
|---|---|---|
| Finding registry and verdict (22.1) | `kicad-domain::findings` | Every code with its stage, weight, fix tool, and retry (a test reads every crate's source so it cannot drift); `assess` gives the verdict; a `readiness` block in `sch_review`, `bom_review`, `pcb_review`, and `pcb_fab_package`; `design_readiness` merges them; `readiness_accept` writes `.thingsvu/accepted.json` |
| Journal (22.2) | `kicad-session::journal` (the file), `readiness_tools.rs` (`after_tool`) | The server's `call_tool` remembers each plan as shown (`assumed`, `skipped`, a hash) and journals every apply, acceptance, and `record: true` review into `.thingsvu/journal.jsonl`; `journal_list` |
| Safety limits (22.3) | `kicad-domain::intent` (`high_voltage`, declarations), `kicad-domain::hazards` | IPC-2221 Table 6-1 spacing as `thingsvu:<class>:clearance` and `:creepage` rules; `HAZARD_UNDECLARED` and `BATTERY_UNPROTECTED` in `sch_review` and `pcb_review` |
| Repair plans (22.4) | `kicad-domain::repair`, `repair_tools.rs` | `sch_repair_plan`, `pcb_repair_plan`; applied through `sch_apply_plan` / `pcb_apply_plan`, each step planned again and applied in turn, then compared with the review after |
| Part identity and ratings (22.5) | `kicad-domain::identity`, `kicad-domain::ratings` | `thingsvu_source` / `thingsvu_check` written by `lib_apply_plan` (on the library symbol) and `sch_set_fields_plan` with `source`; `PART_UNVERIFIED`, `PART_CHANGED`, `RATING_LOW`, `RATING_EXCEEDED`, `RATING_UNKNOWN` in `bom_review` |

```mermaid
flowchart LR
    SR["sch_review<br/>+ ERC + hazards"] --> REG["findings.rs<br/>code: stage, weight,<br/>fix tool, retry"]
    BR["bom_review<br/>+ ratings + identity"] --> REG
    PR["pcb_review<br/>+ DRC + hazards"] --> REG
    ACC[".thingsvu/accepted.json"] --> VER
    REG --> VER["assess()<br/>ready / candidate /<br/>blocked / needs_input"]
    VER --> DR["design_readiness"]
    REG --> REP["repair.rs<br/>determined fixes"]
    REP --> RT["sch_ / pcb_repair_plan<br/>existing plans, applied in turn"]
    RT -->|"review again:<br/>fixed, remaining, new"| PR
    CT["call_tool<br/>after_tool()"] --> J[".thingsvu/journal.jsonl"]
    INT["intent: high_voltage,<br/>battery, low_voltage"] --> HZ["hazards.rs"]
    HZ --> SR
    HZ --> PR
    INT -->|"clearance, creepage"| DRC["KiCad DRC"]
```

## How Phases 17 to 22 fit together

All built; the plan, its decisions (X1 to X10), and its risks are in [design-depth-plan.md](design-depth-plan.md). The full estimates (21b: pours as resistor grids, part heat, via arrays, crosstalk, a SPICE or field-solver hand-off) are for later, planned on their own.

```mermaid
flowchart TB
    subgraph SCH["Schematic (Phase 17, built)"]
        TREE["hierarchy.rs<br/>sheet tree, instance paths,<br/>scoped net names"] --> SPLAN["sch_sheet_plan,<br/>multi-sheet sch_plan_changes,<br/>labels of every kind"]
    end
    subgraph LIB["Parts (Phase 18, built)"]
        PP["pcbparts MCP<br/>(through the assistant)"] --> IMP["lib_import_plan<br/>checks: pins vs pads,<br/>package, 3D box"]
        IMP --> PLIB["project library<br/>thingsvu.kicad_sym / .pretty /<br/>.3dshapes + lib tables"]
    end
    PLIB --> SPLAN
    SPLAN -->|"update by symbol path"| BOARD["Board"]
    subgraph SETUP["Board setup (Phase 19, built)"]
        STK["pcb_stackup_plan<br/>layers, dielectrics, copper"]
        RUL["pcb_rules_plan<br/>+ custom rules, severities"]
    end
    subgraph INTENT["Intent (Phase 20, built)"]
        INT["intent.rs<br/>power, impedance,<br/>diff pair, length, plane"] -->|"derives"| RUL
        STK -->|"εr, thickness"| INT
        INT -->|"order and widths"| AR["pcb_autoroute_plan by_intent<br/>(a job: wait, cancel)"]
    end
    RUL --> BOARD
    STK --> BOARD
    AR --> BOARD
    subgraph ESTS["Estimates (Phase 21, built)"]
        EST["estimates.rs<br/>resistance, drop,<br/>heat, routed Z0"]
    end
    BOARD --> EST
    INT -->|"sources, loads, targets"| EST
    EST --> REV["pcb_review / pcb_estimate"]
    subgraph READY["Readiness (Phase 22, built)"]
        VERD["findings.rs + hazards.rs<br/>+ ratings.rs + identity.rs<br/>verdict per stage"]
        REPAIR["repair plans<br/>re-checked"]
        JOUR["journal.jsonl<br/>every apply"]
    end
    REV --> VERD
    PLIB -->|"thingsvu_source,<br/>thingsvu_check"| VERD
    VERD --> REPAIR
    REPAIR -->|"existing plans"| BOARD
    BOARD -.->|"each apply"| JOUR
```

## Releases

```mermaid
flowchart LR
    BUMP["Version changed in Cargo.toml<br/>pushed to main"] --> CHECK{"Tag v#lt;version#gt;<br/>exists?"}
    CHECK -->|yes| STOP["nothing to do"]
    CHECK -->|no| TEST["tests + release build<br/>(Windows, Linux)"]
    TEST --> PKG["package.ps1<br/>zip, PCM zip, installer"]
    PKG --> SMOKE["installer smoke test<br/>in a sandbox"]
    SMOKE --> PUB["tag + GitHub release<br/>with files and SHA256SUMS"]
```

See [releasing.md](releasing.md).

## Changes from the original plan

The plan was written before any code existed. These are the places where building it led somewhere else.

| Plan | What was built | Why |
|---|---|---|
| A `KiCadBackend` trait with IPC, CLI, and file backends chosen per operation | `AnySession`, an enum over `Session` (API) and `FileSession`; the CLI is a helper both use | Only two real kinds of session exist; a trait added nothing, and each operation's backend is reported in the capability matrix anyway |
| A plugin that is a bridge with its own protocol (`kicad-ai-bridge/v1`) to the MCP server | A **registrar**: the plugin writes the editor's socket and token to a file and exits; the MCP server connects to KiCad directly | KiCad gives the plugin its connection details but the plugin does not need to stay alive to serve requests; this removes a protocol, a process, and a failure mode |
| A `DirectSocketProvider` to attach to a running KiCad 10 | Not built | KiCad 10's API answers almost nothing and only the first KiCad on Windows gets an endpoint; the lock file is a better guard against an open editor |
| A lossless syntax tree in `kicad-sexpr` | Source-position parser plus a writer that edits text in place | Nothing is re-printed, so everything a plan does not name is untouched by construction; Phase 8 added deleting items and changing a symbol's position and its fields' positions |
| Packaging as a PCM package and a PowerShell installer | A release zip with `install.ps1`, a PCM zip (experimental), and release automation driven by the Cargo version | PCM cannot install the MCP server, and the plugin alone is not useful; the installer sets up both |
| Layout was not in the plan | `kicad-domain::layout` and `::readability`, with golden circuits | Generated schematics that were correct but unreadable were not acceptable |
| Plan operations: place symbols, add wires and labels | Also power symbols, junctions, mirrored placement, and (Phase 8) moving and removing existing items | Needed for a schematic that reads like a person drew it, and for tidying one that exists |
