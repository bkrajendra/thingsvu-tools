#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Smoke test for the macOS / Linux release package and its installer, run in a sandbox (a temporary
# KiCad folder, data folder, and Claude Desktop settings), so nothing on the machine is touched.
# Needs python3 (for a local stand-in of GitHub's release server).
#
#   ./scripts/package.sh --bin-dir target/debug --out-dir dist-test
#   ./scripts/test-installer.sh dist-test
set -euo pipefail

DIST=${1:?usage: test-installer.sh <dist folder>}
DIST=$(cd "$DIST" && pwd)
ARCHIVE=$(ls "$DIST"/thingsvu-tools-v*-*.tar.gz 2>/dev/null | head -n 1)
[ -n "$ARCHIVE" ] || { echo "no release archive in $DIST" >&2; exit 1; }
ARCHIVE_NAME=$(basename "$ARCHIVE")

SANDBOX=$(mktemp -d "${TMPDIR:-/tmp}/thingsvu-installer-test.XXXXXX")
SANDBOX=$(cd "$SANDBOX" && pwd)
SERVER_PID=
cleanup() {
    [ -n "$SERVER_PID" ] && kill "$SERVER_PID" 2>/dev/null
    rm -rf "$SANDBOX"
}
trap cleanup EXIT

check() { # message command...
    local message=$1
    shift
    if "$@"; then echo "  ok  $message"; else echo "FAILED: $message" >&2; exit 1; fi
}
contains() { case "$1" in *"$2"*) return 0 ;; *) return 1 ;; esac; }
not() { ! "$@"; }
json_get() { python3 -c 'import json,sys; v=json.load(open(sys.argv[1]))
for k in sys.argv[2:]: v=v.get(k) if isinstance(v,dict) else None
print("" if v is None else v)' "$@"; }
sha256() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}'
    else shasum -a 256 "$1" | awk '{print $1}'; fi
}

KICAD="$SANDBOX/KiCad"
DATA="$SANDBOX/data"
PACKAGE="$SANDBOX/package"
DESKTOP="$SANDBOX/Claude/claude_desktop_config.json"
mkdir -p "$KICAD/10.99" "$KICAD/10.0" "$(dirname "$DESKTOP")" "$PACKAGE"
tar -xzf "$ARCHIVE" -C "$PACKAGE"
PACKAGE=$(dirname "$(dirname "$(find "$PACKAGE" -type f -path '*/bin/kicad-ai-mcp' | head -n 1)")")
VERSION=$(tr -d '[:space:]' <"$PACKAGE/VERSION.txt")
OTHER='{ "mcpServers": { "other": { "command": "/opt/other", "args": ["--x"] } }, "theme": "dark" }'
printf '%s' "$OTHER" >"$DESKTOP"
# A PATH without any real Claude Code, so the test never changes the machine's own settings.
SAFE_PATH=$(printf '%s' "$PATH" | tr ':' '\n' | while IFS= read -r d; do [ -x "$d/claude" ] || printf '%s:' "$d"; done)
export PATH="${SAFE_PATH%:}"

INSTALL_ARGS=(--yes --install-dir "$DATA/bin" --kicad-docs-dir "$KICAD" --clients claude-desktop --claude-desktop-config "$DESKTOP")

