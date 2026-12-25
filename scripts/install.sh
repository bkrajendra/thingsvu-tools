#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Installs thingsvu-tools on macOS and Linux: the MCP server, the KiCad plugin, and (if you agree)
# the entry that makes your AI assistant start the server. The Windows installer is install.ps1.
#
#   From the extracted release archive:  ./install.sh
#   Without downloading anything first:  curl -fsSL https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.sh | bash
#   Unattended:                          ./install.sh --yes
#
# It never needs sudo: everything goes under your home folder.
#
#   --version <x.y.z|latest>   which release to download when not run from the archive (default: newest)
#   --install-dir <path>       where kicad-ai-mcp goes (default: ~/.local/state/thingsvu/kicad-ai/bin,
#                              or $XDG_STATE_HOME/thingsvu/kicad-ai/bin)
#   --kicad-version <list>     plugin folders to install into, comma separated, e.g. 11.0 (default:
#                              every KiCad 11 / 10.99 user folder found)
#   --kicad-docs-dir <path>    KiCad's user folder that holds the <version> folders (default:
#                              ~/Documents/KiCad on macOS, ~/.local/share/kicad on Linux)
#   --no-plugin                skip the KiCad plugin
#   --skip-clients             do not touch Claude Code or Claude Desktop
#   --clients <list>           which clients to offer: claude-code,claude-desktop (default: both)
#   --yes, -y                  answer yes to every question (except downloading Freerouting)
#   --no-parts-lookup          do not offer the pcbparts MCP (see below)
#   --with-freerouting         also set up Freerouting, the optional autorouter (a separate
#                              open-source program from its GitHub release; and, when no Java 25
#                              is installed and its Java build is needed, Eclipse Temurin's Java
#                              runtime from Adoptium). Each download is checked against its
#                              published checksum, and the result must route a test board.
#   --freerouting-only         only set up Freerouting, for an existing install
#   --freerouting-path <path>  use a Freerouting you already have (its executable or .jar) instead
#   --java-path <path>         the Java that runs a Freerouting .jar
#   --download-freerouting     fetch Freerouting from its release even if a copy is found here
#
#   Add the autorouter to an existing install, in one line:
#     curl -fsSL https://raw.githubusercontent.com/bkrajendra/thingsvu-tools/main/scripts/install.sh | bash -s -- --freerouting-only
set -euo pipefail

VERSION=latest
INSTALL_DIR=
KICAD_VERSIONS=
KICAD_DOCS_DIR=
NO_PLUGIN=0
SKIP_CLIENTS=0
CLIENTS=claude-code,claude-desktop
YES=0
NO_PARTS_LOOKUP=0
CLAUDE_DESKTOP_CONFIG=
REPOSITORY=bkrajendra/thingsvu-tools
# The parts service the assistant uses to look up part numbers (a separate MCP server); only the
# installer's own test changes this.
PARTS_LOOKUP_URL=https://pcbparts.dev/mcp
WITH_FREEROUTING=0
DOWNLOAD_FREEROUTING=0
FREEROUTING_ONLY=0
FREEROUTING_PATH=
JAVA_PATH=
FREEROUTING_VERSION=latest
FREEROUTING_REPOSITORY=freerouting/freerouting
# Where Java runtimes are listed (Eclipse Adoptium), how long a router may take on the test board,
# and where releases are listed; only the installer's own test changes these or skips the check.
ADOPTIUM_API=https://api.adoptium.net
FREEROUTING_CHECK_SECONDS=45
SKIP_FREEROUTING_CHECK=0
API_BASE=https://api.github.com

usage() { sed -n '2,36p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//'; }
need_value() { [ $# -ge 2 ] || { echo "install.sh: $1 needs a value" >&2; exit 2; }; }
while [ $# -gt 0 ]; do
    case "$1" in
        --version) need_value "$@"; VERSION=$2; shift ;;
        --install-dir) need_value "$@"; INSTALL_DIR=$2; shift ;;
        --kicad-version) need_value "$@"; KICAD_VERSIONS=$2; shift ;;
        --kicad-docs-dir) need_value "$@"; KICAD_DOCS_DIR=$2; shift ;;
        --no-plugin) NO_PLUGIN=1 ;;
        --skip-clients) SKIP_CLIENTS=1 ;;
        --clients) need_value "$@"; CLIENTS=$2; shift ;;
        --yes | -y) YES=1 ;;
        --no-parts-lookup) NO_PARTS_LOOKUP=1 ;;
        --claude-desktop-config) need_value "$@"; CLAUDE_DESKTOP_CONFIG=$2; shift ;;
        --repository) need_value "$@"; REPOSITORY=$2; shift ;;
        --parts-lookup-url) need_value "$@"; PARTS_LOOKUP_URL=$2; shift ;;
        --with-freerouting) WITH_FREEROUTING=1 ;;
        --download-freerouting) DOWNLOAD_FREEROUTING=1 ;;
        --freerouting-only) FREEROUTING_ONLY=1 ;;
        --freerouting-path) need_value "$@"; FREEROUTING_PATH=$2; shift ;;
        --java-path) need_value "$@"; JAVA_PATH=$2; shift ;;
        --freerouting-version) need_value "$@"; FREEROUTING_VERSION=$2; shift ;;
        --freerouting-repository) need_value "$@"; FREEROUTING_REPOSITORY=$2; shift ;;
        --adoptium-api) need_value "$@"; ADOPTIUM_API=$2; shift ;;
        --freerouting-check-seconds) need_value "$@"; FREEROUTING_CHECK_SECONDS=$2; shift ;;
        --skip-freerouting-check) SKIP_FREEROUTING_CHECK=1 ;;
        --api-base) need_value "$@"; API_BASE=$2; shift ;;
        -h | --help) usage; exit 0 ;;
        *) echo "install.sh: unknown option $1 (see --help)" >&2; exit 2 ;;
    esac
    shift
done

# --- The platform -----------------------------------------------------------------------------
case "$(uname -s)" in
    Darwin) OS=macos ;;
    Linux) OS=linux ;;
    *) echo "install.sh supports macOS and Linux; on Windows use install.ps1." >&2; exit 1 ;;
esac
case "$(uname -m)" in
    x86_64 | amd64) ARCH=x64 ;;
    arm64 | aarch64) ARCH=arm64 ;;
    *) echo "Unsupported processor: $(uname -m)." >&2; exit 1 ;;
esac
# One macOS package runs on both Apple silicon and Intel Macs.
if [ "$OS" = macos ]; then PLATFORM=macos-universal; else PLATFORM="linux-$ARCH"; fi

