---
name: kicad-design
description: Use when the user asks to design, edit, review, route, check, or prepare for manufacturing a KiCad schematic or PCB (.kicad_sch, .kicad_pcb, .kicad_pro) with the kicad-ai MCP tools from thingsvu-tools. Covers choosing a provider, the plan-then-apply workflow, checks, and fabrication outputs.
---

# KiCad design with thingsvu-tools

The `kicad-ai` MCP server (tools such as `session_status`, `sch_plan_changes`, `pcb_route_plan`) works on KiCad projects on the user's own machine. These rules keep the user in control of their design.

## Start every session the same way

1. Call `session_status`. It lists the KiCad installs, open sessions, which providers work, and whether the autorouter is set up. If the tools are missing or the server does not start, tell the user to run the thingsvu-tools installer (see "If the server is not installed" below).
2. Open the document with `session_open` (schematic) or `pcb_open` (board), with the provider that fits:
   - `gui`: the schematic or board open in the user's KiCad 11 editor, live, with undo. Needs the KiCad API turned on and the **KiCad AI: connect** toolbar button pressed in that editor.
   - `headless`: a private KiCad 11 in the background, working on the file.
   - `file`: edits the file itself (KiCad 10 or 11), each change verified with `kicad-cli` in a copy first. The file must not be open in an editor.
   If the user does not say, prefer `gui` when `session_status` shows a connected editor for that project, otherwise `file` for schematics and `headless` for boards.

## Plan, show, confirm, apply

Every change is a plan first. Tools ending in `_plan` change nothing.

1. Make the plan (for example `sch_plan_changes`, `sch_tidy_plan`, `pcb_place_plan`, `pcb_route_plan`, `pcb_zone_plan`, `pcb_zone_edit_plan`, `pcb_autoroute_plan`).
2. Show the user what it would do, in plain words: parts, nets, positions, what moves, the measured before and after, and any warnings the plan returned.
3. Wait for the user's explicit OK. Do not apply a plan the user has not seen and confirmed, and do not treat silence or an earlier OK for a different plan as consent.
4. Apply it with `sch_apply_plan` or `pcb_apply_plan`, then report what the read-back and checks said (ERC, DRC before and after, any difference). A failed check rolls the change back; say so plainly. When the user's OK covers saving too, pass `save: true` and `check: true`: one call then applies, saves, and lists only the violations that are new.

If an apply returns `STALE_PLAN`, the document changed since the plan was made: make a new plan and show it again. Never retry an apply in a loop.

## Which tool for which job

Change design files with these tools only. They keep ids, check every net against KiCad, and can be undone. Everything below works on a sub-sheet from the session on the root file: pass its path as `sheet` (`sch_hierarchy` lists them).

| Job | Tool |
|---|---|
| Lay out an untidy sheet again | `sch_tidy_plan`, then `sch_declutter_plan` |
| Move, turn, or delete parts you name, then wire them | `sch_arrange_plan`, then `sch_reconnect_plan` (wires the sheet by itself) or `sch_wire_plan` (the wires you name, by pin or coordinates) |
| Add one wire, junction, or power symbol; remove a duplicate one | `sch_wire_plan`; `sch_edit_items_plan` with ids from `sch_describe_layout` |
| Name nets, between sheets too | `sch_label_plan` (local, global, hierarchical) |
| Boxes around circuit blocks, dashed or coloured, with titles | `sch_draw_plan` (`style`, `color`) |
| Change the page size and keep the drawing on it | `sch_page_plan`, then `sch_shift_plan` with `centre: true` |
| Part numbers, values, footprints, and flags for the whole board | `sch_set_fields_plan` (parts of every sheet in one plan) |
| An imported symbol whose pins are all passive | `lib_import_plan` with `pin_types` |
| Exchange a placed footprint for another, or refresh it from the library | `pcb_footprint_update_plan` |
| A 3D model, a pad's hole or connection, one text on a footprint | `pcb_footprint_edit_plan` |
| Change a pour that is there; a pad's connection to it | `pcb_zone_edit_plan`; `pcb_zone_plan` |
| References that lie on pads or other parts | `pcb_silk_tidy_plan` |
| Layer types, net classes, minimums | `pcb_rules_plan` |

If an answer has a `next` field, it names the tool to go on with.

Edit a `.kicad_*` file with a script or by hand only when no tool can do the job. Then tell the user so first, make a `checkpoint_create`, keep the file closed in KiCad, run `session_reload` or `pcb_reload` and the checks afterwards, and say in your report which step had no tool, so that the gap can be fixed.

## Checking work

- Schematics: `sch_review`, `sch_run_erc`, `sch_get_netlist`, `sch_render` (a picture to show the user).
- Boards: `pcb_review`, `pcb_run_drc`, `pcb_connectivity`, `pcb_estimate` (voltage drop, track heat, impedance as routed).
- Whole design: `design_readiness` gives one verdict (ready, candidate, blocked, needs input) with the tool for each finding. `sch_repair_plan` and `pcb_repair_plan` fix only findings with one right answer; everything else goes to the user.
- Accept a warning with `readiness_accept` only when the user decides it is fine, and record their reason in their words.
- Nets that look like mains or batteries stop at "needs input" until the user says what they are. Do not guess voltages or currents for safety rules.

The verdict covers the tools' checks only. Say that a qualified engineer should review a design before it is manufactured.

## Parts and BOM

`bom_review` lists what is missing. `parts_lookup` turns those lines into calls for the separate pcbparts MCP (for example `jlc_search`), if the user has it; record answers with `sch_set_fields_plan`. Parts not in KiCad's libraries come in with `lib_import_plan` and `lib_apply_plan`.

## Manufacturing outputs

`pcb_fab_package` checks the board first (closed outline, DRC errors, unrouted connections, BOM lines, silkscreen) and writes nothing if a check fails, unless the user says to go ahead anyway. `pcb_export` writes single outputs (Gerbers, drill, positions, STEP, PDF, SVG). Nothing is uploaded anywhere; tell the user where the files are.

## Long jobs

Autorouting, DRC, exports, and renders can run in the background: follow them with `job_status` and `job_wait`, and stop them with `job_cancel` if the user asks.

## If the server is not installed

This plugin starts the `kicad-ai-mcp` program that the thingsvu-tools installer puts on the machine. If it is missing, tell the user to run, then restart Claude Code:

- macOS and Linux: `curl -fsSL https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.sh | bash`
- Windows (PowerShell): `irm https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.ps1 | iex`

Do not download or run the installer yourself unless the user asks you to.
