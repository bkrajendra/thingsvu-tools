# Installation and settings

Everything about installing, connecting, configuring, updating, and removing thingsvu-tools. The short version is in the [README](../README.md#quick-start).

Windows, macOS (Apple silicon and Intel), and Linux (x64 and arm64). You need **KiCad 11** (or the 10.99 nightly) for live editing, or **KiCad 10** for the file mode, and an AI assistant that supports MCP. No administrator rights or `sudo` are needed: everything is installed under your user profile.

## Install

### Windows

**Option A — download.** Get `thingsvu-tools-v<version>-windows-x64.zip` from the [latest release](https://github.com/bkrajendra/thingsvu-tools/releases/latest), extract it, and run `install.ps1` (right-click → **Run with PowerShell**).

**Option B — one line.** In PowerShell:

```powershell
irm https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.ps1 | iex
```

### macOS and Linux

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

The one-line installers download the newest release, check it against its published checksum, and install it. Read the scripts first if you like ([install.ps1](../scripts/install.ps1), [install.sh](../scripts/install.sh)).

The installer:

1. puts the MCP server in `%LOCALAPPDATA%\thingsvu\kicad-ai\bin\kicad-ai-mcp.exe` (Windows) or `~/.local/state/thingsvu/kicad-ai/bin/kicad-ai-mcp` (macOS and Linux);
2. installs the **KiCad AI** plugin into your KiCad 11 plugin folder — `Documents\KiCad\<version>\plugins` on Windows, `~/Documents/KiCad/<version>/plugins` on macOS, `~/.local/share/kicad/<version>/plugins` on Linux (and the Flatpak's folder if you use it). KiCad 10 cannot run schematic plugins, so it is skipped there;
3. offers to add the server to **Claude Code** and **Claude Desktop** (it keeps a backup of any settings file it changes);
4. offers to add the **pcbparts MCP** (`https://pcbparts.dev/mcp`), the parts-lookup service the assistant uses to fill in part numbers. It is a separate free service; the part values and packages your assistant searches for are sent to it. Claude Code gets it added with `claude mcp add --transport http pcbparts https://pcbparts.dev/mcp`; for Claude Desktop add the same address under Settings → Connectors → Add custom connector;
5. tells you what to do next.

Useful options: `-Yes` (answer yes to everything), `-NoPlugin`, `-SkipClients`, `-NoPartsLookup` (do not offer the pcbparts MCP), `-KicadVersion 11.0`, `-Version 0.1.0`. The shell installer takes the same options spelled `--yes`, `--no-plugin`, `--skip-clients`, `--no-parts-lookup`, `--kicad-version 11.0`, `--version 0.1.0` (see `./install.sh --help`); with the one-line form, pass them after `bash -s --`, for example `curl -fsSL … | bash -s -- --yes`.

## Turn on KiCad's API (KiCad 11, live editing)

In KiCad: **Preferences → Plugins**, enable the **KiCad API**, then restart KiCad. If you only use the file mode, skip this.

## Connect your assistant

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

Add `"--read-only"` to the arguments to let the assistant look but never change anything. Add `"--tools", "schematic,board"` to offer only some groups of tools, or `"--tools", "review"` for an assistant that only reviews; the groups are in [tools.md](tools.md#only-some-of-the-tools).

**Claude Code plugin (optional).** The repository is also a Claude Code plugin marketplace. The plugin adds the `kicad-design` skill (how Claude should use these tools: plans first, your OK before anything changes, checks after) and starts the server the installer put on your machine. Install thingsvu-tools first, then in Claude Code:

```
/plugin marketplace add bkrajendra/thingsvu-tools
/plugin install thingsvu-tools@thingsvu
```

When asked, give the path of `kicad-ai-mcp` (the installer prints it). If the installer already added `kicad-ai` to Claude Code, keep it: Claude Code starts the server once either way. Details: [plugin README](../plugins/thingsvu-tools/README.md).

## Optional: the autorouter

To let the assistant route a whole board at once, set up [Freerouting](https://github.com/freerouting/freerouting) (a separate open-source program; not affiliated with thingsvu-tools). One step:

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

## Optional: settings

The same `config.json` takes three more settings. `"journal": false` stops the server writing each project's journal (`.thingsvu/journal.jsonl`; also `--no-journal` or `THINGSVU_JOURNAL=off`); it is on by default and meant to be committed with the project. `"derating"` changes how far under their ratings parts must work in `bom_review`: `{"capacitor": 1.5, "capacitor_tantalum": 2.0, "fuse": 1.25, "ferrite": 1.25, "resistor_power": 2.0}` are the defaults. Freerouting runs as a separate process for each plan, with its GUI, API server, and usage reporting turned off, so nothing leaves your machine.

`"viewer": true` shows every applied change in [Tamra](https://github.com/bkrajendra/Tamra), a separate read-only viewer for KiCad projects, also before it is saved (also `--viewer`, or `THINGSVU_VIEWER=on`). It is off by default. Start Tamra on the project yourself; the server finds it within five seconds. Nothing is sent to another machine, and a viewer that is slow or stopped has no effect on the tools.

## Updating and removing

- **Update:** run the installer again (a newer release replaces the old files). Close your assistant first if it holds the server open.
- **Remove:** run `%LOCALAPPDATA%\thingsvu\kicad-ai\uninstall.ps1` on Windows, or `~/.local/state/thingsvu/kicad-ai/uninstall.sh` on macOS and Linux. It removes the server, the plugin, registrations, logs, and the assistant entries the installer added, and nothing else. Your schematics and KiCad's own settings are never touched.

## Supported KiCad versions

| KiCad | Support |
|---|---|
| 11 (currently nightly 10.99) | First-class: full schematic and board editing, live and headless (placement, routing, pours, rules, stackup, intent, estimates, readiness, repairs, exports) |
| 10.0.x | Fallback through the files: schematic inspection, ERC, netlist, and editing of schematics no editor has open (each change is checked with `kicad-cli` before it replaces the file); boards read, checked (DRC, review, estimates), rendered, and exported |
