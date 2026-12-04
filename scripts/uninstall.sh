#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Removes what install.sh installed on macOS or Linux: the MCP server, the KiCad plugin (every KiCad
# version), the editor registrations, the logs, the autorouter it downloaded, and the entries in
# Claude Code and Claude Desktop. Your schematics and everything else in KiCad are never touched.
#
#   ./uninstall.sh          asks before changing Claude Code / Claude Desktop
#   ./uninstall.sh --yes    asks nothing
#
#   --clients <list>             claude-code,claude-desktop (default: both)
#   --data-dir <path>            the server's folder (default: ~/.local/state/thingsvu/kicad-ai)
#   --kicad-docs-dir <path>      KiCad's user folder (default: ~/Documents/KiCad on macOS,
#                                ~/.local/share/kicad on Linux)
#   --claude-desktop-config <file>
set -euo pipefail

YES=0
CLIENTS=claude-code,claude-desktop
DATA_DIR=
KICAD_DOCS_DIR=
CLAUDE_DESKTOP_CONFIG=
need_value() { [ $# -ge 2 ] || { echo "uninstall.sh: $1 needs a value" >&2; exit 2; }; }
while [ $# -gt 0 ]; do
    case "$1" in
        --yes | -y) YES=1 ;;
        --clients) need_value "$@"; CLIENTS=$2; shift ;;
        --data-dir) need_value "$@"; DATA_DIR=$2; shift ;;
        --kicad-docs-dir) need_value "$@"; KICAD_DOCS_DIR=$2; shift ;;
        --claude-desktop-config) need_value "$@"; CLAUDE_DESKTOP_CONFIG=$2; shift ;;
        -h | --help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "uninstall.sh: unknown option $1" >&2; exit 2 ;;
    esac
    shift
done

case "$(uname -s)" in
    Darwin) OS=macos ;;
    *) OS=linux ;;
esac
[ -n "$DATA_DIR" ] || DATA_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/thingsvu/kicad-ai"
if [ -z "$CLAUDE_DESKTOP_CONFIG" ]; then
    if [ "$OS" = macos ]; then
        CLAUDE_DESKTOP_CONFIG="$HOME/Library/Application Support/Claude/claude_desktop_config.json"
    else
        CLAUDE_DESKTOP_CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}/Claude/claude_desktop_config.json"
    fi
fi
if [ -n "$KICAD_DOCS_DIR" ]; then
    KICAD_ROOTS=$KICAD_DOCS_DIR
elif [ "$OS" = macos ]; then
    KICAD_ROOTS="$HOME/Documents/KiCad"
else
    KICAD_ROOTS="${XDG_DATA_HOME:-$HOME/.local/share}/kicad
$HOME/.var/app/org.kicad.KiCad/data/kicad"
fi