# The server keeps its registrations, logs, and config.json in <state>/thingsvu/kicad-ai; the
# binary goes in bin/ next to them.
STATE_HOME=${XDG_STATE_HOME:-$HOME/.local/state}
[ -n "$INSTALL_DIR" ] || INSTALL_DIR="$STATE_HOME/thingsvu/kicad-ai/bin"
DATA_DIR=$(dirname "$INSTALL_DIR")
if [ -z "$CLAUDE_DESKTOP_CONFIG" ]; then
    if [ "$OS" = macos ]; then
        CLAUDE_DESKTOP_CONFIG="$HOME/Library/Application Support/Claude/claude_desktop_config.json"
    else
        CLAUDE_DESKTOP_CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}/Claude/claude_desktop_config.json"
    fi
fi
# KiCad's user folders (each holds <version>/plugins); several on Linux (native and Flatpak).
if [ -n "$KICAD_DOCS_DIR" ]; then
    KICAD_ROOTS=$KICAD_DOCS_DIR
elif [ "$OS" = macos ]; then
    KICAD_ROOTS="$HOME/Documents/KiCad"
else
    KICAD_ROOTS="${XDG_DATA_HOME:-$HOME/.local/share}/kicad
$HOME/.var/app/org.kicad.KiCad/data/kicad"
fi

# --- Helpers ----------------------------------------------------------------------------------
if [ -t 1 ]; then BOLD=$'\033[1;36m'; WARN=$'\033[1;33m'; RESET=$'\033[0m'; else BOLD=; WARN=; RESET=; fi
step() { printf '\n%s== %s%s\n' "$BOLD" "$1" "$RESET"; }
say() { printf '%s\n' "$*"; }
warn() { printf '%sWARNING: %s%s\n' "$WARN" "$*" "$RESET" >&2; }
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }
client_on() { case ",$CLIENTS," in *",$1,"*) return 0 ;; *) return 1 ;; esac; }

# Reads an answer from the terminal, also when this script itself arrives on stdin (curl | bash).
# Not interactive at all: the answer is no, so nothing happens without being asked for.
read_answer() {
    local answer=
    if [ -t 0 ]; then
        read -r -p "$1 " answer || return 1
    elif { : </dev/tty; } 2>/dev/null; then
        printf '%s ' "$1" >/dev/tty
        read -r answer </dev/tty || return 1
    else
        return 1
    fi
    REPLY=$answer
}
ask() {
    [ "$YES" = 1 ] && return 0
    read_answer "$1 [Y/n]" || return 1
    case "$REPLY" in '' | [yY]*) return 0 ;; *) return 1 ;; esac
}

fetch() { # url output-file
    if has curl; then curl -fsSL --retry 2 -H 'User-Agent: thingsvu-installer' -o "$2" "$1"
    elif has wget; then wget -q --header='User-Agent: thingsvu-installer' -O "$2" "$1"
    else die 'Neither curl nor wget is installed.'; fi
}
sha256() {
    if has sha256sum; then sha256sum "$1" | awk '{print $1}'
    else shasum -a 256 "$1" | awk '{print $1}'; fi
}
lower() { printf '%s' "$1" | tr '[:upper:]' '[:lower:]'; }

# The expected SHA-256 of a file named $2 in a checksums file $1 ("<hash>  [*]<name>"), or nothing.
sum_for() {
    awk -v name="$2" '{ f = $2; sub(/^\*/, "", f); n = split(f, p, "/"); if (p[n] == name) { print tolower($1); exit } }' "$1"
}

# Splits a GitHub release listing (JSON) into one line per release asset: "<tag>\t<draft>\t<url>\t<digest>".
# A release with no assets still gets a line with an empty url. Works on compact and indented JSON.
release_assets() {
    tr ',{}[]' '\n\n\n\n\n' <"$1" | awk -F'"' '
        function flush() { if (tag != "" && !printed) { print tag "\t" draft "\t\t"; printed = 1 } }
        /"tag_name" *:/ { if (tag != "") flush(); tag = $4; draft = ""; printed = 0; digest = ""; next }
        /"draft" *:/ { draft = ($0 ~ /true/) ? "true" : "false"; next }
        /"digest" *:/ { digest = $4; sub(/^sha256:/, "", digest); next }
        /"browser_download_url" *:/ { print tag "\t" draft "\t" $4 "\t" digest; printed = 1; digest = ""; next }
        END { flush() }'
}

# JSON settings files (Claude Desktop's, the server's config.json) are changed with Python, or on a
# Mac without it with the JavaScript that ships with macOS. Each prints one word: ok, invalid
# (not JSON: left alone), absent, or present.
python_ok() {
    # The installer's own test sets this to try the macOS fallback.
    [ -z "${THINGSVU_INSTALLER_NO_PYTHON:-}" ] || return 1
    has python3 || return 1
    # On a Mac without the developer tools, /usr/bin/python3 only offers to install them.
    if [ "$OS" = macos ] && [ "$(command -v python3)" = /usr/bin/python3 ]; then
        xcode-select -p >/dev/null 2>&1 || return 1
    fi
    return 0
}
json_edit() { # file op [args...]
    if python_ok; then
        python3 - "$@" <<'PY'
import json, os, sys
path, op, args = sys.argv[1], sys.argv[2], sys.argv[3:]
raw = ''
if os.path.exists(path):
    with open(path, encoding='utf-8-sig') as f:
        raw = f.read()
try:
    cfg = json.loads(raw) if raw.strip() else {}
except ValueError:
    cfg = None
if not isinstance(cfg, dict):
    print('invalid'); sys.exit(0)
servers = cfg.get('mcpServers')
if not isinstance(servers, dict):
    servers = None
if op == 'has-server':
    print('present' if servers is not None and args[0] in servers else 'absent'); sys.exit(0)
if op == 'set-server':
    if servers is None:
        servers = cfg['mcpServers'] = {}
    servers[args[0]] = {'command': args[1], 'args': []}
elif op == 'remove-server':
    if servers is None or args[0] not in servers:
        print('absent'); sys.exit(0)
    del servers[args[0]]
elif op == 'set-router':
    if args[2]:
        cfg['freeroutingVersion'] = args[2]
    elif cfg.get('freerouting') != args[0]:
        cfg.pop('freeroutingVersion', None)
    cfg['freerouting'] = args[0]
    if len(args) > 1 and args[1]:
        cfg['java'] = args[1]
    else:
        cfg.pop('java', None)
tmp = path + '.tmp'
with open(tmp, 'w', encoding='utf-8') as f:
    f.write(json.dumps(cfg, indent=2) + '\n')
os.replace(tmp, path)
print('ok')
PY
    elif [ "$OS" = macos ]; then
        osascript -l JavaScript - "$@" <<'JS'
function run(argv) {
    ObjC.import('Foundation');
    var path = argv[0], op = argv[1], args = argv.slice(2);
    var raw = '';
    if ($.NSFileManager.defaultManager.fileExistsAtPath(path)) {
        raw = ObjC.unwrap($.NSString.stringWithContentsOfFileEncodingError(path, $.NSUTF8StringEncoding, null)) || '';
    }
    if (raw.charCodeAt(0) === 0xFEFF) raw = raw.slice(1);
    var cfg;
    try { cfg = raw.trim() ? JSON.parse(raw) : {}; } catch (e) { return 'invalid'; }
    if (cfg === null || typeof cfg !== 'object' || Array.isArray(cfg)) return 'invalid';
    var servers = (cfg.mcpServers && typeof cfg.mcpServers === 'object' && !Array.isArray(cfg.mcpServers)) ? cfg.mcpServers : null;
    if (op === 'has-server') return (servers && servers.hasOwnProperty(args[0])) ? 'present' : 'absent';
    if (op === 'set-server') {
        if (!servers) servers = cfg.mcpServers = {};
        servers[args[0]] = { command: args[1], args: [] };
    } else if (op === 'remove-server') {
        if (!servers || !servers.hasOwnProperty(args[0])) return 'absent';
        delete servers[args[0]];
    } else if (op === 'set-router') {
        if (args[2]) cfg.freeroutingVersion = args[2];
        else if (cfg.freerouting !== args[0]) delete cfg.freeroutingVersion;
        cfg.freerouting = args[0];
        if (args.length > 1 && args[1]) cfg.java = args[1]; else delete cfg.java;
    }
    $(JSON.stringify(cfg, null, 2) + '\n').writeToFileAtomicallyEncodingError(path, true, $.NSUTF8StringEncoding, null);
    return 'ok';
}
JS
    else
        echo unavailable
    fi
}

