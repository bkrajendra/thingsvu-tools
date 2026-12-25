# Releasing

A release is made by changing the version in `Cargo.toml` and pushing to `main`. Nothing else is needed.

## How it works

The release workflow ([.github/workflows/release.yml](../.github/workflows/release.yml)) runs on every push to `main` and reads `version` from `[workspace.package]` in `Cargo.toml`. The git tag is always `v<version>`.

- **The tag already exists:** nothing happens. Ordinary pushes do not release.
- **The tag is new:** the workflow runs the tests on each platform, builds the Windows, macOS (universal: Apple silicon and Intel), Linux x64, and Linux arm64 binaries, builds the packages, smoke-tests each installer in a sandbox, then creates the tag and the GitHub release with all files attached and a `SHA256SUMS.txt`.
- Only a version with a suffix (`0.2.0-rc.1`) is published as a **pre-release**; every other version, 0.x included, is a full release and shows as the latest.

The tag is created by the release itself, on the commit that was pushed. There is no separate step to tag by hand, and a tag that exists is never moved or recreated.

## To release

1. Pick the next version (semantic versioning; the project is `0.x` until it is declared stable).
2. Change `version` under `[workspace.package]` in `Cargo.toml`. All crates share it.
   Change `version` in `plugins/thingsvu-tools/.claude-plugin/plugin.json` to the same value: Claude Code offers plugin users an update only when it changes, and CI fails when the two differ.
3. Run `cargo build` so `Cargo.lock` follows, and commit both.
4. Update the Phase notes in [tasks.md](tasks.md) if the release closes a phase.
5. Push to `main`. Watch **Actions > Release**.

If a run fails after building but before publishing, re-run it (**Actions > Release > Run workflow**); no tag was created yet. If the release exists but a file is wrong, fix the problem and release the next version: published versions are not replaced.

## What is published

| File | What it is |
|---|---|
| `thingsvu-tools-v<version>-windows-x64.zip` | `bin\kicad-ai-mcp.exe`, `bin\kicad-ai-plugin.exe`, the plugin manifest and icons, `install.ps1`, `uninstall.ps1`, README, LICENSE, `VERSION.txt` |
| `install.ps1` | The installer on its own: downloads the newest release, checks it against `SHA256SUMS.txt`, installs |
| `thingsvu-kicad-ai-pcm-v<version>.zip` | The plugin for KiCad's Plugin and Content Manager (**Install from File**); metadata follows the [PCM schema](https://go.kicad.org/pcm/schemas/v1). Experimental: see below |
| `thingsvu-tools-v<version>-macos-universal.tar.gz` | `bin/kicad-ai-mcp`, `bin/kicad-ai-plugin` (each with arm64 and x86_64 code, joined with `lipo`), the plugin manifest (entrypoint without `.exe`) and icons, `install.sh`, `uninstall.sh`, README, LICENSE, `VERSION.txt` |
| `thingsvu-tools-v<version>-linux-x64.tar.gz`, `…-linux-arm64.tar.gz` | The same for Linux |
| `install.sh` | The macOS / Linux installer on its own: picks the archive for the machine, checks it against `SHA256SUMS.txt`, installs |
| `SHA256SUMS.txt` | SHA-256 of every file above |
| `SHA256SUMS.txt.minisig` | The [minisign](https://jedisct1.github.io/minisign/) signature of the checksums. [Tamra](https://github.com/bkrajendra/Tamra) checks it before it installs these tools |

## The signing key

The release signs `SHA256SUMS.txt` with the same key as Tamra's releases. It comes from the GitHub environment `release` of this repository, which only `main` may use, with the secrets `UPDATE_KEY` (the contents of the minisign secret key file) and `UPDATE_KEY_PASSWORD`. Without them the release stops before it publishes anything.

## Building the packages locally

```powershell
cargo build --release -p kicad-ai-mcp -p kicad-ai-plugin
.\scripts\package.ps1                              # writes .\dist
.\scripts\test-installer.ps1 -DistDir .\dist       # installs into a sandbox and removes it again
```

On macOS or Linux:

```sh
cargo build --release -p kicad-ai-mcp -p kicad-ai-plugin
./scripts/package.sh                               # writes ./dist (platform: this machine's)
./scripts/test-installer.sh dist                   # installs into a sandbox and removes it again
```

`package.ps1` and `package.sh` take the version from `Cargo.toml`, the same value the release uses. `package.sh --platform macos-universal --bin-dir <folder>` packages binaries built elsewhere, as the release does after `lipo`.

## Known gaps

- **The PCM package has not been installed through KiCad's Plugin and Content Manager.** Its layout and metadata follow the published schema, but where KiCad 11 looks for an API plugin installed that way has not been confirmed. The installer's plugin folder (`Documents\KiCad\<version>\plugins`) is the tested path.
- **Binaries are not code-signed or notarized.** Windows SmartScreen may warn when you run them, and macOS Gatekeeper blocks files a browser downloaded until their quarantine is cleared (`install.sh` does that for what it installs); checking the SHA-256 against `SHA256SUMS.txt` shows the download is the published one.
- **The plugin on macOS and Linux has been smoke-tested, not yet run live from KiCad 11 on those systems.** Its paths follow KiCad's (`~/Documents/KiCad/<version>/plugins`, `~/.local/share/kicad/<version>/plugins`), and it confirms a connection with a desktop notification instead of the Windows message box.
- **The PCM package is Windows-only.**
