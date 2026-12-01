# Plan: readiness, evidence, safety limits, repair plans, and part identity (Phase 22)

Status: planned and built 1 Dec 2026, released as v0.17.0. The project owner took the recommended choice for each of Y1 to Y6, with the refinements listed under [Decisions](#decisions). The task list, with a review note per task, is in [tasks.md](tasks.md), Phase 22. This page holds the reasoning: what each piece is for, what already exists, how it fits, and the decisions.

## Why

Every tool already reports honestly what it did: `ok`, `result_state` (`done`, `partial`, `rejected`, `unknown`, `not_run`), provenance, error codes, and findings with stable codes. A check that could not run is never a pass. What is missing is one level up:

- **No verdict.** An assistant asked "is this board ready to order?" has to read several reviews and decide itself. Nothing says ready, almost ready, blocked, or "I need you to tell me something first".
- **No record.** What each applied plan checked, assumed, and skipped is in the conversation and nowhere else. The next session, or another person, cannot see why the board is the way it is.
- **No stop on danger.** A mains or high-voltage net is routed at the same clearances as a 3.3 V signal unless someone notices.
- **Findings do not become fixes.** Each finding names the tool that fixes it, but an assistant must work out the plan; there is no bounded, checked repair step.
- **Parts lose where they came from.** A part imported from a vendor zip and checked with `lib_check` looks the same in the BOM as one typed in by hand, and nothing checks a capacitor's voltage against its rail.

## The five pieces

| | Piece | Size | Value |
|---|---|---|---|
| G1 | **Readiness verdict**: `ready`, `candidate`, `blocked`, `needs_input` for the schematic, the board, and the design as a whole, with the stage, the blocking codes, the tool that fixes each, and whether retrying can help | S to M | Highest: the answer an assistant most needs, built on what the reviews already find |
| G2 | **Project journal**: every applied plan recorded in the project (what changed, the checks before and after, what was assumed and skipped, where the data came from), and reviews when asked | M | High: the design's history survives the conversation |
| G3 | **Safety limits as intent**: a `high_voltage` intent kind giving clearances (and creepage where KiCad checks it) as DRC rules; nets and parts that look like mains, high voltage, or a battery stop the verdict at `needs_input` until declared | M | High: the one place a confident guess is dangerous |
| G4 | **Repair plans**: `pcb_repair_plan` and `sch_repair_plan` turn findings into plans from the existing tools, only for fixes whose result is fully determined, applied as one step, then checked again | M | Medium to high: fewer round trips, and "fixed" only when a re-check says so |
| G5 | **Part identity and ratings**: where each part came from and what was checked, kept on the symbol; `PART_UNVERIFIED`, `PART_CHANGED`, and `RATING_LOW` (a capacitor's voltage, a fuse's current) in `bom_review` and the verdict | S to M | Medium: closes the loop from import to order |

Tested, reusable circuit blocks (an LDO stage, a USB-C sink, I²C pull-ups, decoupling sets, each with a live-tested fixture) are the natural next step after this, as Phase 23, planned on its own. The full estimates (21b) stay planned as before.

```mermaid
flowchart LR
    REV["sch_review / pcb_review /<br/>bom_review / estimates"] --> REG["findings.rs<br/>code → stage, severity,<br/>fix tool, retry"]
    HAZ["hazard detection<br/>nets, parts"] --> REG
    ID["part identity<br/>and ratings"] --> REG
    REG --> VER["readiness verdict<br/>ready / candidate /<br/>blocked / needs_input"]
    REG --> REP["sch_ / pcb_repair_plan<br/>plans from existing tools"]
    REP -->|"apply, then review again"| REV
    APPLY["every *_apply_plan"] --> JOUR[".thingsvu/journal.jsonl<br/>checks, assumptions,<br/>provenance, hashes"]
    VER --> JOUR
    INT["intent: high_voltage"] -->|"clearance, creepage rules"| DRC["KiCad DRC"]
    DRC --> REV
```

## What already exists

| Piece | Already there | What is missing |
|---|---|---|
| G1 | `result_state` with `not_run`; review findings with codes and severities in `sch_review`, `pcb_review` (layout, intent, estimates), `bom_review`, `sch_footprint_plan`, `lib_check`; `pcb_fab_package` refuses to export until its checks pass; DRC hints name the tool to use | One place that maps every code to its stage, its fix tool, and whether retrying helps; a verdict from all of them; a design-level answer across schematic, parts, and board |
| G2 | Checkpoints (`.thingsvu/checkpoints/`) keep copies of the files; `.thingsvu/intent.json` keeps intent and what was derived; apply results carry DRC before and after, verification, and provenance | A durable record of each apply and its evidence; the defaults a plan chose (`assumed`) and the checks it skipped, said in the plan and kept |
| G3 | Intent kinds power, impedance, diff_pair, length, plane, default; custom rules with `thingsvu:` names; DRC reads them | A kind for voltage; IPC-2221 clearances; detection of nets and parts that need it; a stop when it is missing |
| G4 | Plans for most fixes: `sch_footprint_plan`, `sch_declutter_plan`, `sch_annotate_plan`, `pcb_silk_tidy_plan`, `pcb_footprint_update_plan` (`mismatched: true`), `pcb_track_edit_plan` (widths, clean-ups), `pcb_intent_plan` (stale rules) | Turning findings into those plans in one step, with a bound, and a re-check that decides what is fixed |
| G5 | `lib_import_plan` checks pins against pads and the package and knows where a part came from (library, text, zip); `sch_set_fields_plan` writes MPN and supplier fields; `bom_review` lists what an order lacks | That knowledge written to the symbol; a later edit detected; ratings read from fields and values and checked against rail voltages and currents |

## Design

### G1: the readiness verdict (22.1)

A finding registry in `kicad-domain` (`findings.rs`): every code any tool emits, with its stage (`schematic`, `parts`, `placement`, `routing`, `rules`, `fabrication`, `safety`), its weight (`blocks`, `warns`, `informs`), the tool that fixes it, and `retry`: `after_fix` (a plan exists), `after_change` (a design decision), or `ask_user` (needs information). A unit test fails when a tool emits a code the registry does not know, so the registry cannot drift.

The verdict:

| Verdict | When |
|---|---|
| `ready` | Every check of the stage ran (none `not_run`), no `blocks`, no `warns` left unaccepted |
| `candidate` | Usable, but warnings remain, a check did not run (for example the return path check in a file session), or a figure is only an estimate |
| `blocked` | At least one `blocks` finding (DRC errors, unrouted connections, a missing footprint); each listed with its stage, code, fix tool, and retry |
| `needs_input` | Something only the user can answer: an undeclared hazard (G3), a rail with no current, a part with no value |

`sch_review`, `pcb_review`, `bom_review`, and `pcb_fab_package` gain a `readiness` block. A new read-only tool, `design_readiness`, runs them for a project and gives one verdict per stage and one overall (the worst), with the next three things to do. Warnings can be accepted by the user, by code and object, in `.thingsvu/accepted.json` (with who and why, Y1); an accepted warning stays listed as accepted.

### G2: the project journal (22.2)

`.thingsvu/journal.jsonl`, one JSON line per applied plan: time, tool, plan id, a summary of the change, the checks run and their `result_state`, DRC or ERC counts before and after, verification, provenance (KiCad version, provider, session), the project files' hashes before and after, the checkpoint if one was taken, and two new lists every plan gives: `assumed` (defaults the server chose: a width from the net class, a placement heuristic, the copper temperature) and `skipped` (checks that could not run, and why). Reviews, estimates, and verdicts are added with `record: true`. A tool, `journal_list`, reads it back (filters by tool, date, object). The file is append-only, rotated at 5 MB, and on by default (Y2).

### G3: safety limits as intent (22.3)

A new intent kind, `high_voltage`: `volts` (peak working), `ac` or `dc`, and `where` (`external_uncoated`, `external_coated`, `internal`). It derives, from IPC-2221 Table 6-1 (B1 internal, B2 external uncoated, A5 or B4 coated), the clearance between the class and every other net, as a `thingsvu:<class>:clearance` custom rule, and a creepage rule where the KiCad build checks creepage (probed in 22.0). The derivation shows the table row it used, as the other intent kinds do.

Detection, in `kicad-domain` (`hazards.rs`): net names (`AC`, `L`, `N`, `MAINS`, `VAC`, `HV`, a voltage of 50 V or more in the name), parts (X and Y capacitors, varistors, mains connectors and fuse holders, transformers, relays switching mains, optocouplers bridging two grounds), and batteries (`VBAT`, `BAT`, cell holders, charger parts). A suspected hazard with no `high_voltage` intent (or, for a battery, no `battery` intent saying it is protected) gives `HAZARD_UNDECLARED` and a `needs_input` verdict. The user can declare a net safe (`low_voltage`, with a reason); that is kept in the intent and the journal. The tools never claim that a design is safe; the verdict says what was checked.

### G4: repair plans (22.4)

`sch_repair_plan` and `pcb_repair_plan` take finding codes (default: those of a fresh review) and return one plan built from the existing tools, only for codes whose fix is determined:

| Finding | Repair |
|---|---|
| A footprint missing where the symbol names exactly one library footprint | `sch_footprint_plan` |
| Overlapping text | `sch_declutter_plan` |
| Unannotated or repeated references | `sch_annotate_plan` |
| Silkscreen on pads or off the board | `pcb_silk_tidy_plan` |
| A footprint that differs from its library | `pcb_footprint_update_plan` (`mismatched: true`) |
| Intent rules stale | `pcb_intent_plan` (no arguments) |
| A track narrower than its intent | `pcb_track_edit_plan` `set_width`, only where the wider track keeps its clearance |
| Dangling vias, zero-length tracks, duplicates | `pcb_track_edit_plan` clean-ups |

Everything else (DRC clearance errors, unrouted connections, overlaps) is listed as not repairable automatically, with the tool to use. Repairs never touch locked items. The plan is applied with the usual apply; then the review runs again and the result says, per finding, `fixed` (gone), `remaining`, or `new`. One round by default, at most three (`rounds`), stopping when a round fixes nothing (Y4).

### G5: part identity and ratings (22.5)

Two hidden fields written through plans only: `thingsvu_source` (`library:<lib>`, `zip:<file name>`, `text`, `pcbparts:<part number>`) and `thingsvu_check` (the `lib_check` result, the date, and a hash of the symbol's pins and the footprint's pads). `lib_apply_plan` and `sch_set_fields_plan` (with a lookup) write them; `bom_review` reports `PART_UNVERIFIED` (no record) and `PART_CHANGED` (the hash differs now).

Ratings: a part's voltage, power, and current from its fields (`Voltage`, `Power`, `Current`) or its value (`10u 16V`, `0603 1/10W`); a rail's voltage from its name (`+3V3`, `+5V`, `12V`) or its intent; its current from its intent. `RATING_LOW` when a capacitor's voltage is under the derating factor times its rail's, or a fuse's or ferrite's current under its rail's amps (Y5). A part with no rating found says so (`RATING_UNKNOWN`, informs only).

## Tasks

| | Task | Notes |
|---|---|---|
| 22.0 | Probe: KiCad's creepage constraint in custom rules on the pinned build; a hidden field written over the API and in the file; the size of a journal line on a large apply | Records findings in kicad-api-compatibility.md |
| 22.1 | Finding registry and verdict; `readiness` in the four tools; `design_readiness`; accepted warnings | G1 |
| 22.2 | `assumed` and `skipped` in plans; the journal written by every apply; `record: true`; `journal_list` | G2 |
| 22.3 | `high_voltage` and `battery` intent, clearance and creepage rules, hazard detection, `HAZARD_UNDECLARED`, `low_voltage` declarations | G3 |
| 22.4 | `sch_repair_plan`, `pcb_repair_plan`, re-check and per-finding result | G4 |
| 22.5 | Identity fields, `PART_UNVERIFIED`, `PART_CHANGED`, ratings and `RATING_LOW` | G5 |
| 22.6 | Tool guidance: server instructions lead with `design_readiness` for "is it done?" and with repair plans for findings | |
| 22.7 | Tests, docs, release (v0.17.0) | |

**Exit criteria.** On the regulator board: the verdict is `blocked` while it is unrouted, with the routing stage, the codes, and the tools to use; a repair plan fixes silkscreen on pads and stale intent, and the re-check marks them fixed; routed and DRC-clean it is `candidate` with its warnings listed, and `ready` once they are fixed or accepted; the journal holds every apply with its checks, assumptions, and DRC before and after; a net named `AC_L` makes the verdict `needs_input` until a `high_voltage` intent gives a clearance that DRC enforces; a 6.3 V capacitor on a 5 V rail is `RATING_LOW`; an imported part shows where it came from, and editing its footprint makes it `PART_CHANGED`.

## Decisions

Taken by the project owner on 1 Dec 2026: the recommended choice for each, with these refinements.

| | Decision | Taken |
|---|---|---|
| Y1 | What `ready` means | Strict: every check of the stage ran, no blocking findings, and every warning fixed or accepted. Accepting is per code and object, with a reason and who, kept in `.thingsvu/accepted.json`, listed in every verdict. **Refinements:** an acceptance lapses when its object changes (a part's symbol, value, footprint, place, side, or turn; a net's tracks and vias), and is then listed as lapsed; findings that only inform (`RATING_UNKNOWN`, `PART_UNVERIFIED`) never stop `ready`. Blocking findings cannot be accepted, and hazards are declared, not accepted |
| Y2 | The journal | On by default, `.thingsvu/journal.jsonl`, append-only, meant to be committed with the project; `"journal": false` in config.json, `--no-journal`, or `THINGSVU_JOURNAL=off` turns it off. **Refinements:** an entry holds a summary, the checks and DRC counts before and after, and a hash of the plan as shown, not the plan; at 5 MB it moves to `journal.1.jsonl`; reviews and estimates are recorded only with `record: true` |
| Y3 | Hazard detection | A heuristic that stops at `needs_input`, never refuses an edit, and never says a design is safe. **Triggers:** net names with AC, MAINS, LINE, LIVE, NEUTRAL, VAC, a net named L or N, HV, a voltage of 50 V or more in the name; varistors, X and Y capacitors, mains connectors and AC-DC modules, transformers, isolators between two grounds; batteries (VBAT, BAT, CELL, battery holders, chargers). One declaration per net clears it: a `high_voltage` class, a `battery` declaration, or `low_voltage` with a reason |
| Y4 | Repair scope | Only the determined fixes in the table; never locked items; one round by default, three at most, stopping when a round fixes nothing; "fixed" only from the review afterwards. **Refinement:** repairs never move parts or route; such findings are listed with their tool |
| Y5 | Derating | Ceramic and aluminium capacitors rated at least 1.5 × the rail voltage, tantalum and polymer 2 ×; fuses and ferrites at least 1.25 × the rail current. **Refinement:** resistor power at least 2 × what it dissipates, where that is known (across a rail and ground, V²/R; between two rails with intent currents, I²R). `"derating"` in config.json changes any factor. Below the rail itself is `RATING_EXCEEDED` (blocks) |
| Y6 | Identity fields | `thingsvu_source` and `thingsvu_check`, hidden, written only by the tools (`lib_apply_plan` on the library symbol, `sch_set_fields_plan` with `source` for a lookup's answers), never on parts the user did not touch through a plan; `sch_set_fields_plan` refuses them as fields. They are left out of the BOM's columns |

## Risks

| Risk | Impact | Mitigation |
|---|---|---|
| The verdict reads as a guarantee | Boards ordered on `ready` with problems no check covers | The verdict lists what was checked and what was not; the docs and the result say it is about our checks, not the design's fitness; safety is `needs_input` until declared |
| The registry drifts from the codes tools emit | Wrong stage or fix tool | A unit test over every code the tools can emit |
| Hazard heuristics miss a mains net | Wrong clearances | Detection is a help, not a guarantee (said in the result); the `high_voltage` intent works without detection |
| A repair makes things worse | New DRC errors | Each repair is a normal plan with DRC before and after; the re-check reports `new` findings; one round by default |
| The journal grows or holds sensitive paths | Large or leaky project files | Rotation at 5 MB; paths relative to the project; a setting turns it off |
| Rating parsing misreads values | False `RATING_LOW` | Fields first, values second; unknown ratings only inform; every finding shows what was read |