echo 'Install'
TEXT=$("$PACKAGE/install.sh" "${INSTALL_ARGS[@]}" 2>&1)
MCP="$DATA/bin/kicad-ai-mcp"
check 'the MCP server is installed' test -x "$MCP"
REPORTED=$("$MCP" --version 2>&1 || true)
check "it reports version $VERSION" contains "$REPORTED" "$VERSION"
check 'the uninstaller is kept next to the server' test -x "$DATA/uninstall.sh"
PLUGIN="$KICAD/10.99/plugins/com.thingsvu.kicad-ai"
check 'the plugin is installed for 10.99' test -x "$PLUGIN/kicad-ai-plugin"
check 'with its manifest next to the executable' test -f "$PLUGIN/plugin.json"
check 'and the manifest starts the executable without .exe' grep -q '"entrypoint": "kicad-ai-plugin"' "$PLUGIN/plugin.json"
check 'and its icons' test -f "$PLUGIN/icons/kicad-ai-light-24.png"
check 'nothing is installed for KiCad 10, which cannot run the plugin' not test -e "$KICAD/10.0/plugins"
check 'and the user is told why' contains "$TEXT" 'KiCad 10 found'
check 'Claude Desktop starts the installed server' test "$(json_get "$DESKTOP" mcpServers kicad-ai command)" = "$MCP"
check "the user's other settings are kept" test "$(json_get "$DESKTOP" mcpServers other command)/$(json_get "$DESKTOP" theme)" = /opt/other/dark
BACKUPS=("$DESKTOP".bak-*)
check 'the old settings are backed up' test "${#BACKUPS[@]}" -eq 1 -a -f "${BACKUPS[0]}"
check '--yes alone never downloads the autorouter' not test -e "$DATA/freerouting" -o -e "$DATA/config.json"

echo 'Install again'
"$PACKAGE/install.sh" "${INSTALL_ARGS[@]}" >/dev/null 2>&1
check 'a second run does not duplicate the entry' test "$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1]))["mcpServers"]))' "$DESKTOP")" -eq 2

echo 'A settings file that is not JSON is left alone'
GOOD=$(cat "$DESKTOP")
printf 'not json {' >"$DESKTOP"
"$PACKAGE/install.sh" "${INSTALL_ARGS[@]}" >/dev/null 2>&1
check 'it is not overwritten' test "$(cat "$DESKTOP")" = 'not json {'
printf '%s' "$GOOD" >"$DESKTOP"

