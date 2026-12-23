<h1 align="center">thingsvu-tools</h1>

<p align="center">
  <b>AI-assisted design tools for embedded products — schematic, PCB, and enclosure — built on KiCad.</b>
</p>

<p align="center">
  <a href="https://bkrajendra.github.io/thingsvu-tools/"><b>Website</b></a> · <a href="https://github.com/bkrajendra/thingsvu-tools/releases/latest">Download</a> · <a href="docs/">Docs</a>
</p>

<p align="center">
  <a href="https://github.com/bkrajendra/thingsvu-tools/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/bkrajendra/thingsvu-tools?include_prereleases&label=release"></a>
  <a href="https://github.com/bkrajendra/thingsvu-tools/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/bkrajendra/thingsvu-tools/actions/workflows/ci.yml/badge.svg"></a>
  <a href="#project-status"><img alt="Status: pre-alpha" src="https://img.shields.io/badge/status-pre--alpha-orange"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue"></a>
  <img alt="KiCad 11" src="https://img.shields.io/badge/KiCad-11%20(first--class)-314cb0">
  <img alt="KiCad 10" src="https://img.shields.io/badge/KiCad-10%20(fallback)-6b7bc4">
  <img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-b7410e">
  <img alt="MCP" src="https://img.shields.io/badge/protocol-MCP-6e40c9">
  <a href="https://buymeacoffee.com/aszy3yb"><img alt="Buy Me a Coffee" src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-support-ffdd00?logo=buymeacoffee&logoColor=black"></a>
</p>

---

## What is thingsvu-tools?

thingsvu-tools lets an AI assistant work alongside you in KiCad. You describe the circuit you want; the assistant plans the change, shows you exactly what it will do, and — once you approve — builds it in your schematic. Every result is checked against KiCad itself before it is reported back to you.