has() { command -v "$1" >/dev/null 2>&1; }
client_on() { case ",$CLIENTS," in *",$1,"*) return 0 ;; *) return 1 ;; esac; }
ask() {
    [ "$YES" = 1 ] && return 0
    local answer=
    if [ -t 0 ]; then read -r -p "$1 [Y/n] " answer || return 1
    elif { : </dev/tty; } 2>/dev/null; then printf '%s [Y/n] ' "$1" >/dev/tty; read -r answer </dev/tty || return 1
    else return 1; fi
    case "$answer" in '' | [yY]*) return 0 ;; *) return 1 ;; esac
}
python_ok() {
    # The installer's own test sets this to try the macOS fallback.
    [ -z "${THINGSVU_INSTALLER_NO_PYTHON:-}" ] || return 1
    has python3 || return 1
    if [ "$OS" = macos ] && [ "$(command -v python3)" = /usr/bin/python3 ]; then
        xcode-select -p >/dev/null 2>&1 || return 1
    fi
    return 0
}
# Removes one entry from "mcpServers" in a JSON file; prints ok, absent, invalid, or unavailable.
remove_server() { # file name
    if python_ok; then
        python3 - "$1" "$2" <<'PY'
import json, os, sys
path, name = sys.argv[1], sys.argv[2]
try:
    with open(path, encoding='utf-8-sig') as f:
        cfg = json.load(f)
except (OSError, ValueError):
    print('invalid'); sys.exit(0)
servers = cfg.get('mcpServers') if isinstance(cfg, dict) else None
if not isinstance(servers, dict) or name not in servers:
    print('absent'); sys.exit(0)
del servers[name]
with open(path + '.tmp', 'w', encoding='utf-8') as f:
    f.write(json.dumps(cfg, indent=2) + '\n')
os.replace(path + '.tmp', path)
print('ok')
PY
    elif [ "$OS" = macos ]; then
        osascript -l JavaScript - "$1" "$2" <<'JS'
function run(argv) {
    ObjC.import('Foundation');
    var raw = ObjC.unwrap($.NSString.stringWithContentsOfFileEncodingError(argv[0], $.NSUTF8StringEncoding, null)) || '';
    if (raw.charCodeAt(0) === 0xFEFF) raw = raw.slice(1);
    var cfg;
    try { cfg = JSON.parse(raw); } catch (e) { return 'invalid'; }
    if (!cfg || typeof cfg !== 'object' || !cfg.mcpServers || !cfg.mcpServers.hasOwnProperty(argv[1])) return 'absent';
    delete cfg.mcpServers[argv[1]];
    $(JSON.stringify(cfg, null, 2) + '\n').writeToFileAtomicallyEncodingError(argv[0], true, $.NSUTF8StringEncoding, null);
    return 'ok';
}
JS
    else
        echo unavailable
    fi
}

# The plugin, in every KiCad version folder.
while IFS= read -r root; do
    [ -n "$root" ] && [ -d "$root" ] || continue
    for d in "$root"/*/; do
        target="${d}plugins/com.thingsvu.kicad-ai"
        if [ -d "$target" ]; then
            rm -rf "$target"
            echo "Removed the plugin from KiCad $(basename "$d")"
        fi
    done
done <<EOF
$KICAD_ROOTS
EOF

# The server, registrations, logs, and the autorouter it downloaded.
if [ -d "$DATA_DIR" ]; then
    if rm -rf "$DATA_DIR"; then echo "Removed $DATA_DIR"
    else echo "WARNING: could not remove $DATA_DIR completely." >&2; fi
fi

# AI assistants.
if client_on claude-code && has claude; then
    if ask 'Remove the KiCad tools from Claude Code?'; then
        claude mcp remove kicad-ai --scope user >/dev/null 2>&1 || true
        echo 'Claude Code: removed "kicad-ai" (if it was there).'
    fi
    if ask 'Also remove the pcbparts parts-lookup MCP from Claude Code (skip this if you use it for other things)?'; then
        claude mcp remove pcbparts --scope user >/dev/null 2>&1 || true
        echo 'Claude Code: removed "pcbparts" (if it was there).'
    fi
fi
if client_on claude-desktop && [ -f "$CLAUDE_DESKTOP_CONFIG" ]; then
    if grep -q '"kicad-ai"' "$CLAUDE_DESKTOP_CONFIG" 2>/dev/null && ask 'Remove the KiCad tools from Claude Desktop?'; then
        backup="$CLAUDE_DESKTOP_CONFIG.bak-$(date +%Y%m%d%H%M%S)"
        cp "$CLAUDE_DESKTOP_CONFIG" "$backup"
        case "$(remove_server "$CLAUDE_DESKTOP_CONFIG" kicad-ai)" in
            ok) echo 'Claude Desktop: removed "kicad-ai".' ;;
            unavailable) rm -f "$backup"; echo "Claude Desktop: no python3 to edit $CLAUDE_DESKTOP_CONFIG; remove \"kicad-ai\" from it yourself." ;;
            *) rm -f "$backup" ;;
        esac
    fi
fi
echo 'Done. Restart KiCad and your AI assistant.'
