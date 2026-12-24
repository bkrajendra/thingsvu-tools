# Troubleshooting

| Problem | What to do |
|---|---|
| No **KiCad AI: connect** button | Restart KiCad after installing. The plugin must be in `<KiCad user folder>/<version>/plugins/com.thingsvu.kicad-ai`: `Documents\KiCad` on Windows (your Documents folder may be redirected, e.g. to OneDrive; the installer handles that), `~/Documents/KiCad` on macOS, `~/.local/share/kicad` on Linux. It needs KiCad 11 or the 10.99 nightly, and the button appears in the Schematic Editor. If KiCad has not run yet, start it once and run the installer again |
| `session_status` shows no editors | Enable the KiCad API in Preferences → Plugins, restart KiCad, then press the button again |
| No KiCad install is found on macOS | macOS may be asking whether the assistant's app may open your Documents folder, and `kicad-cli` waits for the answer. Allow it, then ask for `session_status` without a session, or repeat what failed: calls that need KiCad look for it again until it is found, without a restart |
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