if [ "$(uname -s)" = Darwin ]; then
    echo 'Without python3 on a Mac (its built-in JavaScript edits the settings)'
    rm -f "$(dirname "$DESKTOP")"/*.bak-*
    printf '%s' "$OTHER" >"$DESKTOP"
    THINGSVU_INSTALLER_NO_PYTHON=1 "$PACKAGE/install.sh" "${INSTALL_ARGS[@]}" >/dev/null 2>&1
    check 'Claude Desktop starts the installed server' test "$(json_get "$DESKTOP" mcpServers kicad-ai command)" = "$MCP"
    check "the user's other settings are kept" test "$(json_get "$DESKTOP" mcpServers other command)/$(json_get "$DESKTOP" theme)" = /opt/other/dark
fi

echo 'Download from a release server (a local stand-in for GitHub)'
SERVED="$SANDBOX/served"
mkdir -p "$SERVED/files" "$SERVED/repos/x/y" "$SERVED/repos/fr/fr/releases"
cp "$ARCHIVE" "$SERVED/files/"
cp "$DIST/SHA256SUMS.txt" "$SERVED/files/"
PORT=$((20000 + RANDOM % 20000))
BASE="http://127.0.0.1:$PORT"
# Several releases, the newest a draft: the installer must skip it and take the next one.
cat >"$SERVED/repos/x/y/releases" <<EOF
[{"tag_name":"v9.9.9","draft":true,"prerelease":true,"assets":[]},
 {"tag_name":"v$VERSION","draft":false,"prerelease":true,"assets":[
   {"name":"$ARCHIVE_NAME","size":1024,"browser_download_url":"$BASE/files/$ARCHIVE_NAME"},
   {"name":"SHA256SUMS.txt","size":100,"browser_download_url":"$BASE/files/SHA256SUMS.txt"}]},
 {"tag_name":"v0.0.1","draft":false,"prerelease":true,"assets":[]}]
EOF
# A stand-in for Freerouting's release: its native command-line build and its checksums.
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) FR_PLATFORM=macos-arm64 ;;
    Darwin-*) FR_PLATFORM=macos-x64 ;;
    *-aarch64 | *-arm64) FR_PLATFORM=linux-arm64 ;;
    *) FR_PLATFORM=linux-x64 ;;
esac
FR_STAGE="$SANDBOX/frstage"
mkdir -p "$FR_STAGE"
printf '#!/bin/sh\nexit 1\n' >"$FR_STAGE/freerouting-cli"
chmod +x "$FR_STAGE/freerouting-cli"
FR_TAR="freerouting-cli-9.9.9-$FR_PLATFORM.tar.gz"
tar -czf "$SERVED/files/$FR_TAR" -C "$FR_STAGE" freerouting-cli
printf '%s  %s\n' "$(sha256 "$SERVED/files/$FR_TAR")" "$FR_TAR" >"$SERVED/files/freerouting-cli-9.9.9-checksums.txt"
cat >"$SERVED/repos/fr/fr/releases/latest" <<EOF
{"tag_name":"v9.9.9","assets":[
  {"name":"$FR_TAR","size":1024,"digest":null,"browser_download_url":"$BASE/files/$FR_TAR"},
  {"name":"freerouting-cli-9.9.9-checksums.txt","size":100,"browser_download_url":"$BASE/files/freerouting-cli-9.9.9-checksums.txt"}]}
EOF
python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$SERVED" >/dev/null 2>&1 &
SERVER_PID=$!
READY=0
for _ in $(seq 1 50); do
    if curl -fsS "$BASE/repos/x/y/releases" >/dev/null 2>&1; then READY=1; break; fi
    sleep 0.2
done
check 'the local release server is up' test "$READY" = 1

REMOTE="$SANDBOX/remote"
mkdir -p "$REMOTE"
# Run from a folder that has no package next to it, so it has to download.
cp "$PACKAGE/install.sh" "$REMOTE/"
TEXT=$("$REMOTE/install.sh" --yes --skip-clients --install-dir "$REMOTE/data/bin" --kicad-docs-dir "$KICAD" --api-base "$BASE" --repository x/y 2>&1)
check 'it skips the draft and picks the newest published release' contains "$TEXT" "Downloading $ARCHIVE_NAME (v$VERSION)"
check 'it verifies the checksum' contains "$TEXT" 'Checksum verified'
check 'and installs the downloaded server' test -x "$REMOTE/data/bin/kicad-ai-mcp"
TEXT=$(bash <"$PACKAGE/install.sh" -s -- --yes --skip-clients --no-plugin --install-dir "$REMOTE/piped/bin" --api-base "$BASE" --repository x/y 2>&1)
check 'it also works piped into bash (curl | bash)' test -x "$REMOTE/piped/bin/kicad-ai-mcp"
# A download that does not match its checksum is refused.
printf '%064d  %s\n' 0 "$ARCHIVE_NAME" >"$SERVED/files/SHA256SUMS.txt"
if TEXT=$("$REMOTE/install.sh" --yes --skip-clients --install-dir "$REMOTE/other/bin" --kicad-docs-dir "$KICAD" --api-base "$BASE" --repository x/y 2>&1); then FAILED=0; else FAILED=1; fi
check 'a download that does not match its checksum is refused' test "$FAILED" = 1
check 'and says why' contains "$TEXT" checksum
check 'and nothing is installed' not test -e "$REMOTE/other/bin/kicad-ai-mcp"

echo "The autorouter, on its own (a stand-in for Freerouting's release)"
# The stand-in executable cannot route; the routing check is tested against the real Freerouting.
TEXT=$("$REMOTE/install.sh" --freerouting-only --skip-freerouting-check --download-freerouting --install-dir "$REMOTE/fr/bin" --api-base "$BASE" --freerouting-repository fr/fr 2>&1)
check "it downloads the native command-line build" contains "$TEXT" "Downloading $FR_TAR"
check 'and checks it against the published checksums' contains "$TEXT" 'checksum verified'
FR_PROGRAM=$(json_get "$REMOTE/fr/config.json" freerouting)
check 'config.json names the unpacked executable' test -x "$FR_PROGRAM"
check 'and its version' test "$(json_get "$REMOTE/fr/config.json" freeroutingVersion)" = 9.9.9
check 'and no Java, which the native build does not need' test -z "$(json_get "$REMOTE/fr/config.json" java)"
check '--freerouting-only installs nothing else' not test -e "$REMOTE/fr/bin/kicad-ai-mcp"
printf '%064d  %s\n' 0 "$FR_TAR" >"$SERVED/files/freerouting-cli-9.9.9-checksums.txt"
if "$REMOTE/install.sh" --freerouting-only --skip-freerouting-check --download-freerouting --install-dir "$REMOTE/fr2/bin" --api-base "$BASE" --freerouting-repository fr/fr >/dev/null 2>&1; then FAILED=0; else FAILED=1; fi
check 'a Freerouting download that does not match its checksum is refused' test "$FAILED" = 1
check 'and autorouting is not set up' not test -e "$REMOTE/fr2/config.json"
"$REMOTE/install.sh" --freerouting-only --skip-freerouting-check --install-dir "$REMOTE/fr3/bin" --freerouting-path "$FR_STAGE/freerouting-cli" >/dev/null 2>&1
check '--freerouting-path uses a copy the user has, without downloading' test "$(json_get "$REMOTE/fr3/config.json" freerouting)" = "$FR_STAGE/freerouting-cli"
if "$REMOTE/install.sh" --freerouting-only --install-dir "$REMOTE/fr4/bin" --freerouting-path "$FR_STAGE/freerouting-cli" --freerouting-check-seconds 5 >/dev/null 2>&1; then FAILED=0; else FAILED=1; fi
check 'a Freerouting that cannot route the test board is refused' test "$FAILED" = 1

echo 'Claude Code (a stand-in that behaves like the real one)'
# The real `claude mcp remove` writes to stderr and fails when there is nothing to remove; that must
# not stop the installer.
FAKE="$SANDBOX/fakeclaude"
mkdir -p "$FAKE"
LOG="$FAKE/calls.txt"
cat >"$FAKE/claude" <<EOF
#!/bin/sh
echo "\$*" >> "$LOG"
if [ "\$2" = remove ]; then echo 'No MCP server named "kicad-ai" in user scope' >&2; exit 1; fi
exit 0
EOF
chmod +x "$FAKE/claude"
SAVED_PATH=$PATH
export PATH="$FAKE:$PATH"
TEXT=$("$PACKAGE/install.sh" --yes --install-dir "$DATA/bin" --kicad-docs-dir "$KICAD" --clients claude-code 2>&1)
check 'the installer carries on after "remove" fails and adds the entry' contains "$TEXT" 'Claude Code: added'
CALLS=$(cat "$LOG")
check 'with the right command' contains "$CALLS" "mcp add --scope user kicad-ai -- $DATA/bin/kicad-ai-mcp"
check 'the parts-lookup MCP is offered, and added on yes' contains "$CALLS" 'mcp add --scope user --transport http pcbparts https://pcbparts.dev/mcp'
check 'and the summary says so' contains "$TEXT" 'Parts lookup: added to Claude Code'
rm -f "$LOG"
"$PACKAGE/install.sh" --yes --no-parts-lookup --install-dir "$DATA/bin" --kicad-docs-dir "$KICAD" --clients claude-code >/dev/null 2>&1
check '--no-parts-lookup never touches it' not grep -q pcbparts "$LOG"
rm -f "$LOG"
"$PACKAGE/uninstall.sh" --yes --data-dir "$SANDBOX/nothing" --kicad-docs-dir "$SANDBOX/nothing" --clients claude-code >/dev/null 2>&1
CALLS=$(cat "$LOG")
check 'the uninstaller removes it, and an empty "remove" is not an error' contains "$CALLS" 'mcp remove kicad-ai --scope user'
check 'and offers to remove the parts-lookup MCP too' contains "$CALLS" 'mcp remove pcbparts --scope user'
export PATH=$SAVED_PATH

echo 'Uninstall'
"$DATA/uninstall.sh" --yes --data-dir "$DATA" --kicad-docs-dir "$KICAD" --clients claude-desktop --claude-desktop-config "$DESKTOP" >/dev/null 2>&1
check 'the server and its data are removed' not test -e "$DATA"
check 'the plugin is removed' not test -e "$PLUGIN"
check 'the Claude Desktop entry is removed' test -z "$(json_get "$DESKTOP" mcpServers kicad-ai)"
check "the user's other servers stay" test "$(json_get "$DESKTOP" mcpServers other command)" = /opt/other
check "KiCad's own folders stay" test -d "$KICAD/10.99"
echo 'Installer smoke test passed.'
