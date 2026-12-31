# Using thingsvu-tools

What to ask your assistant, from a first circuit to an ordered board. Every tool is described in [tools.md](tools.md).

## Three ways to work

| Provider | KiCad | What it does | Choose it when |
|---|---|---|---|
| `gui` | 11 | Edits the schematic open in your editor, live, with undo | You want to co-edit and watch it happen |
| `headless` | 11 | Starts a private KiCad in the background and works on a file | You want to generate or check designs without a GUI |
| `file` | 10 or 11 | Edits the `.kicad_sch` file itself; every change is verified with `kicad-cli` in a copy before it replaces the file | You use KiCad 10, or want no KiCad running. The file must not be open in an editor |

What each can do in detail: [capability matrix](capability-matrix.md).

## Examples

Ask your assistant:

> Call `session_status` and tell me what KiCad installs and sessions you can see.

Then, with a schematic that is **not** open in KiCad (any KiCad version):

> Open `D:\projects\demo\demo.kicad_sch` with the file provider and build a 3.3 V regulator from 5 V: a fuse, a Schottky diode, an AMS1117-3.3 with decoupling capacitors, and a power LED. Show me the plan first.

Or live, with KiCad 11: open your project in the **Schematic Editor**, press the **KiCad AI: connect** toolbar button (a small dialog confirms), then:

> Open the schematic in my KiCad editor (gui provider) and add an NE555 astable blinker driving an LED.

The assistant plans, shows you the parts, positions, and nets, and waits for your OK. Applying a plan in the live editor is two undo steps (**Ctrl+Z** twice).

To clean up a schematic that already exists:

> Review the schematic, then plan a tidy and show me what would move before you change anything.

The tidy lays the circuit out again, keeping every part, value, and footprint and checking that every net is identical afterwards. It handles a single sheet of parts joined by wires, labels, and power symbols; buses, global labels, and hierarchical sheets are refused with a reason; no-connect flags stay on their pins (drawn again where a part moved), and text notes stay where they are.

To steer it, or to arrange a small circuit yourself:

> Keep J1 where it is and put C1 and C2 next to each other, then tidy.
>
> Move the regulator to the top right, group R1 and R2 below it, then reconnect everything.

To look at a board:

> Open D:/projects/mydesign/mydesign.kicad_pcb, review it, and tell me what the schematic has that the board lacks.

Boards are opened with `pcb_open` (headless needs KiCad 11 or the 10.99 nightly; the file provider also reads KiCad 10 boards for reading, DRC, and render). A board can be brought up to date from its schematic: the assistant shows what KiCad's own netlist import would add, and applies it only after you confirm. New footprints arrive stacked near the origin.

An assistant can then give the board an outline and move parts, through a live session (headless or the PCB editor; a file session only reads):

> Put a 50 x 40 mm outline with 2 mm rounded corners and an M3 hole in each corner around the parts, then turn U1 by 90 degrees and move C1 to the back.

Each change is shown as a plan first, applied as one step (one Ctrl+Z in the editor), and read back: the outline, and every moved footprint's place, turn, side, lock, pads, and nets, with KiCad's DRC run before and after. A change that fails those checks, or makes DRC worse, is undone automatically and the board is read again to confirm it is as it was. Locked footprints stay where they are unless you say otherwise.

Once the board has an outline, the assistant can place every part:

> Place the parts on the board. Keep J1 on the left edge and put the LED near the connector.

The main IC goes in the middle, connectors on an edge, decoupling capacitors beside the pins they serve, and everything else near what it connects to, with no overlaps; parts you drew a box around on the schematic stay together. The plan shows the measured result before and after (wire length, overlaps, distances) so you can judge it, and individual parts can be adjusted afterwards with a move.

Tracks are planned the same way:

> Route VBUS from J1 to the fuse, then run +3V3 from U1 pin 2 to C3 on the top layer, dropping to the bottom layer through a via at 112, 90.

Between two pads the assistant finds a simple path (straight, 45°, or an L) on a layer both pads are on; with more points it follows them, placing a via wherever the layer changes. Widths, clearances, and via sizes come from your board's net classes. Every track and via is checked against other nets' copper and the board edge before anything changes, and DRC runs before and after applying, so you see the unrouted count drop and any new error. Copper pours too:

> Pour ground on both layers, with thermal reliefs, and tell me which connections are still missing.

The pour covers the board (or an area you give) at your net class's clearance; the plan lists the pads it should connect, applying refills it and runs DRC before and after.