# Removes macOS's quarantine mark from files that came from a browser download, so Gatekeeper lets
# KiCad and your assistant start them.
unquarantine() {
    if [ "$OS" = macos ] && has xattr; then xattr -dr com.apple.quarantine "$@" 2>/dev/null || true; fi
}

# --- Optional: the autorouter -----------------------------------------------------------------
# Freerouting is a separate open-source project (GPL-3.0, github.com/freerouting/freerouting).
# It is set up only when asked (--with-freerouting, --freerouting-only, or a yes to the question).
# Whatever is found or downloaded must first route a small test board. In order, the first that
# works wins:
#   1. --freerouting-path (a copy you name; with --java-path for a jar);
#   2. a Freerouting already here (a running one, or Freerouting's own install);
#   3. the native command-line build from its release (no Java), checked against its checksum;
#   4. its .jar from the release (checked against GitHub's digest) with a Java 25 found here, or,
#      when there is none, Eclipse Temurin's Java 25 runtime from Adoptium (checked likewise).
# Downloads go under the data folder; the server finds the result in config.json.
write_test_board() {
    cat >"$1" <<'DSN'
(pcb "C:\Users\bkraj\AppData\Local\Temp\thingsvu-probe12r-10588\board.dsn"
  (parser
    (string_quote ")
    (space_in_quoted_tokens on)
    (host_cad " KiCad's Pcbnew")
    (host_version "10.99.0-5896-gd033635628"))
  (resolution um 10)
  (unit um)
  (structure
    (layer F.Cu
      (type signal)
      (property
        (index 0)))
    (layer B.Cu
      (type signal)
      (property
        (index 1)))
    (boundary
      (path pcb 0 134554 -80000.5 134660 -80008.1 134766 -80023.4 134871 -80046.1 134974 -80076.3 135074 -80113.7 135172 -80158.2 135266 -80209.6 135356 -80267.5 135442 -80331.7 135522 -80401.8 135598 -80477.5 135668 -80558.5 135733 -80644.2 135790 -80734.4 135842 -80828.4 135886 -80925.8 135924 -81026.1 135954 -81128.9 135977 -81233.6 135992 -81339.6 136000 -81446.4 136000 -81500 136000 -106500 136000 -106554 135992 -106660 135977 -106766 135954 -106871 135924 -106974 135886 -107074 135842 -107172 135790 -107266 135733 -107356 135668 -107442 135598 -107522 135522 -107598 135442 -107668 135356 -107733 135266 -107790 135172 -107842 135074 -107886 134974 -107924 134871 -107954 134766 -107977 134660 -107992 134554 -108000 134500 -108000 101500 -108000 101446 -108000 101340 -107992 101234 -107977 101129 -107954 101026 -107924 100926 -107886 100828 -107842 100734 -107790 100644 -107733 100558 -107668 100478 -107598 100402 -107522 100332 -107442 100267 -107356 100210 -107266 100158 -107172 100114 -107074 100076 -106974 100046 -106871 100023 -106766 100008 -106660 100000 -106554 100000 -106500 100000 -81500 100000 -81446.4 100008 -81339.6 100023 -81233.6 100046 -81128.9 100076 -81026.1 100114 -80925.8 100158 -80828.4 100210 -80734.4 100267 -80644.2 100332 -80558.5 100402 -80477.5 100478 -80401.8 100558 -80331.7 100644 -80267.5 100734 -80209.6 100828 -80158.2 100926 -80113.7 101026 -80076.3 101129 -80046.1 101234 -80023.4 101340 -80008.1 101446 -80000.5 101500 -80000 134500 -80000 134554 -80000.5))
    (via "Via[0-1]_600:300_um")
    (rule
      (width 200)
      (clearance 200)
      (clearance 50
        (type smd_smd))))
  (placement
    (component Resistor_SMD:R_0603_1608Metric
      (place R3 118500 -88500 front 0
        (PN 1k)))
    (component LED_SMD:LED_0603_1608Metric
      (place D2 118500 -86000 front 0
        (PN PWR))))
  (library
    (image Resistor_SMD:R_0603_1608Metric
      (outline
        (polygon signal 0 1475 -725 -1475 -725 -1475 725 1475 725))
      (outline
        (path signal 120 -237.258 522.5 237.258 522.5))
      (outline
        (path signal 120 -237.258 -522.5 237.258 -522.5))
      (outline
        (path signal 100 -800 412.5 800 412.5 800 -412.5 -800 -412.5 -800 412.5))
      (pin RoundRect[T]Pad_800.000000x950.000000_200.761000_um_0.000000_0 1 -825 0)
      (pin RoundRect[T]Pad_800.000000x950.000000_200.761000_um_0.000000_0 2 825 0))
    (image LED_SMD:LED_0603_1608Metric
      (outline
        (polygon signal 0 1475 -725 -1475 -725 -1475 725 1475 725))
      (outline
        (path signal 120 -1485 735 -1485 -735))
      (outline
        (path signal 120 -1485 -735 800 -735))
      (outline
        (path signal 120 800 735 -1485 735))
      (outline
        (path signal 100 -800 100 -800 -400))
      (outline
        (path signal 100 -800 -400 800 -400))
      (outline
        (path signal 100 -500 400 -800 100))
      (outline
        (path signal 100 800 400 -500 400))
      (outline
        (path signal 100 800 -400 800 400))
      (pin RoundRect[T]Pad_875.000000x950.000000_219.582000_um_0.000000_0 1 -787.5 0)
      (pin RoundRect[T]Pad_875.000000x950.000000_219.582000_um_0.000000_0 2 787.5 0))
    (padstack Round[A]Pad_1700.000000_um
      (shape
        (circle F.Cu 1700))
      (shape
        (circle B.Cu 1700))
      (attach off))
    (padstack RoundRect[T]Pad_2000.000000x1500.000000_376.427000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -1001.43 375 -985.778 482.408 -931.355 593.733 -843.733 681.355 -732.408 735.778 -624.999 751.426 625 751.427 732.408 735.778 843.733 681.355 931.355 593.733 985.778 482.408 1001.43 374.999 1001.43 -375 985.778 -482.408 931.355 -593.733 843.733 -681.355 732.408 -735.778 624.999 -751.426 -625 -751.427 -732.408 -735.778 -843.733 -681.355 -931.355 -593.733 -985.778 -482.408 -1001.43 -374.999 -1001.43 375))
      (attach off))
    (padstack RoundRect[T]Pad_2000.000000x3800.000000_501.903000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -1001.9 1400 -990.433 1506.69 -940.51 1640.54 -854.899 1754.9 -740.537 1840.51 -606.687 1890.43 -499.999 1901.9 500 1901.9 606.687 1890.43 740.537 1840.51 854.899 1754.9 940.51 1640.54 990.433 1506.69 1001.9 1400 1001.9 -1400 990.433 -1506.69 940.51 -1640.54 854.899 -1754.9 740.537 -1840.51 606.687 -1890.43 499.999 -1901.9 -500 -1901.9 -606.687 -1890.43 -740.537 -1840.51 -854.899 -1754.9 -940.51 -1640.54 -990.433 -1506.69 -1001.9 -1400 -1001.9 1400))
      (attach off))
    (padstack RoundRect[T]Pad_2500.000000x1800.000000_250.951000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -1250.95 650 -1231.85 746.035 -1177.45 827.449 -1096.04 881.848 -999.999 900.95 1000 900.951 1096.04 881.848 1177.45 827.449 1231.85 746.035 1250.95 649.999 1250.95 -650 1231.85 -746.035 1177.45 -827.449 1096.04 -881.848 999.999 -900.95 -1000 -900.951 -1096.04 -881.848 -1177.45 -827.449 -1231.85 -746.035 -1250.95 -649.999 -1250.95 650))
      (attach off))
    (padstack RoundRect[T]Pad_800.000000x950.000000_200.761000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -400.761 275 -385.479 351.828 -341.959 416.959 -276.828 460.479 -199.999 475.76 200 475.761 276.828 460.479 341.959 416.959 385.479 351.828 400.76 274.999 400.761 -275 385.479 -351.828 341.959 -416.959 276.828 -460.479 199.999 -475.76 -200 -475.761 -276.828 -460.479 -341.959 -416.959 -385.479 -351.828 -400.76 -274.999 -400.761 275))
      (attach off))
    (padstack RoundRect[T]Pad_875.000000x950.000000_219.582000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -438.332 256.25 -421.617 340.28 -374.018 411.518 -302.78 459.117 -218.75 475.832 218.75 475.832 302.78 459.117 374.018 411.518 421.617 340.28 438.332 256.25 438.332 -256.25 421.617 -340.28 374.018 -411.518 302.78 -459.117 218.75 -475.832 -218.75 -475.832 -302.78 -459.117 -374.018 -411.518 -421.617 -340.28 -438.332 -256.25 -438.332 256.25))
      (attach off))
    (padstack RoundRect[T]Pad_900.000000x950.000000_225.856000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -450.856 250 -433.664 336.431 -384.704 409.704 -311.431 458.664 -225 475.856 225 475.856 311.431 458.664 384.704 409.704 433.664 336.431 450.856 250 450.856 -250 433.664 -336.431 384.704 -409.704 311.431 -458.664 225 -475.856 -225 -475.856 -311.431 -458.664 -384.704 -409.704 -433.664 -336.431 -450.856 -250 -450.856 250))
      (attach off))
    (padstack RoundRect[T]Pad_1000.000000x1450.000000_250.951000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -500.951 475 -481.848 571.035 -427.449 652.449 -346.035 706.848 -249.999 725.95 250 725.951 346.035 706.848 427.449 652.449 481.848 571.035 500.95 474.999 500.951 -475 481.848 -571.035 427.449 -652.449 346.035 -706.848 249.999 -725.95 -250 -725.951 -346.035 -706.848 -427.449 -652.449 -481.848 -571.035 -500.95 -474.999 -500.951 475))
      (attach off))
    (padstack RoundRect[T]Pad_1150.000000x1800.000000_250.951000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -575.951 650 -556.848 746.035 -502.449 827.449 -421.035 881.848 -324.999 900.95 325 900.951 421.035 881.848 502.449 827.449 556.848 746.035 575.95 649.999 575.951 -650 556.848 -746.035 502.449 -827.449 421.035 -881.848 324.999 -900.95 -325 -900.951 -421.035 -881.848 -502.449 -827.449 -556.848 -746.035 -575.95 -649.999 -575.951 650))
      (attach off))
    (padstack RoundRect[T]Pad_1250.000000x1750.000000_250.951000_um_0.000000_0
      (shape
        (polygon F.Cu 0 -625.951 625 -606.848 721.035 -552.449 802.449 -471.035 856.848 -374.999 875.95 375 875.951 471.035 856.848 552.449 802.449 606.848 721.035 625.95 624.999 625.951 -625 606.848 -721.035 552.449 -802.449 471.035 -856.848 374.999 -875.95 -375 -875.951 -471.035 -856.848 -552.449 -802.449 -606.848 -721.035 -625.95 -624.999 -625.951 625))
      (attach off))
    (padstack Rect[A]Pad_1700.000000x1700.000000_um
      (shape
        (rect F.Cu -850 -850 850 850))
      (shape
        (rect B.Cu -850 -850 850 850))
      (attach off))
    (padstack "Via[0-1]_600:300_um"
      (shape
        (circle F.Cu 600))
      (shape
        (circle B.Cu 600))
      (attach off)))
  (network
    (net "Net-(D2-A)"
      (pins R3-2 D2-2))
    (class kicad_default "Net-(D2-A)"
      (circuit
        (use_via "Via[0-1]_600:300_um"))
      (rule
        (width 200)
        (clearance 200))))
  (wiring))
