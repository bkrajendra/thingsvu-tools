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
  <a href="#project-status-and-disclaimer"><img alt="Status: pre-alpha" src="https://img.shields.io/badge/status-pre--alpha-orange"></a>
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

## Highlights

- **You stay in control.** Every change is shown as a plan first. Nothing touches your design until you confirm it.
- **Checked by KiCad.** After each change the design is read back from KiCad and checked. A check that couldn't run is reported as such, never as a pass.
- **From schematic to order.** Schematics, BOM, placement, routing, pours, design rules, reviews, and fabrication files.
- **Live, headless, or on a file.** Work in the open KiCad 11 editor with undo, in a private KiCad in the background, or on KiCad 10 files.
- **Local and private.** The server runs on your machine and makes no network calls itself. Part lookups, if you add them, go through [pcbparts](docs/installation.md#install), a separate service.

## Quick start

You need Windows, macOS, or Linux, an AI assistant that supports MCP, and **KiCad 11** (or the 10.99 nightly). **KiCad 10** works through the files, with [fewer features](docs/installation.md#supported-kicad-versions). No administrator rights are needed.

### 1. Install

Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.ps1 | iex
```

macOS and Linux, in a terminal:

```sh
curl -fsSL https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.sh | bash
```

This installs the MCP server and the KiCad plugin, and offers to connect Claude Code and Claude Desktop. You can also [download a release](https://github.com/bkrajendra/thingsvu-tools/releases/latest) and run the installer inside it. Installer options, and what goes where: [installation](docs/installation.md#install).

### 2. Turn on KiCad's API

In KiCad 11: **Preferences → Plugins**, enable the **KiCad API**, then restart KiCad. Skip this if you only work on files.

### 3. Connect your assistant

The installer does this for Claude Code and Claude Desktop. For VS Code, or to add the server by hand, see [connect your assistant](docs/installation.md#connect-your-assistant).

### 4. Try it

Ask your assistant:

> Call `session_status` and tell me what KiCad installs and sessions you can see.

Then, with a schematic that is **not** open in KiCad:

> Open `D:\projects\demo\demo.kicad_sch` with the file provider and build a 3.3 V regulator from 5 V: a fuse, a Schottky diode, an AMS1117-3.3 with decoupling capacitors, and a power LED. Show me the plan first.

More to ask, up to ordering a board: [usage](docs/usage.md).

### Optional: the autorouter

Whole-board autorouting needs [Freerouting](https://github.com/freerouting/freerouting), a separate program the installer can set up for you: [autorouter setup](docs/installation.md#optional-the-autorouter).

To update, run the installer again. To remove everything, see [updating and removing](docs/installation.md#updating-and-removing).

## Documentation

| Page | What is in it |
|---|---|
| [Installation and settings](docs/installation.md) | Installer options, connecting each assistant, the autorouter, settings, updating and removing, supported KiCad versions |
| [Usage](docs/usage.md) | The three ways to work, and examples from a first circuit to fabrication files |
| [Tools](docs/tools.md) | Every tool and what it does |
| [Troubleshooting](docs/troubleshooting.md) | Common problems, error codes, and where the logs are |
| [Building from source](docs/building.md) | Build, test, and package; the components |
| [Roadmap](docs/roadmap.md) | What works now and what is planned |
| [All documentation](docs/README.md) | Architecture, capability matrix, KiCad API notes, releases, and design plans |

If you are reading this from a release archive, these pages are [on GitHub](https://github.com/bkrajendra/thingsvu-tools/tree/main/docs).

## Project status and disclaimer

thingsvu-tools is in early development and is not ready for production designs yet.

AI-generated designs do not replace qualified engineering review. Always review and verify a design before manufacturing it.

thingsvu-tools is an independent project and is not affiliated with or endorsed by the KiCad project. Freerouting is a separate open-source project (GPL-3.0) by its own authors, and thingsvu-tools is not affiliated with it.

## Support

If thingsvu-tools is useful to you, you can support its development by [buying me a coffee](https://buymeacoffee.com/aszy3yb).

## License

thingsvu-tools is free software, licensed under the [GNU General Public License v3.0 or later](LICENSE).
