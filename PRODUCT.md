# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Stack

Static HTML, CSS, and a little JavaScript for the landing page, in `site/`, published to GitHub Pages by a GitHub Actions workflow. No build tools or dependencies (owner's choice, 1 Dec 2026).

## Users

Professional hardware engineers who know KiCad well and work with an AI assistant (Claude, Codex, or another MCP client). They want an AI collaborator that edits real KiCad projects under their control: every change shown first, checked by KiCad, and reversible. The landing page speaks to them first.

## Product Purpose

thingsvu-tools is an MCP server for KiCad. It lets an AI assistant read, create, and edit schematics and boards (placement, routing, pours, rules, stackup, exports) through KiCad itself, so that a prompt can become a checked, manufacturable board. Success is an engineer trusting the result enough to order the board after their own review.

## Positioning

- Deterministic: the assistant describes changes as plans; the server writes them, never the model editing `.kicad_*` files by hand.
- Verified by KiCad: every applied plan is read back from KiCad and checked (ERC, DRC before and after), and a check that could not run is reported as not run, never as passing.
- Human in the loop: nothing changes until the user confirms a plan; live editing in the KiCad 11 editor with undo; checkpoints to restore.
- Design intent: what each net class needs (current, impedance, pairs, length, high voltage) becomes per-layer widths and DRC rules with their formulas; estimates of drop, heat, and routed impedance.
- Readiness: one verdict (ready, candidate, blocked, needs input) per stage and overall; repair plans checked afterwards; a project journal of every change.

## Operating Context

The user runs KiCad 11 (nightly 10.99) or 10.0 on Windows or Linux and an AI assistant with MCP. Three ways to work: live in the editor (`gui`), a private headless KiCad (`headless`), or the files with `kicad-cli` checks (`file`). Optional: Freerouting for whole-board autorouting; the pcbparts MCP for part lookups (a separate service). The server makes no network calls itself.

## Capabilities and Constraints

- Release downloads: Windows x64 zip (with installer and KiCad plugin) and Linux x64 tarball on GitHub Releases. No macOS build; macOS visitors build from source (cargo).
- Install on Windows in one PowerShell line: `irm https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.ps1 | iex`.
- Version at the time of writing: 0.23.0. Early development, not ready for production designs; AI-generated designs do not replace qualified engineering review.
- License GPL-3.0-or-later. Repository: https://github.com/bkrajendra/thingsvu-tools. Support: https://buymeacoffee.com/aszy3yb.

## Brand Commitments

Name: thingsvu-tools (lowercase). Voice of the README: plain, specific, honest about limits; says what was checked and what was not.

## Evidence on Hand

- README examples ("Try it"), `docs/usage.md`, and the other docs in `docs/`.
- Live-tested flows on the regulator board fixture (`tests/fixtures/v11/regulator-board`): outline, placement, autoroute, repair, readiness.
- No testimonials, users, benchmarks, or press exist; none may be invented. No screenshots are committed yet.

## Product Principles

1. Show, then change: every change is a plan the engineer sees first.
2. KiCad is the judge: claims of correctness come from KiCad's own checks, never the model.
3. Say what was not checked as plainly as what was.
4. Keep the engineer in charge: their editor, their undo, their decision to order.