DSN
}

# Does Freerouting at $1 (with Java $2 for a jar) route the test board within the time limit?
test_freerouting() {
    local program=$1 java=${2:-} dir pid waited=0 limit
    [ -f "$program" ] || return 1
    case "$program" in *.jar) [ -n "$java" ] || return 1 ;; esac
    dir=$(mktemp -d "${TMPDIR:-/tmp}/thingsvu-frcheck.XXXXXX")
    write_test_board "$dir/check.dsn"
    set -- -de "$dir/check.dsn" -do "$dir/check.ses" --gui.enabled=false --api_server.enabled=false \
        --mcp_server.enabled=false --usage_and_diagnostic_data.disable_analytics=true
    case "$program" in
        *.jar) "$java" -Djava.awt.headless=true -jar "$program" "$@" >"$dir/out.txt" 2>&1 </dev/null & ;;
        *) "$program" "$@" >"$dir/out.txt" 2>&1 </dev/null & ;;
    esac
    pid=$!
    limit=$((FREEROUTING_CHECK_SECONDS * 2))
    while kill -0 "$pid" 2>/dev/null && [ "$waited" -lt "$limit" ]; do sleep 0.5; waited=$((waited + 1)); done
    if kill -0 "$pid" 2>/dev/null; then
        kill "$pid" 2>/dev/null || true
        sleep 1
        kill -9 "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        rm -rf "$dir"
        return 1
    fi
    wait "$pid" 2>/dev/null || true
    if [ -f "$dir/check.ses" ]; then rm -rf "$dir"; return 0; fi
    rm -rf "$dir"
    return 1
}