It connects to any assistant that speaks the [Model Context Protocol](https://modelcontextprotocol.io) (MCP), such as Claude Desktop, Claude Code, or VS Code.

> [!NOTE]
> **Third-party tools.** Whole-board autorouting (`pcb_autoroute_plan`) is done by [Freerouting](https://github.com/freerouting/freerouting), a separate open-source project (GPL-3.0) by its own authors; thingsvu-tools is not affiliated with it. It is optional: it is only used after you set it up (see [Optional: the autorouter](#optional-the-autorouter)), runs on your machine with its network features turned off, and its results are checked by KiCad's own DRC before they are kept. Everything else, including explicit routing, pours, and placement, is done by thingsvu-tools and KiCad itself.

## Why it's different

- **You stay in control.** Changes are proposed as a plan first. Nothing touches your design until you confirm it, and a stale plan is never applied to a document that has changed.
- **Verified, not assumed.** After every change, the tools read the design back from KiCad — symbols, values, and net connections — and run ERC. A check that couldn't run is reported as such, never as a pass.
- **Readable schematics.** Generated schematics read like a person drew them: signal flows left to right, power and ground are symbols, parts are wired, not just labelled.
- **Describe intent, not coordinates.** Say "R1 pin 2 and R2 pin 1 share net MID"; the tools take care of placement, wiring, and labels on the proper grid.
- **Built on KiCad's official API.** First-class support for KiCad 11's schematic API, with a fallback that works on KiCad 10 through the schematic file. You always know which features your KiCad version supports.
- **Works live, headless, or on a file.** Co-edit in the open Schematic Editor with normal undo, generate and verify designs without a GUI, or edit a schematic file with no KiCad running at all.
- **Local and private.** Everything runs on your machine. No cloud service, no open network ports, and your design files stay where they are.
- **Fast and dependable.** Written in Rust as a small set of native binaries — no Python runtime to manage.

## Quick start

Windows, macOS (Apple silicon and Intel), and Linux (x64 and arm64). You need **KiCad 11** (or the 10.99 nightly) for live editing, or **KiCad 10** for the file mode, and an AI assistant that supports MCP. No administrator rights or `sudo` are needed: everything is installed under your user profile.

### 1. Install

#### Windows

**Option A — download.** Get `thingsvu-tools-v<version>-windows-x64.zip` from the [latest release](https://github.com/bkrajendra/thingsvu-tools/releases/latest), extract it, and run `install.ps1` (right-click → **Run with PowerShell**).

**Option B — one line.** In PowerShell:

```powershell
irm https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.ps1 | iex
```

#### macOS and Linux

**Option A — one line.** In a terminal:

```sh
curl -fsSL https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.sh | bash
```

**Option B — download.** Get the archive for your system from the [latest release](https://github.com/bkrajendra/thingsvu-tools/releases/latest) (`…-macos-universal.tar.gz`, `…-linux-x64.tar.gz`, or `…-linux-arm64.tar.gz`), then:

```sh
tar -xzf thingsvu-tools-v<version>-<platform>.tar.gz
cd thingsvu-tools-v<version>-<platform>
./install.sh
```

The one-line installers download the newest release, check it against its published checksum, and install it. Read the scripts first if you like ([install.ps1](scripts/install.ps1), [install.sh](scripts/install.sh)).

The installer:

1. puts the MCP server in `%LOCALAPPDATA%\thingsvu\kicad-ai\bin\kicad-ai-mcp.exe` (Windows) or `~/.local/state/thingsvu/kicad-ai/bin/kicad-ai-mcp` (macOS and Linux);
2. installs the **KiCad AI** plugin into your KiCad 11 plugin folder — `Documents\KiCad\<version>\plugins` on Windows, `~/Documents/KiCad/<version>/plugins` on macOS, `~/.local/share/kicad/<version>/plugins` on Linux (and the Flatpak's folder if you use it). KiCad 10 cannot run schematic plugins, so it is skipped there;
3. offers to add the server to **Claude Code** and **Claude Desktop** (it keeps a backup of any settings file it changes);
4. offers to add the **pcbparts MCP** (`https://pcbparts.dev/mcp`), the parts-lookup service the assistant uses to fill in part numbers. It is a separate free service; the part values and packages your assistant searches for are sent to it. Claude Code gets it added with `claude mcp add --transport http pcbparts https://pcbparts.dev/mcp`; for Claude Desktop add the same address under Settings → Connectors → Add custom connector;
5. tells you what to do next.

Useful options: `-Yes` (answer yes to everything), `-NoPlugin`, `-SkipClients`, `-NoPartsLookup` (do not offer the pcbparts MCP), `-KicadVersion 11.0`, `-Version 0.1.0`. The shell installer takes the same options spelled `--yes`, `--no-plugin`, `--skip-clients`, `--no-parts-lookup`, `--kicad-version 11.0`, `--version 0.1.0` (see `./install.sh --help`); with the one-line form, pass them after `bash -s --`, for example `curl -fsSL … | bash -s -- --yes`.

### 2. Turn on KiCad's API (KiCad 11, live editing)

In KiCad: **Preferences → Plugins**, enable the **KiCad API**, then restart KiCad. If you only use the file mode, skip this.

### 3. Connect your assistant

The installer does this for Claude Code and Claude Desktop. For anything else, the server is a program that speaks MCP over stdio:

<details>
<summary><b>Claude Code</b></summary>

```powershell
# Windows
claude mcp add --scope user kicad-ai -- "$env:LOCALAPPDATA\thingsvu\kicad-ai\bin\kicad-ai-mcp.exe"
```

```sh
# macOS and Linux
claude mcp add --scope user kicad-ai -- ~/.local/state/thingsvu/kicad-ai/bin/kicad-ai-mcp
```
</details>

<details>
<summary><b>Claude Desktop</b></summary>

Add to `claude_desktop_config.json` — `%APPDATA%\Claude\` on Windows, `~/Library/Application Support/Claude/` on macOS — then restart Claude Desktop. On macOS and Linux the command is `/Users/<you>/.local/state/thingsvu/kicad-ai/bin/kicad-ai-mcp` (Linux: `/home/<you>/…`):

```json
{
  "mcpServers": {
    "kicad-ai": {
      "command": "C:\\Users\\<you>\\AppData\\Local\\thingsvu\\kicad-ai\\bin\\kicad-ai-mcp.exe",
      "args": []
    }
  }
}
```
</details>

<details>
<summary><b>VS Code</b></summary>

Add to `.vscode/mcp.json` in your workspace (on macOS and Linux, use the path above):

```json
{
  "servers": {
    "kicad-ai": {
      "type": "stdio",
      "command": "C:/Users/<you>/AppData/Local/thingsvu/kicad-ai/bin/kicad-ai-mcp.exe"
    }
  }
}
```
</details>

Add `"--read-only"` to the arguments to let the assistant look but never change anything.

**Claude Code plugin (optional).** The repository is also a Claude Code plugin marketplace. The plugin adds the `kicad-design` skill (how Claude should use these tools: plans first, your OK before anything changes, checks after) and starts the server the installer put on your machine. Install thingsvu-tools first, then in Claude Code:

```
/plugin marketplace add bkrajendra/thingsvu-tools
/plugin install thingsvu-tools@thingsvu
```

When asked, give the path of `kicad-ai-mcp` (the installer prints it). If the installer already added `kicad-ai` to Claude Code, keep it: Claude Code starts the server once either way. Details: [plugin README](plugins/thingsvu-tools/README.md).

### Optional: the autorouter

To let the assistant route a whole board at once, set up [Freerouting](https://github.com/freerouting/freerouting) (a separate open-source program; see the note at the top). One step:

- **Installing now:** answer **y** when the installer asks *"Also set up whole-board autorouting?"*, or run it with `-WithFreerouting` (`--with-freerouting` on macOS and Linux).
- **Already installed:** run this one line, in PowerShell on Windows:

  ```powershell
  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.ps1))) -FreeroutingOnly
  ```

  or in a terminal on macOS and Linux:

  ```sh
  curl -fsSL https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.sh | bash -s -- --freerouting-only
  ```

It uses a Freerouting already on your machine if it finds one that works (a running one, or Freerouting's own install). Otherwise it downloads Freerouting from its official GitHub release: its native command-line build if that works, else its Java build together with a Java 25 runtime (Eclipse Temurin, from Adoptium) when you have none. Every download is checked against its published checksum, and whatever it settles on must route a small test board first. (Freerouting 2.5.0's native Windows build hangs on KiCad boards, so on Windows it ends up with the Java build: about 120 MB with the runtime, a few minutes. On macOS and Linux the native build is used: about 55 MB, no Java.) Everything goes under `%LOCALAPPDATA%\thingsvu\kicad-ai` (macOS and Linux: `~/.local/state/thingsvu/kicad-ai`), with a `config.json` there so the server finds it. Restart your assistant afterwards. The uninstaller removes it with everything else.

**Already have Freerouting?** Add `-FreeroutingPath <path to its .exe or .jar>` (and `-JavaPath <java.exe>` for a jar) to the line above (`--freerouting-path` and `--java-path` with `install.sh`); nothing is downloaded. You can also start the server with `--freerouting <path>` (and `--java <path>`), or set `THINGSVU_FREEROUTING`.

Without it, autorouting is simply unavailable and everything else works.

### Optional: settings

The same `config.json` takes two more settings. `"journal": false` stops the server writing each project's journal (`.thingsvu/journal.jsonl`; also `--no-journal` or `THINGSVU_JOURNAL=off`); it is on by default and meant to be committed with the project. `"derating"` changes how far under their ratings parts must work in `bom_review`: `{"capacitor": 1.5, "capacitor_tantalum": 2.0, "fuse": 1.25, "ferrite": 1.25, "resistor_power": 2.0}` are the defaults. Freerouting runs as a separate process for each plan, with its GUI, API server, and usage reporting turned off, so nothing leaves your machine.

### 4. Try it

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

With Freerouting set up ([one step](#optional-the-autorouter)), the whole board can be routed at once:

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

Before anything is written, the board is checked: the outline is closed, DRC has no errors and nothing is unrouted, every footprint has a BOM line, and the silkscreen stays on the board. If a check fails, you see why and nothing is written, unless you say to go ahead anyway; that decision is recorded in a checks report beside the files. `pcb_fab_package` then writes, into a `fab` folder next to the board, the Gerbers and drill files as one zip (what you upload for the bare board), the BOM and placement (CPL) files in JLCPCB's columns, and one `<board>-fab.zip` with all of it. For JLCPCB each part is turned the way JLCPCB expects (from the part's `JLC Rotation` field, in degrees added to KiCad's rotation, or else a table by package name) and measured from the middle of its pads; every change is listed. The table can be wrong for a given LCSC part, so check the parts it names in JLCPCB's placement preview before you order. `<board>-cpl-kicad.csv` keeps KiCad's own numbers. `pcb_export` writes the pieces separately (Gerbers, drill, positions, STEP, PDF or SVG plots). Every file is read back before it is kept: the copper layer count, the outline, every drill hole against the board's holes, the placement rows against the parts, and, with KiCad 11, every Gerber through the same reader KiCad's Gerber viewer uses. Nothing is uploaded.

For an enclosure, ask for the board's mechanical summary:

> What are the board's size and mounting holes, which edge does the USB connector face, and how tall is the tallest part?

`pcb_mechanical_info` returns the outline and thickness, mounting holes, keep-out areas, connectors and the edge each one faces, and each part's height. A height comes from the part's `Height` field, or else from a typical height for its package, marked as an estimate.

To get a schematic ready to order parts:

> Review the BOM for a JLCPCB order. Look up the parts you can, fill in the part numbers, assign the missing footprints, and export the BOM.

The server makes no network calls itself. `bom_review` lists what is missing; `parts_lookup` turns those lines into the exact calls to make on the **pcbparts MCP** (JLCPCB, Mouser and DigiKey parts, stock and prices, no key needed): a search such as `jlc_search` with the value and package of each line, or `jlc_get_part` for a part number you already have. The assistant makes those calls and records the answers with `sch_set_fields_plan` (fields `MPN`, `Manufacturer`, `LCSC`). The pcbparts MCP is a separate service run by someone else, and the values and packages searched for are sent to it; the installer asks whether to add it (see [Install](#1-install)). Without it the fields stay empty and the review keeps saying so. If thingsvu-tools gets its own parts data later, `parts_lookup` will answer itself and nothing about the workflow changes.

Before ordering, ask whether it is done:

> Is this board ready to order? Fix what can be fixed safely and tell me what is left.

`design_readiness` gives one verdict (ready, candidate, blocked, or needs your input) with the tool for each finding; `pcb_repair_plan` and `sch_repair_plan` make the fixes that have one right answer and check them again; warnings you decide are fine are accepted with your reason. A net named like mains (`AC_L`) or a battery (`VBAT`) stops at *needs input* until you say what it is: a high-voltage class gets IPC-2221 clearance and creepage rules that KiCad's DRC checks. Every applied change goes into the project's journal (`.thingsvu/journal.jsonl`), which `journal_list` reads back. The verdict covers the tools' checks only; it does not replace an engineer's review.

After a tidy or a reconnect, KiCad decides where the text of each part lands, and it can run into a wire or another part's text. Ask for it to be cleaned up:

> Check the schematic for text that overlaps, and move it.

Labels, notes, and drawings can be edited too:

> Put a box around U1, C1 and C2 titled "Regulator", and add a label OUT on R3 pin 2.

Moving, turning, or deleting a part leaves its wires behind, so the circuit is broken until you ask for **reconnect**, which draws every connection again around the parts where they now are (and checks every net against KiCad). Good for the start of a design and for small circuits; for a whole sheet use the tidy.

## Three ways to work

| Provider | KiCad | What it does | Choose it when |
|---|---|---|---|
| `gui` | 11 | Edits the schematic open in your editor, live, with undo | You want to co-edit and watch it happen |
| `headless` | 11 | Starts a private KiCad in the background and works on a file | You want to generate or check designs without a GUI |
| `file` | 10 or 11 | Edits the `.kicad_sch` file itself; every change is verified with `kicad-cli` in a copy before it replaces the file | You use KiCad 10, or want no KiCad running. The file must not be open in an editor |

What each can do in detail: [capability matrix](docs/capability-matrix.md).

## Tools

| Tool | What it does |
|---|---|
| `session_status` | KiCad installs found, open sessions, what each can do, and whether the autorouter is set up |
| `session_open` / `session_close` / `session_reload` | Open a schematic (or create one), close it again, or read it from its file again after the file changed or to drop changes (refuses with unsaved changes unless told, and lists what would be lost). `read_only: true` opens a file an editor has locked, for reading only. `session_status` says whether the file changed on disk since the session read it |
| `session_list_documents` | Documents open in the session's KiCad |
| `sch_list_symbols` / `sch_get_symbol_pins` | Read parts and their pins, positions, and types, on one sheet (`sheet`, the root by default) or every sheet (`sheet: "all"`), with each instance's references |
| `sch_get_netlist` | Connectivity as KiCad's netlister sees it, for the whole project; names from local and hierarchical labels carry their sheet's path (`/CH1/OUT`) |
| `sch_hierarchy` | The sheets of a hierarchical schematic: each instance's path, file, and page, the files several instances share, each sheet symbol's pins and whether a label inside matches each one. Read-only |
| `sch_sheet_plan` | Add sub-sheets (a new file, or another instance of one in use), add or remove their pins, sync pins from the labels inside, move, resize, rename, remove, and connect a sheet pin to a net on the parent |
| `sch_annotate_plan` | Give every part its own reference across sheets: repeated and unannotated ones by default, or all (`renumber_all`); the page times 100 (R301 on page 3) or the first free number |
| `sch_plan_changes` | Turn a circuit (parts and nets) into an exact, reviewable plan: parts with their fields, nets, `no_connects` on unused pins, and `power_flags` on nets a power input needs driven. Changes nothing; on a sub-sheet with `sheet`, where nets marked as ports get a hierarchical or global label |
| `sch_apply_plan` | Apply a plan you confirmed (new circuit or tidy), verify it against KiCad, and report any difference |
| `design_readiness` | Is the design done? One verdict for the whole design and one per stage (schematic, parts, placement, routing, rules, fabrication, safety): **ready** (every check ran, nothing blocks, every warning fixed or accepted), **candidate** (warnings remain or a check could not run), **blocked** (each finding with its stage, the tool that fixes it, and whether retrying helps), or **needs input** (an undeclared mains or battery net, a part with no value). Runs the schematic, BOM, and board reviews, lists every check and whether it ran, and the next three things to do. It covers those checks only, never more. Read-only |
| `readiness_accept` | Accept a warning you have looked at and decided is fine, with your reason; kept in `.thingsvu/accepted.json` and listed in every verdict, and it lapses when the part or net changes. Blocking findings cannot be accepted, and hazards are declared instead |
| `journal_list` | The project's journal (`.thingsvu/journal.jsonl`): every applied plan with its checks, DRC before and after, what the server assumed and skipped, the KiCad version, and the files' hashes; recorded reviews and accepted warnings. Filter by tool, kind, date, or part or net |
| `sch_repair_plan` / `pcb_repair_plan` | One plan for the findings that have a single right answer (a footprint the library symbol names, overlapping text, repeated references; silkscreen on pads or off the board, footprints that differ from their library, stale intent rules, tracks narrower than their intent, dangling vias), built from the existing plans, applied with `sch_apply_plan` or `pcb_apply_plan`, then reviewed again: each finding is reported fixed, remaining, or new. Everything else is listed with its tool. Never touches locked items |
| `sch_review` | Look at an existing schematic: overlapping parts, wires through parts, and whether it can be tidied; KiCad's ERC and mains, high-voltage, and battery nets and parts; a readiness verdict. Read-only |
| `sch_tidy_plan` | Plan a cleaner layout for an existing schematic: parts re-laid out, old wires and labels replaced, nets kept identical, no doubled power symbols or labels, the drawing kept on its page (or the page size it needs). Works on any sheet (`sheet`), with its global and hierarchical labels. Optional hints: `keep`, `place`, `near`. Changes nothing until applied |
| `sch_describe_layout` | Where every part and pin is (mm), its rotation and body, and the net of each pin; the wires, labels of every kind, power symbols, junctions, notes, and drawings with their ids. Read-only |
| `sch_arrange_plan` | Plan moving, turning, mirroring, or deleting named parts, on any sheet. Their wires stay and break until reconnected |
| `sch_page_plan` | Page size (A5 to A0, ANSI, US, or custom) and orientation, and the title block: title, date, revision, company, comments 1 to 9. Nothing else on the sheet changes; warns when parts would end up off a smaller page. Each sheet has its own (`sheet`) |
| `sch_shift_plan` | Move the whole drawing of a sheet by an offset, or to the middle of its page, on the grid: every connection stays. For a page that got smaller or larger |
| `sch_pin_net_plan` | Move one pin to another net, or swap the nets of two pins, changing only those pins' wire, label, or power symbol (a short stub that names the new net); every net is read back from KiCad |
| `sch_reconnect_plan` | Plan drawing all connections of a sheet again with the parts where they are, for the circuit as it was before the moves |
| `sch_wire_plan` | Draw the wires you name, by pin (`U1.3`, `U1.VCC`) or coordinates, through given corners or along a path it finds, with junctions where needed, and place power symbols. Refuses to touch or join a net you did not name |
| `sch_declutter_plan` | Find text (part references and values, labels) that runs into other text, a wire, or a part, and plan moving it to a free place; `PWR_FLAG` text that has no room is hidden. Only text changes |
| `sch_label_plan` | Add, rename, turn, or delete net labels: local, global, or hierarchical (with a shape), on any sheet; a label in a shared sheet is checked in every instance. Refuses a label that would give a net a second name or join two nets by accident |
| `sch_draw_plan` | Draw rectangles, circles, lines, text notes, and a titled box around named parts (for example "Power supply"), with line width, style (dashed, dotted), and colour, on any sheet |
| `sch_edit_items_plan` | Delete wires, labels of every kind, power symbols, junctions, notes, and drawings by id, or move labels, notes, and drawings |
| `bom_get` | The bill of materials as KiCad groups it, with every custom field. Read-only |
| `bom_review` | What an order lacks: footprints, part numbers, supplier numbers, inconsistent values; plus a list of lookups to do. Also each part's rating against its rail (capacitor voltage, fuse and ferrite current, resistor power, with derating) and where each part came from and whether it changed since it was checked. No network |
| `parts_lookup` | The lookups as calls to make on the pcbparts MCP (search by value and package, or by part number) and the fields to record afterwards. Makes no call itself; read-only |
| `lib_import_plan` / `lib_apply_plan` | Bring a part KiCad's libraries lack into the project's own library: its symbol and footprint (from the pcbparts MCP's `cse_get_kicad`, the zip you download from a vendor site (`zip_path`), or files, any KiCad format) upgraded, named by part number, given its fields (MPN, manufacturer, LCSC, datasheet) and its pins' electrical types (`pin_types`, for vendor symbols with every pin passive), checked (pins against pads, courtyard, fab, silkscreen, pad sizes), with a 3D model (a saved file, a KiCad library model, or a marked placeholder box); placed afterwards as `thingsvu:MPN` |
| `lib_check` | The same checks on any part in any library. Read-only |
| `sch_set_fields_plan` | Set fields on many parts at once, on any sheet, all or none: part numbers, manufacturer, datasheet, DNP, exclude from BOM (custom fields are added hidden); `source: pcbparts` records a lookup's answers as where the part came from |
| `sym_search` / `sym_get` | Search the symbol libraries by name, keyword, or description (default footprint and filters, pins, units) and read one symbol's pins without placing it |
| `fp_search` / `fp_get` | Search the footprint libraries and read a footprint's pads and courtyard |
| `sch_footprint_plan` | Check every footprint (missing, not in the libraries, no pad for a pin, wrong package) and assign footprints |
| `bom_export` | Write the BOM as CSV into the project folder (generic, JLCPCB, or PCBWay columns) |
| `pcb_open` / `pcb_close` / `pcb_save` / `pcb_reload` | Open a board or make a new, empty one with its project (`create: true`, headless), close it, save it (`refill_zones: true` refills the pours first, so the saved file has fresh fills), or read it from its file again. Works headless, on the file (`read_only: true` for a board an editor has open), or in the PCB editor. `pcb_info` says when the file changed on disk or the board has unsaved changes; a reload with unsaved changes lists what it would lose and needs `discard_unsaved` |
| `pcb_info` / `pcb_list_footprints` / `pcb_get_footprint` / `pcb_list_nets` / `pcb_list_tracks` | Read the board: counts, outline, footprints with pads and courtyards, nets, tracks, vias, zones. `pcb_list_tracks` with `nets` or `summary_only` gives each net's track length, vias, layers, and loose ends, for the whole board in one call. `detail: full` (with `references` to narrow it) adds each pad's shape, size, drill, and turn, the courtyard outline, and the footprint's text and fields with layer, size, place, and visibility |
| `pcb_list_drawings` | The drawings and text on the board itself (not in footprints): lines, rectangles, circles, arcs, polygons, and text, with layer, points, line width, fill, and lock; narrowed by layers and kinds |
| `pcb_run_drc` / `pcb_render` | Design rules check (zones refilled first; counts by type, with `summary_only`, `severity`, `types`, and `limit` to keep a big board readable; unrouted connections) and a 3D picture of the board, from any side, isometric, or turned and zoomed as asked |
| `pcb_review` | What stands out: overlaps, parts outside the outline, no outline, schematic and board that disagree, far connectors and decoupling capacitors, DRC; with a live board also signals over gaps in their ground, sparse stitching and layer changes with no return via, and tracks too narrow for the currents given (IPC-2221); nets and parts that look like mains, high voltage, or a battery and are not declared; and the board's readiness verdict |
| `pcb_update_from_schematic_plan` / `pcb_apply_plan` | Update the board from its schematic: a dry run first, then apply after you confirm; every footprint and pad net is checked afterwards |
| `pcb_outline_plan` | A board outline (rectangle, rounded corners) of a given size or fitted around the parts, with mounting holes in the corners or at given places; applied with `pcb_apply_plan` |
| `pcb_footprint_edit_plan` | Change a placed footprint's pads and text without touching the library: a pad's hole, copper size, zone connection, and the angle of its thermal spokes; the reference or value text's layer, height, stroke, place, turn, and visibility; its 3D models (add, remove, or change the file, offset, turn, scale, and opacity). Refuses nonsense (a hole on a surface-mount pad, a hole as large as the copper), warns about a thin ring or unprintable silkscreen; applied with `pcb_apply_plan`, every pad and text read back, DRC before and after, rolled back if it gets worse |
| `pcb_footprint_update_plan` | Replace placed footprints from the library: a footprint takes its library copy again (after a hand edit or a library change), or another library footprint, and `mismatched: true` takes every footprint DRC finds different from its library copy. Place, turn, side, lock, reference, value, fields, and attributes stay, and each new pad keeps the net of the old pad of its number; a pad on a net that the new footprint lacks is refused unless allowed. Applied with `pcb_apply_plan`, every pad read back, DRC before and after, rolled back if it gets worse |
| `pcb_silk_plan` | Add board text (a version, pin labels) on silkscreen (mirrored on the back), fabrication, or copper (with knockout), and remove board text by id. Each text is measured as KiCad draws it; warns about text past the edge, on pads, over other text, or too small to print; refuses copper text that touches copper. Applied with `pcb_apply_plan`, read back, DRC before and after |
| `pcb_silk_tidy_plan` | Find silkscreen text that is off the board, on pads, over another part, or over other text (measured, not estimated), and move the references and values with a problem to the nearest free place around their part. `turn: true` also tries the text turned by 90 degrees, `min_height_mm` lets it shrink that far when nothing else fits, and `hide_unplaced: true` hides what still has no place. Text that cannot be placed is listed with what to do. Applied with `pcb_apply_plan`, every text read back, findings and DRC before and after |
| `pcb_stitch_plan` | Stitching vias on one net (default GND) between its pours on the outer layers: a grid at a pitch over the board or an area, or a row along each edge. Each via keeps clearance to other nets, holes, and the edge, stays off the net's own pads and vias and out of courtyards, and goes only where the pour is filled on both layers; the plan counts what it left out and why. Applied with `pcb_apply_plan`, refilled, read back, DRC before and after |
| `pcb_connectivity` | For each net, its pockets: the groups of pads, tracks, vias, and pour pieces that touch each other and nothing else of the net, so a net that falls apart (a connector's ground pins cut off, a pour piece with nothing on it) is shown with what is in each piece. `spokes: true` counts the thermal spokes that reach each pad, as KiCad's DRC does, and lists the pads with too few. Read only; pours are counted in live sessions |
| `pcb_impedance` | Track and pair widths for an impedance, from the board's stackup (microstrip outside, stripline inside, edge-coupled pairs; closed-form estimates, about ±10%), the impedance of a width, and net classes checked against targets. Read only |
| `pcb_diff_pairs` | Differential pairs (KiCad's +/- and P/N naming): each side's length, the mismatch in mm and ps, how much runs together and at what gap, against the net class. Read only |
| `pcb_diff_pair_plan` | Route a pair together from its start pads to its end pads along a centre line, at the class's width and gap, every segment checked for clearance |
| `pcb_length_match_plan` | A meander on the shorter side of a pair (or a net up to a target length), checked for clearance |
| `pcb_footprint_attrs_plan` | Set do-not-populate, BOM, position-file, and board-only attributes on named footprints, or on every mounting hole (repairs holes from boards made with v0.7.0); applied with `pcb_apply_plan`, read back |
| `pcb_move_plan` | Move, turn, flip, and lock named footprints (places on a grid, exact offsets); shows overlaps before and after; applied with `pcb_apply_plan`, every pad read back |
| `pcb_route_plan` | Tracks and vias for named nets, pad to pad or through given points, at the net class width (`locked: true` locks what a route makes); checked against other nets' copper (pads by KiCad's exact outline) and the edge; `to_plane: GND` on a point ties it to that pour with a via, `via_diameter_mm` and `via_drill_mm` size a route's vias; `on_conflict: skip` plans the clear routes and lists the others with what is in the way; DRC before and after applying |
| `pcb_rules` / `pcb_rules_plan` | Read the design rules (net classes and the nets in each, minimums, thermal spokes a pad needs, layer types, mask and paste margins, stackup) and change them: create or change net classes (track width, clearance, via size and drill, differential pair), assign nets by name or pattern, set the board minimums, the type of a copper layer (`layer_types`: signal, power, mixed, jumper; not in the editor), custom rules (`.kicad_dru`, conditions checked by KiCad), DRC severities, and predefined track and via sizes. Applied with `pcb_apply_plan` and read back; in a live session through the API, with no editor through the project file (checked by `kicad-cli`, backup kept) |
| `checkpoint_create` / `checkpoint_list` / `checkpoint_diff` / `checkpoint_restore` | Keep copies of the project's board, schematic, and project file in `.thingsvu/checkpoints/` (a live session's unsaved changes included), list them, compare one with another or with the project now by meaning (parts, nets, tracks, zones, rules), and put one back. A restore refuses over unsaved changes, takes a checkpoint of the present first, and reloads the sessions. `pcb_apply_plan` takes `checkpoint: label` to keep one first |
| `pcb_track_edit_plan` | Edit copper already on the board: delete (rip up) tracks and vias by net, layer, area, or id, give tracks a new width, lock and unlock, and clean up dangling vias, zero-length and duplicate tracks. Locked items are skipped unless named; the plan lists every item and a count per net; applied with `pcb_apply_plan` (one change, read back, DRC before and after) |
| `pcb_zone_plan` | Copper pours (ground first) over the board or an area, with clearance, minimum width, and thermal reliefs; refilled after applying, DRC before and after. Islands removed, kept, or removed below an area; each refill reports every pour's pieces and islands per layer; per-pad connection overrides (`pad_connections`) |
| `pcb_zone_edit_plan` | Change a pour that is there and keep the rest of it: net, layers, clearance, minimum width, pad connection, thermal gap and spoke width, islands, priority, name, or area. Without `zones` it lists the pours with their settings. Refilled after applying, read back, DRC before and after, and the thermal spokes of the pads counted |
| `pcb_intent_plan` / `pcb_intent` | Say what each net class needs (power: amps; impedance: Z0; differential pair: Zdiff, skew, uncoupled length; length; plane; high voltage: volts, AC or DC, where it is routed, giving IPC-2221's clearance and creepage) and declare batteries and nets that only look like a hazard, and get the rules that follow on every layer, each with its formula: class widths, pair width and gap, and `thingsvu:` custom rules that KiCad's DRC checks; applied like a rules plan and kept in `.thingsvu/intent.json`; `pcb_intent` says what went stale after a stackup change. Then route each pair with `pcb_diff_pair_plan` (locked), autoroute with `by_intent`, and `pcb_review` checks the routing against the intent |
| `pcb_estimate` | Estimates from the routed board and its stackup: each power rail's DC drop from its source pad to each load (a nodal solve of its tracks and vias, meshes included), the current, I²R, and IPC-2221 temperature rise of every track and via, the hottest, and the worst path; each controlled net's impedance for each width it is routed in, and where it steps. Sources, loads, and currents come from the intent or the call. Each figure says its method and assumptions; pours are not modelled yet. `pcb_review` reports `DROP_TOO_HIGH`, `TRACK_HOT`, and `IMPEDANCE_STEP` from the same estimates |
| `pcb_stackup_plan` | Set the layer count and the stackup: a preset (two, four, or six layers, 1.6 mm), copper weights, each dielectric's thickness, εr, and loss tangent, the finish, and a target thickness; shows the 50 Ω widths before and after; applied after a checkpoint, written into the board file and read back (a headless or file session; the editor's board is refused) |
| `job_status` / `job_wait` / `job_cancel` | Follow long work started with `background: true` (`pcb_autoroute_plan`, `pcb_run_drc`, `pcb_export`, `pcb_fab_package`, `pcb_render`): its progress, its result when done (`job_wait` blocks up to 50 s a call), or stop it (the router and every process it started end) |
| `pcb_autoroute_plan` | Route the board with Freerouting (optional, when configured), all nets or only some (`nets`, `exclude_nets`), keeping what is drawn (`keep_existing`, default) or ripping up the unlocked tracks of the nets it routes (`keep_existing: false`); net classes give nets their widths; at the time limit the router stops and the plan holds what it had routed, marked `partial`, with the connections left; tracks of the router that break a rule are taken out again on applying and listed: the router's result first (wires narrower than the board's minimum are widened), then KiCad's import, dangling vias removed, checked with DRC before and after |
| `pcb_export` | Gerbers, drill, positions, STEP, PDF/SVG plots, the mechanical model, IPC-2581, ODB++, and an IPC-D-356 test netlist, into the project, after the pre-export checks; every file read back |
| `pcb_fab_package` | The files a board house needs (Gerber zip, BOM, CPL; JLCPCB, PCBWay, or generic columns) and one zip with all of them and the checks report |
| `pcb_mechanical_info` | Outline, thickness, mounting holes, keep-outs, connectors and the edge each faces, and part heights, for enclosure design. Read-only |
| `pcb_place_plan` | Place the footprints inside the outline (main IC central, connectors on edges, decoupling beside its pins, no overlaps), with hints keep, place, near, edge, groups, side, only; measured before and after; applied with `pcb_apply_plan` |
| `sch_set_field` | Change one part's value or footprint |
| `sch_save` | Save the schematic |
| `sch_run_erc` | Electrical rules check |
| `sch_export_netlist` | Write a KiCad netlist |
| `sch_render` | A PNG of the schematic or one of its sheets (`sheet`), cropped to the drawing by default (or the whole page), sized by width or zoom; renders a locked file from a read-only session |
| `sch_create_demo_circuit` | A two-resistor demo for a quick end-to-end check |

## Troubleshooting

| Problem | What to do |
|---|---|
| No **KiCad AI: connect** button | Restart KiCad after installing. The plugin must be in `<KiCad user folder>/<version>/plugins/com.thingsvu.kicad-ai`: `Documents\KiCad` on Windows (your Documents folder may be redirected, e.g. to OneDrive; the installer handles that), `~/Documents/KiCad` on macOS, `~/.local/share/kicad` on Linux. It needs KiCad 11 or the 10.99 nightly, and the button appears in the Schematic Editor. If KiCad has not run yet, start it once and run the installer again |
| `session_status` shows no editors | Enable the KiCad API in Preferences → Plugins, restart KiCad, then press the button again |
| `DOCUMENT_OPEN_ELSEWHERE` | The file is open in a KiCad editor. Use the `gui` provider for that editor, or close it before using `file` or `headless` |
| `STALE_PLAN` | The schematic changed after the plan was made. Ask for a new plan |
| `FEATURE_UNAVAILABLE` for rendering | KiCad 10's `kicad-cli` cannot export PNG. Install KiCad 11 (or the 10.99 nightly) next to it |
| "format version … is older" | Open and save the file once in KiCad 10, or run `kicad-cli sch upgrade <file>`, then try again |
| A symbol is not found | Symbols come from the schematic itself, the project's `sym-lib-table`, and KiCad's standard libraries. Libraries only in your global library table are not read yet |
| `file_changed_on_disk: true` in `pcb_info` or `session_status` | Something else changed the file after the session read it. Ask for a reload (`pcb_reload` or `session_reload`); with unsaved changes it lists what would be lost and waits for `discard_unsaved` |
| `.thingsvu` folder in my project | The checkpoints (`checkpoint_create`, and any plan applied with `checkpoint`). They are plain folders you can delete; add `.thingsvu/` to `.gitignore` if the project is under version control |
| `KICAD_BUSY` | KiCad did not answer in time (the first netlist import or a big refill can be slow). Ask again; nothing was changed (`mutation_state` says so) |
| Autorouting does not finish | At the time limit the plan is `partial`: apply it and run again for the rest, or give a longer `time_limit_s`, or route only some nets (`nets`). A router that has not stopped 45 s after the limit is ended with everything it started, and nothing is planned |
| Windows SmartScreen warning | The binaries are not code-signed yet. Compare the file's SHA-256 with `SHA256SUMS.txt` on the release page |
| macOS says the program "cannot be opened" | The binaries are not notarized yet. The installer clears the download quarantine for the files it installs; if you copied them yourself, run `xattr -dr com.apple.quarantine <folder>` |
| Something else | Logs are in `%LOCALAPPDATA%\thingsvu\kicad-ai\logs` (macOS and Linux: `~/.local/state/thingsvu/kicad-ai/logs`), the last 7 days. Run `kicad-ai-mcp --help` for options |

## Updating and removing

- **Update:** run the installer again (a newer release replaces the old files). Close your assistant first if it holds the server open.
- **Remove:** run `%LOCALAPPDATA%\thingsvu\kicad-ai\uninstall.ps1` on Windows, or `~/.local/state/thingsvu/kicad-ai/uninstall.sh` on macOS and Linux. It removes the server, the plugin, registrations, logs, and the assistant entries the installer added, and nothing else. Your schematics and KiCad's own settings are never touched.

## What's included

| Component | What it does |
|---|---|
| **kicad-ai-mcp** | The MCP server your AI assistant talks to |
| **kicad-ai-plugin** | A KiCad plugin that makes your open editor available to the assistant |
| **kicad-domain** | The shared circuit model: plans, validation, layout, and readability checks |
| **kicad-session**, **kicad-ipc**, **kicad-sexpr**, **kicad-cli-runner** | Sessions over KiCad's API or a schematic file; the API client; KiCad file reading and writing; `kicad-cli` jobs |
| **mech-model** | A neutral description of the board for mechanical design (no KiCad types), the start of the enclosure tools |

```mermaid
flowchart LR
    A["AI assistant"] <-->|MCP| S["kicad-ai-mcp"]
    S -->|"KiCad 11 API"| G["KiCad 11 editor<br/>(live, with undo)"]
    S -->|"KiCad 11 API"| H["private headless KiCad"]
    S -->|"verified file edits"| F[("schematic file<br/>KiCad 10 or 11")]
    P["kicad-ai-plugin<br/>toolbar button"] -.->|"registers the editor"| S
    S -->|"ERC, DRC, netlist, render,<br/>Gerbers, drill, STEP"| C["kicad-cli"]
```

More detail: [architecture](docs/architecture.md).

## Build from source

You need [Rust](https://rustup.rs) (stable) and [`protoc`](https://github.com/protocolbuffers/protobuf/releases) on your `PATH`.

```powershell
cargo build --release -p kicad-ai-mcp -p kicad-ai-plugin
cargo test --workspace                         # no KiCad needed
$env:KICAD_LIVE = '1'; cargo test --workspace -- --test-threads=1   # against your KiCad installs
.\scripts\package.ps1                           # release zip, PCM zip, checksums in .\dist
.\scripts\install-plugin.ps1                    # developers: just the plugin, from your build
```

On macOS and Linux (`brew install protobuf` or `apt install protobuf-compiler` gives you `protoc`):

```sh
cargo build --release -p kicad-ai-mcp -p kicad-ai-plugin
cargo test --workspace
./scripts/package.sh                            # release archive and checksums in ./dist
./scripts/test-installer.sh dist                # installs into a sandbox and removes it again
tar -xzf dist/*.tar.gz -C dist && ./dist/thingsvu-tools-v*/install.sh   # install your own build
```

How releases are made: [releasing](docs/releasing.md).

## Roadmap

- **Now:** schematic inspection and editing, readable generated schematics (signal flow left to right, power symbols, wires), reviewing and tidying existing schematics, ERC, netlist export, verified demo circuits, KiCad 10 through the schematic file, and a one-step installer
- **Now (also):** parts, footprints, and BOM review and export
- **Now (also):** reading, DRC, rendering, and reviewing boards, and updating a board from its schematic
- **Now (also):** board outline, placement, routing, pours, and autorouting (optional, with Freerouting)
- **Now (also):** manufacturing outputs (Gerbers, drill, BOM and placement files, STEP) with checks before export, and a mechanical summary of the board
- **Now (also):** editing the board without touching files: ripping up, re-widening, and locking tracks, net classes and design rules, full footprint geometry, reloading a board or schematic that changed on disk, checkpoints you can diff and restore, no-connect flags, power flags, pin swaps, and symbol search, and control over what the autorouter routes and keeps
- **Now (also):** finishing a board: page size and title block, pad and text edits, footprints updated from the library, board text and a silkscreen tidy measured as KiCad draws it, pour islands and per-pad connections, stitching vias, copper pockets per net, angled 3D renders and cropped schematic renders, IPC-2581, ODB++, and IPC-D-356 exports, and a PCBWay preset; part lookups through the pcbparts MCP
- **Now (also):** signal integrity and layout checks: track and pair widths for an impedance from the stackup, differential pairs measured, routed together, and length-matched with meanders, and review findings for signals over ground gaps, sparse stitching, missing return vias, and tracks too narrow for their current
- **Now (also):** hierarchical schematics: sub-sheets built and edited with plans, global and hierarchical labels, sheets used several times with references per instance, read live and from the files, and boards updated from them
- **Now (also):** real parts in the project: a part found through the pcbparts MCP brought into the project's own library as a checked symbol, footprint, and 3D model, ready for circuit plans
- **Now (also):** board setup and long work: the stackup and layer count, custom DRC rules, severities, and predefined sizes written from plans; autorouting, DRC, and exports run in the background with progress, waited on in steps, and cancelled
- **Now (also):** routing driven by what each net class needs: a current, an impedance, a differential pair, a length, or a plane turned into widths per layer and DRC rules, routing that keeps pairs and puts power and impedance classes where their widths hold, and review findings against the intent; parts brought in from the zip a vendor site gives
- **Now (also):** estimates from the routed board: each power rail's DC drop to its loads, the current, heat, and temperature rise of its tracks and vias, and each controlled net's impedance as routed, with review findings when they go over the intent
- **Now (also):** a readiness verdict for the schematic, the board, and the whole design (ready, candidate, blocked, or needs your input) with the tool for each finding, warnings accepted with a reason, a journal in the project of every change and its checks, safety limits for mains, high-voltage, and battery nets, repair plans built from review findings and checked afterwards, and each part's source, checks, and ratings against its rail
- **Now (also):** pours changed in place with their thermal spokes counted as DRC counts them, zones refilled on save, 3D models placed from plans, reference names turned or shrunk to fit, copper layer types, and new boards from an empty folder
- **Now (also):** every sheet of a hierarchical schematic changed from one session: tidied without doubled symbols and kept on its page, wired by pin or coordinates, moved as a whole, with fields set on the whole board in one plan and dashed or coloured boxes
- **Planned (Phase 23):** tested, reusable circuit blocks (an LDO stage, a USB-C sink, I²C pull-ups, decoupling sets), each with a live-tested fixture
- **Planned (21b, [plan](docs/design-depth-plan.md)):** fuller estimates: pours as resistor grids, part heat, via arrays, crosstalk, and a hand-off to SPICE or a field solver
- **Later:** 3D enclosure design driven from your PCB, so the whole embedded product comes together in one workflow

## Project status

thingsvu-tools is in early development and is not ready for production designs yet. The architecture and plan are in [`docs/`](docs/README.md).

AI-generated designs do not replace qualified engineering review. Always review and verify a design before manufacturing it.

## Supported KiCad versions

| KiCad | Support |
|---|---|
| 11 (currently nightly 10.99) | First-class: full schematic and board editing, live and headless (placement, routing, pours, rules, stackup, intent, estimates, readiness, repairs, exports) |
| 10.0.x | Fallback through the files: schematic inspection, ERC, netlist, and editing of schematics no editor has open (each change is checked with `kicad-cli` before it replaces the file); boards read, checked (DRC, review, estimates), rendered, and exported |

## Support

If thingsvu-tools is useful to you, you can support its development by [buying me a coffee](https://buymeacoffee.com/aszy3yb). It helps keep the project independent and moving forward.

## License

thingsvu-tools is free software, licensed under the [GNU General Public License v3.0 or later](LICENSE). thingsvu-tools is an independent project and is not affiliated with or endorsed by the KiCad project.
