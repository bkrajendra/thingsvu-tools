#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the macOS or Linux release files from already built binaries (Windows: package.ps1):
#
#   thingsvu-tools-v<version>-<platform>.tar.gz   everything a user needs; install.sh sets it up
#   install.sh                                    the same installer, to run without the archive
#   SHA256SUMS.txt                                checksums of the files in the output folder
#
#   ./scripts/package.sh                                  uses target/release, writes to dist/
#   ./scripts/package.sh --bin-dir target/debug --out-dir dist-test
#   ./scripts/package.sh --platform macos-universal --bin-dir target/universal
#
# <platform> is macos-universal, linux-x64, or linux-arm64 (default: this machine's). The version
# comes from Cargo.toml ([workspace.package]), the same value the release tag uses.
set -euo pipefail

SCRIPTS=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=$(dirname "$SCRIPTS")
BIN_DIR="$REPO/target/release"
OUT_DIR="$REPO/dist"
VERSION=
PLATFORM=
while [ $# -gt 0 ]; do
    case "$1" in
        --bin-dir) BIN_DIR=$2; shift ;;
        --out-dir) OUT_DIR=$2; shift ;;
        --version) VERSION=$2; shift ;;
        --platform) PLATFORM=$2; shift ;;
        *) echo "package.sh: unknown option $1" >&2; exit 2 ;;
    esac
    shift
done

if [ -z "$VERSION" ]; then
    VERSION=$(awk '/^\[workspace\.package\]/{p=1; next} /^\[/{p=0} p && /^version *=/{gsub(/[" ]/,""); sub(/version=/,""); print; exit}' "$REPO/Cargo.toml")
    [ -n "$VERSION" ] || { echo 'no version in Cargo.toml' >&2; exit 1; }
fi
if [ -z "$PLATFORM" ]; then
    case "$(uname -s)-$(uname -m)" in
        Darwin-*) PLATFORM=macos-universal ;;
        Linux-x86_64) PLATFORM=linux-x64 ;;
        Linux-aarch64 | Linux-arm64) PLATFORM=linux-arm64 ;;
        *) echo "unknown platform $(uname -s)-$(uname -m); pass --platform" >&2; exit 1 ;;
    esac
fi

for f in "$BIN_DIR/kicad-ai-mcp" "$BIN_DIR/kicad-ai-plugin"; do
    [ -f "$f" ] || { echo "$f not found; build first: cargo build --release -p kicad-ai-mcp -p kicad-ai-plugin" >&2; exit 1; }
done

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}'
    else shasum -a 256 "$1" | awk '{print $1}'; fi
}

mkdir -p "$OUT_DIR"
OUT_DIR=$(cd "$OUT_DIR" && pwd)
NAME="thingsvu-tools-v$VERSION-$PLATFORM"
STAGING=$(mktemp -d "${TMPDIR:-/tmp}/thingsvu-package.XXXXXX")
trap 'rm -rf "$STAGING"' EXIT
ROOT="$STAGING/$NAME"
mkdir -p "$ROOT/bin" "$ROOT/plugin/icons"
cp "$BIN_DIR/kicad-ai-mcp" "$BIN_DIR/kicad-ai-plugin" "$ROOT/bin/"
chmod 755 "$ROOT/bin/"*
# The manifest names the Windows executable; here the plugin has no .exe.
sed 's/"kicad-ai-plugin\.exe"/"kicad-ai-plugin"/' "$REPO/plugin-package/plugin.json" >"$ROOT/plugin/plugin.json"
grep -q '"kicad-ai-plugin\.exe"' "$ROOT/plugin/plugin.json" && { echo 'plugin.json still names the .exe' >&2; exit 1; }
cp "$REPO"/plugin-package/icons/*.png "$ROOT/plugin/icons/"
cp "$SCRIPTS/install.sh" "$SCRIPTS/uninstall.sh" "$ROOT/"
chmod 755 "$ROOT/install.sh" "$ROOT/uninstall.sh"
cp "$REPO/README.md" "$REPO/LICENSE" "$ROOT/"
printf '%s\n' "$VERSION" >"$ROOT/VERSION.txt"

ARCHIVE="$OUT_DIR/$NAME.tar.gz"
rm -f "$ARCHIVE"
# No macOS extended attributes in the archive (they show up as ._ files on Linux).
COPYFILE_DISABLE=1 tar -czf "$ARCHIVE" -C "$STAGING" "$NAME"

cp "$SCRIPTS/install.sh" "$OUT_DIR/install.sh"
chmod 755 "$OUT_DIR/install.sh"

# --- Checksums --------------------------------------------------------------------------------
(
    cd "$OUT_DIR"
    for f in *; do
        [ -f "$f" ] && [ "$f" != SHA256SUMS.txt ] || continue
        printf '%s  %s\n' "$(sha256 "$f")" "$f"
    done | LC_ALL=C sort -k2 >SHA256SUMS.txt
)

echo "Packaged thingsvu-tools $VERSION ($PLATFORM) into $OUT_DIR"
ls -l "$OUT_DIR" | sed 1d | awk '{printf "  %-52s %12s bytes\n", $NF, $5}'
