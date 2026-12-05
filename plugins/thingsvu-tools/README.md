# thingsvu-tools for KiCad (Claude Code plugin)

This plugin lets Claude design, review, route, and prepare KiCad schematics and boards for manufacturing. It adds:

- the `kicad-ai` MCP server, started from the `kicad-ai-mcp` program the thingsvu-tools installer puts on your machine;
- the `kicad-design` skill, which tells Claude how to use those tools: check what is available first, show every change as a plan, apply it only after you confirm, and report what KiCad's checks said.

It works in Claude Code (terminal, IDE extensions, and the desktop app's Code tab). Claude Desktop's chat and claude.ai use the installer's own setup instead; see the [main README](../../README.md).

## Install

1. Install thingsvu-tools first, so `kicad-ai-mcp` exists on your machine:
   - macOS and Linux: `curl -fsSL https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.sh | bash`
   - Windows (PowerShell): `irm https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.ps1 | iex`
2. In Claude Code:

   ```
   /plugin marketplace add bkrajendra/thingsvu-tools
   /plugin install thingsvu-tools@thingsvu
   ```

3. When asked for **kicad-ai-mcp program**, give the full path the installer printed:
   - macOS: `/Users/<you>/.local/state/thingsvu/kicad-ai/bin/kicad-ai-mcp`
   - Linux: `/home/<you>/.local/state/thingsvu/kicad-ai/bin/kicad-ai-mcp`
   - Windows: `C:/Users/<you>/AppData/Local/thingsvu/kicad-ai/bin/kicad-ai-mcp.exe`

   You can change it later with `/plugin configure thingsvu-tools@thingsvu`.
4. Restart Claude Code and ask: "Call session_status and tell me what KiCad installs you can see."

If the installer already added `kicad-ai` to Claude Code, keeping it is fine: Claude Code starts the program once. Updating thingsvu-tools with the installer updates the program the plugin starts.

## What it runs, reads, and writes

- It runs one program: the `kicad-ai-mcp` you name above. The plugin contains no program of its own and downloads nothing.
- `kicad-ai-mcp` runs on your machine and makes no network calls. It reads and, after you confirm a plan, writes the KiCad project files you point it at; it runs KiCad's `kicad-cli`, or a private KiCad in the background; it keeps logs, editor registrations, and its settings under `~/.local/state/thingsvu/kicad-ai` (Windows: `%LOCALAPPDATA%\thingsvu\kicad-ai`); and it writes checkpoints and a journal of applied changes into the project's `.thingsvu` folder.
- If you set up the optional autorouter, it runs Freerouting, a separate open-source program, on your machine with its network features turned off.

## License

GPL-3.0-or-later. thingsvu-tools is an independent project and is not affiliated with or endorsed by the KiCad project.