# The major version of a Java, or 0.
java_major() {
    local text
    text=$("$1" -version 2>&1 </dev/null) || true
    printf '%s' "$text" | sed -n 's/.*version "\([0-9][0-9]*\).*/\1/p' | head -n 1 | grep . || echo 0
}

# A Java 25 or newer on this machine, or nothing.
find_java() {
    local candidates='' c
    [ -n "$JAVA_PATH" ] && candidates="$JAVA_PATH"
    [ -n "${JAVA_HOME:-}" ] && candidates="$candidates
$JAVA_HOME/bin/java"
    if [ "$OS" = macos ] && [ -x /usr/libexec/java_home ]; then
        c=$(/usr/libexec/java_home -v 25+ 2>/dev/null || true)
        [ -n "$c" ] && candidates="$candidates
$c/bin/java"
    fi
    has java && candidates="$candidates
$(command -v java)"
    if [ -d "$DATA_DIR/java" ]; then
        candidates="$candidates
$(find "$DATA_DIR/java" -type f -path '*/bin/java' 2>/dev/null)"
    fi
    for root in /usr/lib/jvm /Library/Java/JavaVirtualMachines; do
        [ -d "$root" ] && candidates="$candidates
$(find "$root" -maxdepth 5 -type f -path '*/bin/java' 2>/dev/null)"
    done
    while IFS= read -r c; do
        [ -n "$c" ] && [ -x "$c" ] || continue
        if [ "$(java_major "$c")" -ge 25 ]; then printf '%s\n' "$c"; return 0; fi
    done <<EOF
$candidates
EOF
    return 0
}

# Downloads $1 to $2 and checks its SHA-256 against $3 ($4 names it in messages).
get_checked() {
    fetch "$1" "$2"
    local actual
    actual=$(sha256 "$2")
    if [ -z "$3" ] || [ "$actual" != "$(lower "$3")" ]; then
        rm -f "$2"
        die "The $4 download does not match its published checksum; not using it."
    fi
    say '  checksum verified'
}

# Freerouting found on this machine: "<program>\t<java>" lines.
existing_freerouting() {
    local line java jar root
    # A running one.
    ps -axo command= 2>/dev/null | grep -i 'freerouting[^ /]*\.jar' | grep -v grep | while IFS= read -r line; do
        java=$(printf '%s' "$line" | awk '{print $1}')
        jar=$(printf '%s' "$line" | tr ' ' '\n' | grep -i 'freerouting[^/]*\.jar$' | head -n 1)
        [ -n "$jar" ] && printf '%s\t%s\n' "$jar" "$java"
    done || true
    # Freerouting's own installs (they carry their own Java).
    for root in /Applications/Freerouting.app "$HOME/Applications/Freerouting.app" /opt/freerouting "$HOME/.local/share/freerouting"; do
        [ -d "$root" ] || continue
        jar=$(find "$root" -type f -name 'freerouting*.jar' 2>/dev/null | head -n 1)
        java=$(find "$root" -type f -path '*/bin/java' 2>/dev/null | head -n 1)
        [ -n "$jar" ] && [ -n "$java" ] && printf '%s\t%s\n' "$jar" "$java"
    done
    return 0
}

install_freerouting() {
    mkdir -p "$DATA_DIR"
    local config="$DATA_DIR/config.json" program='' java='' version='' work target listing
    target="$DATA_DIR/freerouting"

    # 1. A copy the user names.
    if [ -n "$FREEROUTING_PATH" ]; then
        [ -f "$FREEROUTING_PATH" ] || die "No Freerouting at $FREEROUTING_PATH."
        program=$(cd "$(dirname "$FREEROUTING_PATH")" && pwd)/$(basename "$FREEROUTING_PATH")
        case "$program" in *.jar) java=$(find_java) ;; esac
        if [ "$SKIP_FREEROUTING_CHECK" != 1 ]; then
            say "Checking that $program routes a test board..."
            if ! test_freerouting "$program" "$java"; then
                case "$program" in *.jar) [ -n "$java" ] || die "Freerouting at $program did not route the test board (no Java 25 found: pass --java-path)." ;; esac
                die "Freerouting at $program did not route the test board."
            fi
        fi
    fi

    # 2. One that is already here.
    if [ -z "$program" ] && [ "$SKIP_FREEROUTING_CHECK" != 1 ] && [ "$DOWNLOAD_FREEROUTING" != 1 ]; then
        while IFS=$'\t' read -r p j; do
            [ -n "$p" ] || continue
            say "Found Freerouting at $p; checking that it routes a test board..."
            if test_freerouting "$p" "$j"; then program=$p; java=$j; break; fi
        done <<EOF
