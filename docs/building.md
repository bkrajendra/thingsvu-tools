# Building from source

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

How releases are made: [releasing](releasing.md).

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

More detail: [architecture](architecture.md).