With Freerouting set up ([one step](installation.md#optional-the-autorouter)), the whole board can be routed at once:

> Autoroute the board and tell me if anything is left.

The plan runs Freerouting on a snapshot of the board and shows its result (unrouted connections, tracks per net, the unlocked tracks it would replace) before anything changes; applying imports it into KiCad and checks that no part moved and DRC is no worse. Lock the tracks you want to keep.

Long work can run in the background: ask for the autoroute (or DRC, an export, a render) "in the background", and the assistant follows its progress with `job_status` and `job_wait`, or stops it with `job_cancel`.

For boards that need more than default widths, set the stackup and say what each group of nets needs, and let the rules follow:

> Make the board four layers. +5V carries 2 A from U1 pin 3 to C1 and C2, keep the drop under 50 mV; the RF line is 50 Ω; USB D+/D- is a 90 Ω pair with at most 0.15 mm skew. Route the pair first, then the rest by intent.

`pcb_stackup_plan` sets the layers, `pcb_intent_plan` derives the widths per layer and the DRC rules (each with its formula), the pair is routed and locked with `pcb_diff_pair_plan`, and `pcb_autoroute_plan` with `by_intent` routes the rest. Then check it:

> Estimate the drop on +5V and the hottest track, and the impedance of the RF line as routed.

`pcb_estimate` solves each rail's tracks and vias for the drop to each load, the current and temperature rise of each track (IPC-2221), and each controlled net's impedance with any step, every figure labelled with its method; `pcb_review` reports the same as findings.

Hierarchical designs and real parts work the same way:

> Put the power supply on its own sub-sheet, use it twice for two channels, and annotate so each channel has its own references.
>
> Import the part from `C:\Downloads\LIB_LM1117.zip` into the project library and use it for U1.

When the board is done, the assistant makes the files to order it:

> Check the board and make a JLCPCB package.

Before anything is written, the board is checked: the outline is closed, DRC has no errors and nothing is unrouted, every footprint has a BOM line, and the silkscreen stays on the board. If a check fails, you see why and nothing is written, unless you say to go ahead anyway; that decision is recorded in a checks report beside the files. `pcb_fab_package` then writes, into a `fab` folder next to the board, the Gerbers and drill files as one zip (what you upload for the bare board), the BOM and placement (CPL) files in JLCPCB's columns, and one `<board>-fab.zip` with all of it. For JLCPCB each part is turned the way JLCPCB expects (from the part's `JLC Rotation` field, in degrees added to KiCad's rotation, or else a table by package name) and measured from the middle of its pads; every change is listed. The table can be wrong for a given LCSC part, so check the parts it names in JLCPCB's placement preview before you order. `<board>-cpl-kicad.csv` keeps KiCad's own numbers. `pcb_export` writes the pieces separately (Gerbers, drill, positions, STEP, PDF or SVG plots). Every file is read back before it is kept: every layer, the outline, every drill hole against the board's holes, the placement rows against the parts and the BOM, and, with KiCad 11, every Gerber through the same reader KiCad's Gerber viewer uses. The checks report also holds the SHA-256 of the board, the sheets, and each file, so an order can be traced back to its design. Nothing is uploaded.

For an enclosure, ask for the board's mechanical summary:

> What are the board's size and mounting holes, which edge does the USB connector face, and how tall is the tallest part?

`pcb_mechanical_info` returns the outline and thickness, mounting holes, keep-out areas, connectors and the edge each one faces, and each part's height. A height comes from the part's `Height` field, or else from a typical height for its package, marked as an estimate.

To get a schematic ready to order parts:

> Review the BOM for a JLCPCB order. Look up the parts you can, fill in the part numbers, assign the missing footprints, and export the BOM.

The server makes no network calls itself. `bom_review` lists what is missing; `parts_lookup` turns those lines into the exact calls to make on the **pcbparts MCP** (JLCPCB, Mouser and DigiKey parts, stock and prices, no key needed): a search such as `jlc_search` with the value and package of each line, or `jlc_get_part` for a part number you already have. The assistant makes those calls and records the answers with `sch_set_fields_plan` (fields `MPN`, `Manufacturer`, `LCSC`). The pcbparts MCP is a separate service run by someone else, and the values and packages searched for are sent to it; the installer asks whether to add it (see [Install](installation.md#install)). Without it the fields stay empty and the review keeps saying so. If thingsvu-tools gets its own parts data later, `parts_lookup` will answer itself and nothing about the workflow changes.

Before ordering, ask whether it is done:

> Is this board ready to order? Fix what can be fixed safely and tell me what is left.

`design_readiness` gives one verdict (ready, candidate, blocked, or needs your input) with the tool for each finding; `pcb_repair_plan` and `sch_repair_plan` make the fixes that have one right answer and check them again; warnings you decide are fine are accepted with your reason. A net named like mains (`AC_L`) or a battery (`VBAT`) stops at *needs input* until you say what it is: a high-voltage class gets IPC-2221 clearance and creepage rules that KiCad's DRC checks. Every applied change goes into the project's journal (`.thingsvu/journal.jsonl`), which `journal_list` reads back. The verdict covers the tools' checks only; it does not replace an engineer's review.

After a tidy or a reconnect, KiCad decides where the text of each part lands, and it can run into a wire or another part's text. Ask for it to be cleaned up:

> Check the schematic for text that overlaps, and move it.

Labels, notes, and drawings can be edited too:

> Put a box around U1, C1 and C2 titled "Regulator", and add a label OUT on R3 pin 2.

Moving, turning, or deleting a part leaves its wires behind, so the circuit is broken until you ask for **reconnect**, which draws every connection again around the parts where they now are (and checks every net against KiCad). Good for the start of a design and for small circuits; for a whole sheet use the tidy.

## Why it's different

- **You stay in control.** Changes are proposed as a plan first. Nothing touches your design until you confirm it, and a stale plan is never applied to a document that has changed.
- **Verified, not assumed.** After every change, the tools read the design back from KiCad — symbols, values, and net connections — and run ERC. A check that couldn't run is reported as such, never as a pass.
- **Readable schematics.** Generated schematics read like a person drew them: signal flows left to right, power and ground are symbols, parts are wired, not just labelled.
- **Describe intent, not coordinates.** Say "R1 pin 2 and R2 pin 1 share net MID"; the tools take care of placement, wiring, and labels on the proper grid.
- **Built on KiCad's official API.** First-class support for KiCad 11's schematic API, with a fallback that works on KiCad 10 through the schematic file. You always know which features your KiCad version supports.
- **Works live, headless, or on a file.** Co-edit in the open Schematic Editor with normal undo, generate and verify designs without a GUI, or edit a schematic file with no KiCad running at all.
- **Local and private.** Everything runs on your machine. No cloud service, no open network ports, and your design files stay where they are.
- **Fast and dependable.** Written in Rust as a small set of native binaries — no Python runtime to manage.