$(existing_freerouting)
EOF
    fi

    # 3 and 4. From its release.
    if [ -z "$program" ]; then
        work=$(mktemp -d "${TMPDIR:-/tmp}/thingsvu-freerouting.XXXXXX")
        listing="$work/release.json"
        if [ "$FREEROUTING_VERSION" = latest ]; then
            fetch "$API_BASE/repos/$FREEROUTING_REPOSITORY/releases/latest" "$listing"
        else
            local tag=$FREEROUTING_VERSION
            case "$tag" in v*) ;; *) tag="v$tag" ;; esac
            fetch "$API_BASE/repos/$FREEROUTING_REPOSITORY/releases/tags/$tag" "$listing"
        fi
        release_assets "$listing" >"$work/assets.tsv"
        local rtag cli_url sums_url cli_name fr_os fr_arch
        rtag=$(head -n 1 "$work/assets.tsv" | cut -f1)
        fr_os=$OS
        fr_arch=$ARCH
        # 3. The native build: no Java needed, when it works.
        cli_url=$(cut -f3 "$work/assets.tsv" | grep -E "/freerouting-cli-[^/]*-$fr_os-$fr_arch\.tar\.gz$" | head -n 1 || true)
        sums_url=$(cut -f3 "$work/assets.tsv" | grep -E '/freerouting-cli-[^/]*checksums[^/]*$' | head -n 1 || true)
        if [ -n "$cli_url" ] && [ -n "$sums_url" ]; then
            cli_name=$(basename "$cli_url")
            say "Downloading $cli_name from github.com/$FREEROUTING_REPOSITORY ($rtag)"
            fetch "$sums_url" "$work/sums.txt"
            get_checked "$cli_url" "$work/$cli_name" "$(sum_for "$work/sums.txt" "$cli_name")" Freerouting
            rm -rf "$target"
            mkdir -p "$target"
            tar -xzf "$work/$cli_name" -C "$target"
            local exe
            exe=$(find "$target" -type f -name 'freerouting*' ! -name '*.jar' 2>/dev/null | head -n 1)
            if [ -n "$exe" ]; then
                chmod +x "$exe"
                unquarantine "$target"
                if [ "$SKIP_FREEROUTING_CHECK" = 1 ]; then
                    program=$exe
                else
                    say 'Checking that it routes a test board...'
                    if test_freerouting "$exe" ""; then
                        program=$exe
                    else
                        say "  Freerouting's native build $rtag does not route KiCad boards on this machine; using its Java build instead."
                        rm -rf "$target"
                    fi
                fi
            fi
        fi
        # 4. The jar, with Java.
        if [ -z "$program" ]; then
            local jar_line jar_url jar_name jar_digest
            jar_line=$(awk -F'\t' '$3 ~ /\/freerouting-[0-9.]+\.jar$/ { print; exit }' "$work/assets.tsv")
            [ -n "$jar_line" ] || die "Freerouting $rtag has no build this installer can use. Install Freerouting yourself and run again with --freerouting-path."
            jar_url=$(printf '%s' "$jar_line" | cut -f3)
            jar_digest=$(printf '%s' "$jar_line" | cut -f4)
            jar_name=$(basename "$jar_url")
            java=$(find_java)
            if [ -z "$java" ]; then
                # Eclipse Temurin's Java 25 runtime, only for Freerouting.
                local jos jarch jre_json pkg_link pkg_sum pkg_name
                if [ "$OS" = macos ]; then jos=mac; else jos=linux; fi
                if [ "$ARCH" = arm64 ]; then jarch=aarch64; else jarch=x64; fi
                jre_json="$work/jre.json"
                fetch "$ADOPTIUM_API/v3/assets/latest/25/hotspot?os=$jos&architecture=$jarch&image_type=jre&vendor=eclipse" "$jre_json"
                # The archive is binary.package (not binary.installer): read checksum, link, name from it.
                tr ',{}[]' '\n\n\n\n\n' <"$jre_json" | awk -F'"' '
                    /"package" *:/ { inpkg = 1 }
                    /"installer" *:/ { inpkg = 0 }
                    inpkg && /"checksum" *:/ && sum == "" { sum = $4 }
                    inpkg && /"link" *:/ && link == "" { link = $4 }
                    inpkg && /"name" *:/ && name == "" { name = $4 }
                    END { print sum; print link; print name }' >"$work/jre.txt"
                pkg_sum=$(sed -n 1p "$work/jre.txt")
                pkg_link=$(sed -n 2p "$work/jre.txt")
                pkg_name=$(sed -n 3p "$work/jre.txt")
                [ -n "$pkg_link" ] || die 'Eclipse Adoptium lists no Java 25 runtime for this machine. Install Java 25 and run again with --java-path.'
                pkg_name=$(basename "$pkg_name")
                say "No Java 25 found. Downloading $pkg_name from Eclipse Adoptium, for Freerouting only"
                get_checked "$pkg_link" "$work/$pkg_name" "$pkg_sum" 'Java runtime'
                rm -rf "$DATA_DIR/java"
                mkdir -p "$DATA_DIR/java"
                tar -xzf "$work/$pkg_name" -C "$DATA_DIR/java"
                unquarantine "$DATA_DIR/java"
                java=$(find "$DATA_DIR/java" -type f -path '*/bin/java' | head -n 1)
                [ -n "$java" ] || die 'The Java runtime has no bin/java.'
            fi
            say "Downloading $jar_name from github.com/$FREEROUTING_REPOSITORY"
            mkdir -p "$target"
            get_checked "$jar_url" "$target/$jar_name" "$jar_digest" Freerouting
            if [ "$SKIP_FREEROUTING_CHECK" != 1 ]; then
                say 'Checking that it routes a test board...'
                test_freerouting "$target/$jar_name" "$java" || die "Freerouting $rtag did not route the test board with Java at $java."
            fi
            program="$target/$jar_name"
        fi
        version=${rtag#v}
        rm -rf "$work"
    fi
    [ -n "$program" ] || die 'No working Freerouting was found or installed.'
    if [ -n "$java" ]; then say "Using Freerouting: $program (Java: $java)"; else say "Using Freerouting: $program"; fi

    case "$(json_edit "$config" set-router "$program" "$java" "$version")" in
        ok) ;;
        invalid)
            warn "Replacing an unreadable $config"
            rm -f "$config"
            json_edit "$config" set-router "$program" "$java" "$version" >/dev/null ;;
        *) die "Cannot write $config: no python3 found. Install python3, or write {\"freerouting\": \"$program\"} into it yourself." ;;
    esac
    say "Autorouting is on: $config names Freerouting. Restart your assistant to pick it up."
}

if [ "$FREEROUTING_ONLY" = 1 ]; then
    step 'Setting up the autorouter (Freerouting)'
    install_freerouting
    exit 0
fi

