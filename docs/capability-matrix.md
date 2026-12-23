# Capability matrix

What each kind of session can do, and which backend serves it. This is what `session_status` reports in `capabilities` for a live session; the table is what has been observed and tested. Backends: **ipc** is KiCad's API, **kicad_cli** is `kicad-cli`, **project_file** is the schematic file itself.

| Capability | Headless (KiCad 11 / 10.99) | GUI (KiCad 11 editor, via the plugin) | File (KiCad 10 or 11, no KiCad running) |
|---|---|---|---|
| `session.status` | ipc | ipc | project_file |
| `session.open_documents` | ipc | ipc | project_file (the session's one file) |
| `session.document_lifecycle` | ipc: create, open, save, revert, close | unavailable: the editor owns the document | unavailable: no editor document |
| `session.commits` | ipc, when the document was opened by the session (always the case here) | ipc: each commit is one undo step, and an apply is two | unavailable: changes are verified in a copy, then the file is replaced in one step |
| `sch.read_hierarchy` | ipc (each sheet read with its sheet path) | ipc | project_file: the root and every sheet file it names (Phase 17) |
| Hierarchy edits (`sch_sheet_plan`, `sch_label_plan` kinds, `sch_plan_changes` with `sheet`, `sch_annotate_plan`) | ipc; a new sheet is followed by a save and a reload (KiCad does not load it otherwise) | ipc, except adding a sheet (refused: it would save and reload the user's document) | project_file: every changed, new, or deleted file staged, checked with kicad_cli, all or none |
| Project library imports (`lib_import_plan`, `lib_apply_plan`, `lib_check`) | project_file (library files and tables), kicad_cli (upgrade); the session restarts its KiCad to load the library | project_file; the user reloads the libraries in the editor | project_file |
| `sch.read_symbols` | ipc | ipc | project_file |
| `sch.netlist` | ipc | ipc | kicad_cli: the netlister omits power symbols and flags |
| `sch.place_symbol` | ipc | ipc | project_file: symbols from the file, the project's `sym-lib-table`, or the install's libraries |
| `sch.edit_items` | ipc | ipc | project_file |
| `sch.save` | ipc | ipc | project_file: every applied plan is written at once |
| `sch.erc` | kicad_cli, on a snapshot of the in-memory document | kicad_cli, on a snapshot | kicad_cli, on a copy of the file |
| `sch.render` | kicad_cli (PNG) | kicad_cli (PNG) | kicad_cli (PNG): needs a KiCad 11 / 10.99 install, because the 10.0 CLI cannot export PNG |
| `sch.export_netlist` | kicad_cli | kicad_cli | kicad_cli |

## Notes

- **A capability is probed, not assumed.** The API providers send a harmless request per command family when a session opens; an answer of "unhandled" or "unimplemented" turns the capability off, with the reason in `note`. The file provider's set is fixed by design, with the CLI-dependent entries turned off when no suitable `kicad-cli` is installed.
- **KiCad 10's API is not used.** KiCad 10.0.7 answers only version, open-document names, and commits; it has no schematic commands (docs/kicad-api-compatibility.md). A KiCad 10 user works through the file provider. There is no provider that attaches to a running KiCad 10 editor.
- **Which provider for which job:** the headless provider generates and checks designs without a GUI; the GUI provider co-edits the open editor with normal undo; the file provider needs no KiCad running and works with KiCad 10.
- **One provider per document.** A document open in an editor is never edited through the headless or file provider (lock-file check), and the GUI provider is the only one that edits it.
- **Version-specific `kicad-cli` differences** (PNG export, `sch diff`, `api-server`) are in docs/kicad-api-compatibility.md.

## Review, tidy, and field changes

These need no capability of their own: `parts_lookup` (read-only; it returns calls for the assistant to make on the pcbparts MCP), `sch_review`, `sch_describe_layout`, `sch_tidy_plan`, `sch_arrange_plan`, `sch_reconnect_plan`, `sch_wire_plan`, `sch_shift_plan`, `sch_pin_net_plan`, `sym_search`, `sym_get`, `sch_declutter_plan`, `sch_label_plan`, `sch_draw_plan`, `sch_edit_items_plan`, `bom_get`, `bom_review`, `sch_set_fields_plan`, and `sch_footprint_plan` read the sheet (`fp_search` and `fp_get` read library files and need no session) (`sch.read_symbols`, `sch.netlist`), and applying a tidy or `sch_set_field` needs `sch.place_symbol` and `sch.edit_items`.

| | Headless | GUI | File |
|---|---|---|---|
| Whole sheet read (wires, labels, junctions, notes) | ipc | ipc | project_file |
| Netlist used for a tidy | ipc (includes power symbols and flags) | ipc | kicad_cli, plus power symbols and flags attached from the drawing |
| Applying a tidy | Two commits; reloads the saved file if it fails, so unsaved changes must be saved first | Two commits (two undo steps); a failure after the first says how many undo steps to take | Verified copy, then atomic replace |
| Circuit plans with `no_connects` and `power_flags` (`sch_plan_changes`) | ipc; each flag read back | ipc; not yet tried in the editor | Verified copy; each flag read back from the file |
| Page and title block (`sch_page_plan`) | `SetPageSettings` and `SetTitleBlockInfo`, read back | same; not yet tried in the editor | `(paper …)` and `(title_block …)` rewritten in the text, loaded in `kicad-cli`, read back |
| A sub-sheet (`sheet`) tidied, arranged, wired, drawn on, shifted, or given a page (Phase 27) | ipc, through the sheet's path; save before `sch_render` or `sch_run_erc` | same; not yet tried in the editor | The sheet's file, checked in a copy of the whole project |
| Moving a whole drawing (`sch_shift_plan`) | Parts moved, the rest drawn again; refused with images, buses, or sheet symbols | same; not yet tried in the editor | Every coordinate in the sheet's file |
| Fields on parts of several sheets (`sch_set_fields_plan`) | One commit per sheet; if one fails, the others get their old text back | same; not yet tried in the editor | All files checked together, then all replaced |
| `sch_set_field` | One commit | One commit (one undo step) | Verified copy, then atomic replace |

## Board sessions (Phase 11)

Board sessions (`pcb_open`) are separate from schematic sessions. They have no probed capability set of their own yet: what each provider can do is fixed, as for the file provider.

| | Headless | GUI | File |
|---|---|---|---|
| Needs | KiCad 11 (or the 10.99 nightly) `kicad-cli` | KiCad 11 PCB editor with the plugin button pressed | any `kicad-cli` (KiCad 10 or 11) |
| Read the board (`pcb_info`, `pcb_list_*` including `pcb_list_drawings` and `detail: full` footprints, `pcb_get_footprint`, `pcb_rules`) | ipc | ipc | project_file (`kicad-sexpr`) |
| Differential pairs (`pcb_diff_pairs`; `pcb_diff_pair_plan`, also `through` series parts; `pcb_length_match_plan`) | ipc | ipc | project_file (measuring only) |
| Impedance (`pcb_impedance`) | ipc (stackup from KiCad) | ipc | project_file (stackup from the file; KiCad's default when it has none) |
| Copper pockets (`pcb_connectivity`) | ipc, pours counted | ipc, pours counted | project_file, pads, tracks, and vias only |
| DRC (`pcb_run_drc`) | kicad_cli on a snapshot | kicad_cli on a snapshot | kicad_cli on the file |
| Render (`pcb_render`: sides, isometric, perspective, turn, zoom) | kicad_cli (KiCad 11 only) | kicad_cli (KiCad 11 only) | kicad_cli (KiCad 11 only) |
| Exchange exports (`pcb_export` ipc2581, odb, netlist) | kicad_cli | kicad_cli | kicad_cli (KiCad 10 has the same commands) |
| Review (`pcb_review`) | ipc + kicad_cli | ipc + kicad_cli | project_file + kicad_cli |
| Update from the schematic (`pcb_update_from_schematic_plan`, `pcb_apply_plan`; `swap_footprints` replaces placed footprints the schematic names differently) | ipc (`ImportNetlist`, then the library update); flags the schematic does not give roll it back; the board stays unsaved until `pcb_save` | ipc; live in the editor | not available |
| Checkpoints (`checkpoint_create`, `checkpoint_list`, `checkpoint_diff`, `checkpoint_restore`) | project files copied; a live session's open documents saved to a copy first | refused to restore while the editor has the files open; create and diff work | project files copied |
| Reload and freshness (`pcb_reload`, `session_reload`, `file_changed_on_disk`) | `RevertDocument` and the file's time and size | the same; not yet tried in the editor | the file is read each time; `read_only` opens a locked file |
| Outline, moves, placement, footprint attributes, pad and text edits, footprints from the library, silkscreen, routing, pours (`pcb_outline_plan`, `pcb_move_plan`, `pcb_footprint_attrs_plan`, `pcb_footprint_edit_plan`, `pcb_footprint_update_plan`, `pcb_silk_plan`, `pcb_silk_tidy_plan`, `pcb_stitch_plan`, `pcb_place_plan`, `pcb_route_plan`, `pcb_track_edit_plan`, `pcb_rules_plan`, `pcb_zone_plan`, `pcb_zone_edit_plan`, `pcb_apply_plan`) | ipc, one commit; unsaved until `pcb_save` | ipc, one commit (one undo step); not yet tried live | not available (D3) |
| Rollback of a board change that fails its checks | ipc (snapshot and restore, one commit) | ipc (one more undo step) | not applicable |
| Autoroute (`pcb_autoroute_plan`, optional Freerouting; `nets`, `exclude_nets`, `keep_existing`, `area`) | kicad_cli export of a snapshot, the DSN edited as text, Freerouting (stops at the time limit and keeps its result; its process tree ended 45 s later), ipc import (with `area`: an ipc edit of the tracks inside it) | same; not yet tried live | not available |
| Manufacturing outputs (`pcb_export`, `pcb_fab_package`) | kicad_cli on a snapshot; read back with `kicad-cli gerber info` | same; not yet tried live | kicad_cli on the file (read-back of Gerbers needs a KiCad 11 `kicad-cli`; not yet tried on a KiCad 10 board) |
| Mechanical model (`pcb_mechanical_info`) | project_file (`kicad-sexpr`) on a snapshot | same | project_file |
| Save (`pcb_save`; `refill_zones`) | ipc | ipc; the refill not yet tried live | not applicable |
| New board (`pcb_open` `create: true`) | ipc (`CreateDocument`) | refused | refused |
| Thermal spokes per pad (`pcb_connectivity` `spokes: true`) | ipc (filled shapes) | same; not yet tried live | not available |


## Board setup and jobs (Phase 19)

| Capability | Headless | GUI | File |
|---|---|---|---|
| Stackup and layer count (`pcb_stackup_plan`) | ipc (`SetBoardEnabledLayers`), then project_file: saved, stackup written, reloaded (`UpdateBoardStackup` is unhandled); no unsaved changes | unavailable: the reload would drop the editor's work | project_file; the layer count cannot change |
| Layer types (`pcb_rules_plan` `layer_types`) | project_file: the saved board's layer lines, then `RevertDocument`; no unsaved changes | unavailable: the reload would drop the editor's work | project_file |
| Custom rules (`pcb_rules_plan` `custom_rules`) | ipc (`SetCustomDesignRules`; KiCad checks the condition) | ipc | project_file (`.kicad_dru`, checked by kicad_cli DRC on a copy) |
| Severities and predefined sizes | ipc (`SetBoardDesignRules`) | ipc | project_file (`.kicad_pro`) |
| Jobs (`background: true`, `job_status`, `job_wait`, `job_cancel`) | server | server | server |
| MCP progress and cancel (foreground `pcb_autoroute_plan`) | server | server | not applicable (needs a live board) |

## Intent (Phase 20)

| Capability | Headless | GUI | File |
|---|---|---|---|
| Intent (`pcb_intent_plan`, `pcb_intent`) | project_file (`.thingsvu/intent.json`) + ipc rules | same | project_file (`.thingsvu/intent.json`, `.kicad_pro`, `.kicad_dru`) |
| Routing by intent (`pcb_autoroute_plan` `by_intent`) | ipc + Freerouting | ipc + Freerouting | unavailable (needs a live board) |
| Checks by intent (`pcb_review`) | ipc board model | ipc | project_file |
| Parts from a vendor zip (`lib_import_plan` `zip_path`) | project_file | project_file | project_file |

## Estimates (Phase 21)

| Capability | Headless | GUI | File |
|---|---|---|---|
| Estimates (`pcb_estimate`, the `estimates` block of `pcb_review`) | ipc board model + stackup | ipc | project_file (board file and its stackup) |

Read only. Pours are not modelled in any session (21b).

## Readiness, journal, safety, repairs, part identity (Phase 22)

See [readiness-plan.md](readiness-plan.md). The verdict reports a check that could not run (the layout checks in a file session, ERC with no kicad-cli) as `not_run`, so such a design is at best a candidate.

| Capability | Headless | GUI | File |
|---|---|---|---|
| Readiness verdict (`design_readiness`, `readiness` blocks) | ipc + kicad-cli | ipc | project_file + kicad-cli |
| Journal (`.thingsvu/journal.jsonl`, `journal_list`) | project_file | project_file | project_file |
| Safety intent (`high_voltage` class, `battery` and `low_voltage` declarations) | ipc rules | ipc rules | project_file (`.kicad_dru`) |
| Repair plans (`sch_repair_plan`, `pcb_repair_plan`) | as the plans they use | as the plans they use | as the plans they use |
| Part identity and ratings | ipc fields | ipc fields | schematic file |
