# Documentation

For a quick start, see the main [README](../README.md).

## Using it

| Document | What it is |
|---|---|
| [installation.md](installation.md) | Installing, connecting an assistant, the autorouter, settings, updating and removing, supported KiCad versions |
| [usage.md](usage.md) | The three ways to work, and examples from a first circuit to fabrication files |
| [tools.md](tools.md) | Every tool and what it does |
| [troubleshooting.md](troubleshooting.md) | Common problems, error codes, and logs |
| [roadmap.md](roadmap.md) | What works now and what is planned |

## How it is built

| Document | What it is |
|---|---|
| [architecture.md](architecture.md) | **Start here.** The current component and crate diagrams, the editor registration flow, how plans are made and applied, the release pipeline, and what changed from the original plan |
| [capability-matrix.md](capability-matrix.md) | What each kind of session (`headless`, `gui`, `file`) can do, and which backend serves it |
| [kicad-api-compatibility.md](kicad-api-compatibility.md) | Pinned KiCad builds, the proto commit, `kicad-cli` differences, and everything observed while probing KiCad 10 and 11 |
| [building.md](building.md) | Building, testing, and packaging from source; the components |
| [releasing.md](releasing.md) | How a release is made (the Cargo version drives the tag) and what is published |
| [pcb-and-bom-plan.md](pcb-and-bom-plan.md) | The plan for parts, footprints, BOM, and PCB tools (Phases 10 to 13): goals, what KiCad allows, decisions for review, and risks |
| [workflow-gaps-plan.md](workflow-gaps-plan.md) | The plan for Phases 13b to 16 (fixes carried over from earlier phases first, then Phases 14 to 16): the gaps an assistant hit building a whole board, what already covers some of them, every candidate tool prioritised, and decisions for review |
| [design-depth-plan.md](design-depth-plan.md) | The plan for Phases 17 to 21: hierarchical sheets and scoped nets, real parts into a project library, stackup and rules write, long operations that can be waited on and cancelled, intent-driven routing, and electrical and thermal estimates, with decisions for review (X1 to X10) |
| [readiness-plan.md](readiness-plan.md) | Phase 22 (built, v0.17.0): a readiness verdict (ready, candidate, blocked, needs input), a project journal of every applied plan, safety limits as intent, repair plans from findings, and part identity and ratings, with the decisions taken (Y1 to Y6) |
| [tasks.md](tasks.md) | Phase-by-phase task list, with the decisions and workarounds that need the project owner's review |
| [kicad-ai-mcp-design-plan.md](kicad-ai-mcp-design-plan.md) | The design plan: reasoning, requirements, tool contracts, test plan, and risks. Written before the code; where it differs from [architecture.md](architecture.md), the architecture page is right |
| [examples/](examples/) | Circuit descriptions used as test fixtures: a two-resistor chain, a 3.3 V regulator, an NE555 blinker |

Other files that matter:

- `plugin-package/plugin.json` is the KiCad 11 plugin manifest. It uses a plugin-relative entrypoint, because KiCad skips absolute ones, and is valid against the plugin schema shipped with the pinned KiCad build.
- `scripts/` holds the installer and uninstaller (shipped in the release zip), the packaging and installer test scripts, and the developer scripts.