# --- 1. Find the files ------------------------------------------------------------------------
step 'Finding the files'
SCRIPT_DIR=
case "${BASH_SOURCE[0]:-}" in
    '' | /dev/* | /proc/*) ;;
    *) SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" 2>/dev/null && pwd) || SCRIPT_DIR= ;;
esac
PACKAGE=
WORK=
cleanup() { [ -n "$WORK" ] && rm -rf "$WORK"; return 0; }
trap cleanup EXIT
if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/bin/kicad-ai-mcp" ]; then
    PACKAGE=$SCRIPT_DIR
    say "Using the files next to this script ($PACKAGE)"
else
    WORK=$(mktemp -d "${TMPDIR:-/tmp}/thingsvu-install.XXXXXX")
    if [ "$VERSION" = latest ]; then
        # /releases/latest would skip pre-releases; take the newest release that is not a draft.
        fetch "$API_BASE/repos/$REPOSITORY/releases?per_page=10" "$WORK/releases.json"
    else
        tag=$VERSION
        case "$tag" in v*) ;; *) tag="v$tag" ;; esac
        fetch "$API_BASE/repos/$REPOSITORY/releases/tags/$tag" "$WORK/releases.json"
    fi
    release_assets "$WORK/releases.json" >"$WORK/assets.tsv"
    RELEASE_TAG=$(awk -F'\t' '$2 != "true" { print $1; exit }' "$WORK/assets.tsv")
    [ -n "$RELEASE_TAG" ] || die "No published release found in $REPOSITORY yet. A release appears a few minutes after a new version is pushed; try again shortly, or download the archive from https://github.com/$REPOSITORY/releases."
    ARCHIVE_URL=$(awk -F'\t' -v t="$RELEASE_TAG" -v p="-$PLATFORM.tar.gz" '$1 == t && substr($3, length($3) - length(p) + 1) == p { print $3; exit }' "$WORK/assets.tsv")
    SUMS_URL=$(awk -F'\t' -v t="$RELEASE_TAG" '$1 == t && $3 ~ /\/SHA256SUMS\.txt$/ { print $3; exit }' "$WORK/assets.tsv")
    [ -n "$ARCHIVE_URL" ] && [ -n "$SUMS_URL" ] || die "Release $RELEASE_TAG has no $PLATFORM package."
    ARCHIVE_NAME=$(basename "$ARCHIVE_URL")
    say "Downloading $ARCHIVE_NAME ($RELEASE_TAG)"
    fetch "$ARCHIVE_URL" "$WORK/$ARCHIVE_NAME"
    fetch "$SUMS_URL" "$WORK/SHA256SUMS.txt"
    expected=$(sum_for "$WORK/SHA256SUMS.txt" "$ARCHIVE_NAME")
    [ -n "$expected" ] && [ "$expected" = "$(sha256 "$WORK/$ARCHIVE_NAME")" ] || die 'The download does not match its published checksum; not installing.'
    say 'Checksum verified.'
    mkdir -p "$WORK/files"
    tar -xzf "$WORK/$ARCHIVE_NAME" -C "$WORK/files"
    PACKAGE=$(dirname "$(dirname "$(find "$WORK/files" -type f -path '*/bin/kicad-ai-mcp' | head -n 1)")")
fi
MCP_SOURCE="$PACKAGE/bin/kicad-ai-mcp"
PLUGIN_EXE="$PACKAGE/bin/kicad-ai-plugin"
PLUGIN_FILES="$PACKAGE/plugin"
for f in "$MCP_SOURCE" "$PLUGIN_EXE" "$PLUGIN_FILES/plugin.json"; do
    [ -f "$f" ] || die "The package is incomplete: $f is missing."
done

# --- 2. The MCP server ------------------------------------------------------------------------
step 'Installing the MCP server'
mkdir -p "$INSTALL_DIR"
MCP="$INSTALL_DIR/kicad-ai-mcp"
# Copy next to it and rename, so a server an assistant is running keeps its old file.
cp "$MCP_SOURCE" "$MCP.new" && chmod 755 "$MCP.new" && mv -f "$MCP.new" "$MCP" || die "Cannot write $MCP."
unquarantine "$MCP"
say "Installed $MCP"
# Keep the uninstaller where it can be found later, even after a one-line install.
if [ -f "$PACKAGE/uninstall.sh" ]; then
    cp "$PACKAGE/uninstall.sh" "$DATA_DIR/uninstall.sh"
    chmod 755 "$DATA_DIR/uninstall.sh"
fi

# --- 3. The KiCad plugin ----------------------------------------------------------------------
# KiCad 11 runs plugins from <KiCad user folder>/<version>/plugins/<identifier>.
is_plugin_version() { # 10.99 and later
    local major=${1%%.*} minor=${1#*.}
    [ "$major" -gt 10 ] || { [ "$major" -eq 10 ] && [ "$minor" -ge 99 ]; }
}
PLUGIN_TARGETS=
if [ "$NO_PLUGIN" != 1 ]; then
    step 'Installing the KiCad plugin'
    TARGET_DIRS=
    OLD_KICAD=0
    while IFS= read -r root; do
        [ -n "$root" ] || continue
        if [ -n "$KICAD_VERSIONS" ]; then
            # Only the first folder: the one KiCad uses for a native install.
            for v in $(printf '%s' "$KICAD_VERSIONS" | tr ',' ' '); do
                TARGET_DIRS="$TARGET_DIRS
$root/$v"
            done
            break
        fi
        [ -d "$root" ] || continue
        for d in "$root"/*/; do
            [ -d "$d" ] || continue
            v=$(basename "$d")
            printf '%s' "$v" | grep -Eq '^[0-9]+\.[0-9]+$' || continue
            if is_plugin_version "$v"; then TARGET_DIRS="$TARGET_DIRS
$root/$v"
            elif [ "${v%%.*}" -eq 10 ]; then OLD_KICAD=1; fi
        done
    done <<EOF
$KICAD_ROOTS
EOF
    if [ "$OLD_KICAD" = 1 ]; then
        say 'KiCad 10 found: it cannot run schematic-editor plugins, so no plugin is installed there.'
        say 'The MCP server still works with KiCad 10 through the schematic file (provider "file").'
    fi
    if [ -z "$(printf '%s' "$TARGET_DIRS" | tr -d '[:space:]')" ]; then
        say "No KiCad 11 user folder found under $(printf '%s' "$KICAD_ROOTS" | head -n 1)."
        say 'Start KiCad 11 once, then run this installer again (or pass --kicad-version 11.0).'
    fi
    while IFS= read -r dir; do
        [ -n "$dir" ] || continue
        target="$dir/plugins/com.thingsvu.kicad-ai"
        mkdir -p "$target/icons"
        cp "$PLUGIN_EXE" "$target/kicad-ai-plugin.new" && chmod 755 "$target/kicad-ai-plugin.new" && mv -f "$target/kicad-ai-plugin.new" "$target/kicad-ai-plugin"
        cp "$PLUGIN_FILES/plugin.json" "$target/plugin.json"
        cp "$PLUGIN_FILES"/icons/*.png "$target/icons/"
        unquarantine "$target"
        v=$(basename "$dir")
        say "Installed the plugin for KiCad $v ($target)"
        PLUGIN_TARGETS="${PLUGIN_TARGETS:+$PLUGIN_TARGETS, }$v"
    done <<EOF
$TARGET_DIRS
EOF
fi

# --- 4. AI assistants -------------------------------------------------------------------------
CONFIGURED=
if [ "$SKIP_CLIENTS" != 1 ]; then
    step 'Connecting your AI assistant'
    if client_on claude-code; then
        if ! has claude; then
            say 'Claude Code: not found on PATH (skipping).'
        elif ask 'Add the KiCad tools to Claude Code?'; then
            # Replace an earlier entry; it is fine if there was none.
            claude mcp remove kicad-ai --scope user >/dev/null 2>&1 || true
            if claude mcp add --scope user kicad-ai -- "$MCP" >/dev/null 2>&1; then
                CONFIGURED="Claude Code"
                say 'Claude Code: added "kicad-ai".'
            else
                warn 'Claude Code: "claude mcp add" failed; add it by hand (see the README).'
            fi
        fi
    fi
    if client_on claude-desktop; then
        if [ ! -d "$(dirname "$CLAUDE_DESKTOP_CONFIG")" ]; then
            say 'Claude Desktop: not found (skipping).'
        elif ask 'Add the KiCad tools to Claude Desktop?'; then
            backup=
            if [ -f "$CLAUDE_DESKTOP_CONFIG" ]; then
                backup="$CLAUDE_DESKTOP_CONFIG.bak-$(date +%Y%m%d%H%M%S)"
                cp "$CLAUDE_DESKTOP_CONFIG" "$backup"
            fi
            case "$(json_edit "$CLAUDE_DESKTOP_CONFIG" set-server kicad-ai "$MCP")" in
                ok)
                    [ -n "$backup" ] && say "Claude Desktop: kept your old settings in $backup"
                    CONFIGURED="${CONFIGURED:+$CONFIGURED, }Claude Desktop"
                    say 'Claude Desktop: added "kicad-ai".' ;;
                invalid)
                    [ -n "$backup" ] && rm -f "$backup"
                    warn "Claude Desktop: $CLAUDE_DESKTOP_CONFIG is not valid JSON; leaving it alone." ;;
                *)
                    [ -n "$backup" ] && rm -f "$backup"
                    warn "Claude Desktop: no python3 to edit its settings; add this under \"mcpServers\" in $CLAUDE_DESKTOP_CONFIG:"
                    say "  \"kicad-ai\": { \"command\": \"$MCP\", \"args\": [] }" ;;
            esac
        fi
    fi
fi

# --- 4a. Parts lookup: the pcbparts MCP -------------------------------------------------------
# thingsvu-tools finds which parts a BOM still needs (bom_review, parts_lookup); the search itself is
# done by the pcbparts MCP, a separate free service (no key). Part values and package names go to
# it when the assistant searches, so it is asked about every time.
PARTS_NOTE=
if [ "$SKIP_CLIENTS" != 1 ] && [ "$NO_PARTS_LOOKUP" != 1 ]; then
    step 'Looking up parts (pcbparts MCP)'
    say 'To fill in manufacturer and supplier part numbers, your assistant needs a parts-lookup service.'
    say "thingsvu-tools works with the pcbparts MCP ($PARTS_LOOKUP_URL): JLCPCB, Mouser and DigiKey parts, stock and prices."
    say 'It is a separate service run by someone else; the part values and packages your assistant searches for are sent to it. Nothing else is.'
    if client_on claude-code && has claude; then
        if ask 'Add the pcbparts MCP to Claude Code?'; then
            claude mcp remove pcbparts --scope user >/dev/null 2>&1 || true
            if claude mcp add --scope user --transport http pcbparts "$PARTS_LOOKUP_URL" >/dev/null 2>&1; then
                PARTS_NOTE='added to Claude Code'
                say 'Claude Code: added "pcbparts".'
            else
                warn "Claude Code: could not add pcbparts; run: claude mcp add --transport http pcbparts $PARTS_LOOKUP_URL"
            fi
        else
            PARTS_NOTE="not added; to add it later: claude mcp add --transport http pcbparts $PARTS_LOOKUP_URL"
        fi
    fi
    if client_on claude-desktop; then
        say "Claude Desktop: add $PARTS_LOOKUP_URL yourself under Settings > Connectors > Add custom connector (this installer does not edit that for remote servers)."
        [ -n "$PARTS_NOTE" ] || PARTS_NOTE="for Claude Desktop add $PARTS_LOOKUP_URL as a custom connector"
    fi
fi

# --- 4b. The autorouter (optional) ------------------------------------------------------------
ROUTER_NOTE=
run_freerouting_setup() {
    step 'Setting up the autorouter (Freerouting)'
    # In a subshell, so a failure here is a warning, not the end of the install.
    if (install_freerouting); then ROUTER_NOTE='on (Freerouting)'
    else warn 'Autorouting was not set up (see the message above).'; ROUTER_NOTE='not set up (see the warning above)'; fi
}
if [ "$WITH_FREEROUTING" = 1 ] || [ -n "$FREEROUTING_PATH" ]; then
    run_freerouting_setup
elif [ "$YES" != 1 ]; then
    if read_answer 'Also set up whole-board autorouting? It uses Freerouting, a separate open-source program from github.com/freerouting/freerouting (and a Java runtime from Adoptium if you have none) [y/N]'; then
        case "$REPLY" in [yY]*) run_freerouting_setup ;; esac
    fi
fi

# --- 5. What next -----------------------------------------------------------------------------
step 'Done'
say "MCP server:   $MCP"
[ -n "$PLUGIN_TARGETS" ] && say "KiCad plugin: installed for KiCad $PLUGIN_TARGETS"
[ -n "$CONFIGURED" ] && say "Connected:    $CONFIGURED (restart it to pick up the new tools)"
[ -n "$ROUTER_NOTE" ] && say "Autorouter:   $ROUTER_NOTE"
[ -n "$PARTS_NOTE" ] && say "Parts lookup: $PARTS_NOTE"
cat <<EOF

Next steps
  1. Other AI assistants: run this server over stdio. The command is
       $MCP
     For VS Code, add it to .vscode/mcp.json:
       { "servers": { "kicad-ai": { "type": "stdio", "command": "$MCP" } } }
  2. KiCad 11 (live editing): Preferences > Plugins > enable the KiCad API, restart KiCad, open the
     Schematic Editor, and press the "KiCad AI: connect" toolbar button.
  3. KiCad 10 or no KiCad running: ask your assistant to open the .kicad_sch file with the "file" provider.
  4. Part numbers: add the pcbparts MCP ($PARTS_LOOKUP_URL) to your assistant if you have not; then ask
     "Review the BOM and fill in the part numbers".
  5. Try it: "Open <your project>.kicad_sch and call session_status".
  To remove everything later: $DATA_DIR/uninstall.sh
EOF
