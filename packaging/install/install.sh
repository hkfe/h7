#!/bin/sh
# Installs H7 on Linux and macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/hkfe/h7/master/packaging/install/install.sh | sh
#   curl -fsSL <that url> | sh -s -- --yes --dir ~/.h7
#
# It asks how to install (the latest release, the nightly build, or a build
# from source), where (~/.h7) and whether to put it on the PATH, then
# downloads the release archive for this machine and its SHA256SUMS from
# GitHub, checks the archive's SHA-256 and hands it to the updater inside it
# (h7up install-archive), which installs it the way h7 update does:
# <home>/versions/<version>, <home>/bin, install.json. From source it clones
# staging and runs install.py. --uninstall removes it. sh --help lists the
# options. Windows: install.ps1.

set -eu

REPO=hkfe/h7
SCRIPT_URL=https://raw.githubusercontent.com/$REPO/master/packaging/install/install.sh
# Overridden by the tests, which serve a fake release on 127.0.0.1.
API=${H7_RELEASES_API:-https://api.github.com/repos/$REPO}
DOWNLOAD=${H7_RELEASES_DOWNLOAD:-https://github.com/$REPO/releases/download}
CLONE_URL=${H7_CLONE_URL:-https://github.com/$REPO.git}
BRANCH=staging

# --- Options --------------------------------------------------------------------

yes=0
channel=
version=
dir=
from_source=0
no_path=0
uninstall=0
help=0
bad=
while [ $# -gt 0 ]; do
    case $1 in
        -y | --yes) yes=1 ;;
        --channel | --version | --dir)
            if [ $# -lt 2 ]; then
                bad="$1 needs a value (see --help)"
                break
            fi
            case $1 in
                --channel) channel=$2 ;;
                --version) version=$2 ;;
                --dir) dir=$2 ;;
            esac
            shift
            ;;
        --channel=*) channel=${1#*=} ;;
        --version=*) version=${1#*=} ;;
        --dir=*) dir=${1#*=} ;;
        --from-source) from_source=1 ;;
        --no-path) no_path=1 ;;
        --uninstall) uninstall=1 ;;
        -h | --help) help=1 ;;
        *)
            bad="unknown option $1 (see --help)"
            break
            ;;
    esac
    shift
done

# --- The terminal -----------------------------------------------------------------

# Questions go to the terminal even when this script comes through a pipe.
ask_ok=0
if [ "$yes" = 0 ] && (: </dev/tty) 2>/dev/null; then
    ask_ok=1
fi
tty=0
[ -t 1 ] && [ "${TERM:-}" != dumb ] && tty=1
# For the tests and the screenshots: H7_INSTALL_UI=tty draws as on a
# terminal, =plain draws plain lines.
case ${H7_INSTALL_UI:-} in
    tty) tty=1 ;;
    plain) tty=0 ;;
esac
color=0
[ "$tty" = 1 ] && [ -z "${NO_COLOR:-}" ] && color=1
utf8=0
case ${LC_ALL:-${LC_CTYPE:-${LANG:-}}} in
    *UTF-8* | *utf-8* | *UTF8* | *utf8*) utf8=1 ;;
esac
[ "${H7_INSTALL_UI:-}" = tty ] && utf8=1

width=${COLUMNS:-}
if [ -z "$width" ] && [ "$tty" = 1 ]; then
    width=$(stty size </dev/tty 2>/dev/null | cut -d' ' -f2) || width=
    [ -n "$width" ] || width=$(tput cols 2>/dev/null) || width=
fi
case $width in '' | *[!0-9]*) width=80 ;; esac
[ "$width" -ge 40 ] || width=40
[ "$width" -le 96 ] || width=96

# The palette of h7 update (packaging/h7up/ui.py): H7's orange #FF6A1F and
# greys, 24-bit where the terminal says it has it, else the nearest of
# the 256 colours; the terminal's own green, red and yellow for results.
E=$(printf '\033')
if [ "$color" = 1 ]; then
    case ${COLORTERM:-} in
        truecolor | 24bit)
            c_accent="${E}[38;2;255;106;31m" c_text="${E}[38;2;236;236;236m" c_body="${E}[38;2;204;204;204m"
            c_dim="${E}[38;2;138;138;138m" c_faint="${E}[38;2;95;95;95m" c_ok="${E}[32m"
            c_err="${E}[31m" c_warn="${E}[33m"
            ;;
        *)
            c_accent="${E}[38;5;202m" c_text="${E}[38;5;255m" c_body="${E}[38;5;252m" c_dim="${E}[38;5;245m"
            c_faint="${E}[38;5;240m" c_ok="${E}[32m" c_err="${E}[31m" c_warn="${E}[33m"
            ;;
    esac
    c_bold="${E}[1m" c_off="${E}[0m"
else
    c_accent="" c_text="" c_body="" c_dim="" c_faint="" c_ok="" c_err="" c_warn="" c_bold="" c_off=""
fi
if [ "$utf8" = 1 ] && [ "$tty" = 1 ]; then
    g_h='─' g_v='│' g_tl='╭' g_tr='╮' g_bl='╰' g_br='╯'
    m_ok='✓' m_fail='✗' m_warn='▲' m_skip='–' spin='⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏'
else
    g_h='-' g_v='|' g_tl='+' g_tr='+' g_bl='+' g_br='+'
    # shellcheck disable=SC1003 # a backslash, the last frame
    m_ok='+' m_fail='x' m_warn='!' m_skip='-' spin='| / - \'
fi
spin_n=0
started=$(date +%s 2>/dev/null || echo 0)
# Text that is padded stays ASCII: sh counts bytes, not characters.

out() { printf '%s\n' "$*"; }
# paint COLOUR TEXT
paint() { printf '%s%s%s' "$1" "$2" "${1:+$c_off}"; }
# limit TEXT N: TEXT, its middle cut to fit N columns.
limit() {
    printf '%s\n' "$1" | awk -v n="$2" '{
        if (n < 8) n = 8
        if (length($0) <= n) { print; next }
        k = n - 3; h = int(k / 2)
        print substr($0, 1, h) "..." substr($0, length($0) - (k - h) + 1)
    }'
}
# wrap TEXT N: TEXT in lines of at most N columns.
wrap() {
    printf '%s\n' "$1" | awk -v n="$2" '{
        line = ""
        for (i = 1; i <= NF; i++) {
            w = $i
            if (length(w) > n) { k = n - 3; h = int(k / 2); w = substr(w, 1, h) "..." substr(w, length(w) - (k - h) + 1) }
            if (line != "" && length(line) + 1 + length(w) > n) { print line; line = w }
            else if (line != "") line = line " " w
            else line = w
        }
        if (line != "") print line
    }'
}
padr() { # TEXT N: TEXT, then spaces up to N columns.
    printf '%s%s' "$1" "$(repeat ' ' $(($2 - ${#1})))"
}
repeat() { # TEXT N
    i=0 r=
    while [ "$i" -lt "$2" ]; do
        r=$r$1
        i=$((i + 1))
    done
    printf '%s' "$r"
}

header() { # WHAT SUB
    out ""
    if [ "$tty" = 1 ]; then
        out "  $(paint "$c_bold$c_accent" H7)  $(paint "$c_text" "$1")"
        [ -z "$2" ] || out "  $(paint "$c_dim" "$2")"
        out ""
    else
        if [ -n "$2" ]; then out "H7 $1 ($2)"; else out "H7 $1"; fi
    fi
}

step_n=0
step_total=0
step_label=
step_open=0
# step_line STATUS DETAIL: one line per step. Off a terminal: number, name,
# one status word, what it did. On one, as h7 update shows a step: a
# spinner while it runs (it moves with each progress line), then a check,
# a cross, a warning or a dash, the name and what it did.
step_line() {
    if [ "$tty" = 0 ]; then
        printf '[%s/%s] %-8s %-4s %s\n' "$step_n" "$step_total" "$step_label" "$1" "$2" | sed 's/ *$//'
        return
    fi
    # One column short of the width: a line that fills it wraps in some terminals.
    room=$((width - 2 - 2 - 10 - 1))
    status=$1
    d=$(limit "$2" "$room")
    case $status in
        ok) mark=$(paint "$c_ok" "$m_ok") ;;
        fail) mark=$(paint "$c_err" "$m_fail") ;;
        warn) mark=$(paint "$c_warn" "$m_warn") ;;
        skip) mark=$(paint "$c_dim" "$m_skip") ;;
        *)
            spin_n=$((spin_n + 1))
            # shellcheck disable=SC2086 # the frames, one word each
            set -- $spin
            shift $((spin_n % $#))
            mark=$(paint "$c_accent" "$1")
            ;;
    esac
    case $status in
        fail) dc=$c_err ;;
        '' | skip) dc=$c_dim ;;
        *) dc=$c_body ;;
    esac
    printf '\r  %s %s%s%s' "$mark" "$(paint "$c_text" "$(padr "$step_label" 10)")" \
        "$(paint "$dc" "$d")" "${E}[K"
}
step() { # LABEL DETAIL
    step_n=$((step_n + 1))
    step_label=$1
    step_open=1
    [ "$tty" = 0 ] || step_line '' "$2"
}
progress() { # DETAIL
    [ "$tty" = 0 ] || [ "$step_open" = 0 ] || step_line '' "$1"
}
done_step() { # STATUS DETAIL
    step_line "$1" "$2"
    [ "$tty" = 0 ] || printf '\n'
    step_open=0
}
note() { # TEXT [COLOUR]
    wrap "$1" $((width - 19)) | while IFS= read -r l; do
        if [ "$tty" = 1 ]; then out "                 $(paint "${2:-$c_dim}" "$l")"; else out "      $l"; fi
    done
}

# box TITLE, then rows on stdin: "label<TAB>value", or an empty line for a gap.
box() {
    out ""
    tab=$(printf '\t')
    if [ "$tty" = 0 ]; then
        out "$1"
        while IFS= read -r row; do
            [ -n "$row" ] || continue
            printf '  %-11s %s\n' "${row%%"$tab"*}" "${row#*"$tab"}"
        done
        return
    fi
    inner=$((width - 6))
    edge_top="$g_tl$(repeat "$g_h" $((inner + 2)))$g_tr"
    edge_bottom="$g_bl$(repeat "$g_h" $((inner + 2)))$g_br"
    out "  $(paint "$c_faint" "$edge_top")"
    boxline "$1" "$(paint "$c_bold$c_accent" "$1")"
    boxline "" ""
    while IFS= read -r row; do
        if [ -z "$row" ]; then
            boxline "" ""
            continue
        fi
        label=$(printf '%-12s' "${row%%"$tab"*}")
        first=1
        wrap "${row#*"$tab"}" $((inner - 12)) >"$tmp/wrap"
        while IFS= read -r l; do
            [ "$first" = 1 ] || label='            '
            first=0
            boxline "$label$l" "$(paint "$c_dim" "$label")$(paint "$c_text" "$l")"
        done <"$tmp/wrap"
    done
    out "  $(paint "$c_faint" "$edge_bottom")"
}
boxline() { # PLAIN PAINTED
    pad=$((inner - ${#1}))
    [ "$pad" -ge 0 ] || pad=0
    out "  $(paint "$c_faint" "$g_v") $2$(repeat ' ' "$pad") $(paint "$c_faint" "$g_v")"
}

# die MESSAGE: the open step fails, and MESSAGE says what to do.
die() {
    [ "$step_open" = 0 ] || done_step fail ''
    out "" >&2
    if [ "$tty" = 1 ]; then
        first=1
        out "  $(paint "$c_err" "$m_fail") $(paint "$c_bold$c_err" Error)" >&2
        printf '%s\n' "$*" | while IFS= read -r para; do
            wrap "$para" $((width - 6))
        done | while IFS= read -r l; do
            out "    $(paint "$c_text" "$l")"
        done >&2
        out "" >&2
    else
        printf 'error: %s\n' "$*" >&2
    fi
    exit 1
}

# ask QUESTION DEFAULT [SHOWN]: the answer, or DEFAULT for an empty one.
ask() {
    printf '  %s %s ' "$(paint "$c_text" "$1")" "$(paint "$c_dim" "[${3:-$2}]")" >/dev/tty
    answer=
    read -r answer </dev/tty || answer=
    [ -n "$answer" ] || answer=$2
}

have() { command -v "$1" >/dev/null 2>&1; }

usage() {
    if [ "$tty" = 0 ]; then
        cat <<EOF
Installs H7 (https://github.com/$REPO).

  curl -fsSL $SCRIPT_URL | sh
  curl -fsSL $SCRIPT_URL | sh -s -- [options]

  --yes            Ask nothing: take the defaults and the options given
  --channel NAME   stable (the latest release; the default), or nightly
                   (a build of staging, every night; h7 update then follows it)
  --version X      Install release X (0.3.0) instead of the latest
  --dir PATH       Install into PATH (default: \$H7_HOME, else ~/.h7)
  --from-source    Clone the staging branch and build it (needs git, Rust
                   and Node.js with npm, or Bun)
  --no-path        Leave your PATH and shell startup files alone
  --uninstall      Stop H7 and remove its folder and its PATH line
  -h, --help       Show this

With no terminal to ask on (in CI, say), it takes the defaults and says so.
Every way needs Python 3.9 or newer: h7 update and plugins use it too.
NO_COLOR turns the colours off.
EOF
        return
    fi
    header installer "Installs H7, the agent CLI, on Linux and macOS."
    out "  $(paint "$c_accent" Usage)"
    out "    $(paint "$c_text" "curl -fsSL $SCRIPT_URL | sh")"
    out "    $(paint "$c_text" "curl -fsSL $SCRIPT_URL | sh -s --") $(paint "$c_dim" '[options]')"
    out ""
    out "  $(paint "$c_accent" Options)"
    tab=$(printf '\t')
    while IFS= read -r row; do
        name=${row%%"$tab"*}
        wrap "${row#*"$tab"}" $((width - 22)) | while IFS= read -r l; do
            out "    $(paint "$c_text" "$(printf '%-16s' "$name")")$(paint "$c_body" "$l")"
            name=
        done
    done <<EOF
--yes	Ask nothing: take the defaults and the options given
--channel NAME	stable (the latest release; the default) or nightly (a build of staging, every night; h7 update then follows it)
--version X	Install release X (0.3.0) instead of the latest
--dir PATH	Install into PATH (default: \$H7_HOME, else ~/.h7)
--from-source	Clone the staging branch and build it (needs git, Rust, and Node.js with npm or Bun)
--no-path	Leave your PATH and shell startup files alone
--uninstall	Stop H7 and remove its folder and its PATH line
-h, --help	Show this
EOF
    out ""
    wrap "With no terminal to ask on (in CI, say), it takes the defaults and says so. Every way needs Python 3.9 or newer: h7 update and plugins use it too. NO_COLOR turns the colours off." $((width - 4)) |
        while IFS= read -r l; do out "  $(paint "$c_dim" "$l")"; done
    out ""
}

tmp=$(mktemp -d 2>/dev/null || mktemp -d -t h7-install)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 130' INT TERM

if [ "$help" = 1 ]; then
    usage
    exit 0
fi
[ -z "$bad" ] || die "$bad"

# shown PATH: PATH with ~ for the home folder.
shown() {
    case $1 in "$HOME"/*) printf '~%s' "${1#"$HOME"}" ;; *) printf '%s' "$1" ;; esac
}

resolve_dir() { # GIVEN DEFAULT
    d=$1
    [ -n "$d" ] || d=$2
    # A ~ typed at the prompt is the home folder, as the shell would have it.
    # shellcheck disable=SC2088
    case $d in
        "~") d=$HOME ;;
        "~/"*) d=$HOME/${d#"~/"} ;;
    esac
    case $d in
        /*) ;;
        *) d=$(pwd)/$d ;;
    esac
    printf '%s' "${d%/}"
}

# The startup file a new shell reads, and the line that puts bin on its PATH.
startup_file() {
    line="export PATH=\"$bin:\$PATH\""
    case ${SHELL:-} in
        */zsh) rc=${ZDOTDIR:-$HOME}/.zshrc ;;
        */bash)
            rc=$HOME/.bashrc
            [ "$(uname -s)" != Darwin ] || rc=$HOME/.bash_profile
            ;;
        */fish)
            rc=$HOME/.config/fish/conf.d/h7.fish
            line="fish_add_path \"$bin\""
            ;;
        *) rc=$HOME/.profile ;;
    esac
}

# --- Uninstall --------------------------------------------------------------------

if [ "$uninstall" = 1 ]; then
    dir=$(resolve_dir "$dir" "${H7_HOME:-$HOME/.h7}")
    bin=$dir/bin
    header uninstaller "$(shown "$dir")"
    [ -d "$dir" ] || die "there is no H7 in $dir. Pass --dir with the folder it is in."
    if [ ! -f "$dir/install.json" ] && [ ! -e "$bin/h7" ] && [ ! -d "$dir/versions" ]; then
        die "$dir does not look like an H7 folder (no install.json, bin/h7 or versions), so nothing was removed."
    fi
    case $dir in / | "$HOME") die "$dir is not an H7 folder, so nothing was removed." ;; esac
    if [ "$yes" = 0 ]; then
        [ "$ask_ok" = 1 ] || die "removing H7 needs a yes: run it again with --yes, or in a terminal"
        ask "Remove $(shown "$dir") and everything in it (chats, settings, plugins)?" n y/N
        out ""
        case $answer in
            y | Y | yes | Yes | YES) ;;
            *)
                out "  Nothing was removed."
                exit 0
                ;;
        esac
    fi
    step_total=3
    step stop "stopping h7-server"
    if [ -x "$bin/h7" ]; then
        H7_HOME=$dir "$bin/h7" stop >/dev/null 2>&1 || true
        done_step ok "h7-server is not running"
    else
        done_step skip "no installed h7 to stop it with"
    fi
    step remove "$dir"
    rm -rf "$dir" || die "cannot remove $dir. Close every H7 window, then run this again."
    done_step ok "removed $(shown "$dir")"
    step path "shell startup files"
    cleaned=
    for f in "$HOME/.bashrc" "$HOME/.bash_profile" "$HOME/.profile" "${ZDOTDIR:-$HOME}/.zshrc" "$HOME/.config/fish/conf.d/h7.fish"; do
        if [ ! -f "$f" ] || ! grep -Fq "$bin" "$f"; then
            continue
        fi
        if [ "$f" = "$HOME/.config/fish/conf.d/h7.fish" ]; then
            rm -f "$f"
        else
            awk -v a="export PATH=\"$bin:\$PATH\"" '$0 == "# H7 (https://h7.adam.lol)" || $0 == "# H7 (https://h7.dev)" || $0 == a { next } { print }' "$f" >"$tmp/rc"
            cat "$tmp/rc" >"$f"
        fi
        cleaned="$cleaned $(shown "$f")"
    done
    if [ -n "$cleaned" ]; then done_step ok "removed its line from${cleaned}"; else done_step skip "no startup file named $(shown "$bin")"; fi
    printf 'removed\t%s\nreinstall\trun the install command again:\n' "$(shown "$dir")" | box "H7 is uninstalled"
    out "  $(paint "$c_text" "curl -fsSL $SCRIPT_URL | sh")"
    out ""
    exit 0
fi

# --- What and where -----------------------------------------------------------------

case $channel in
    '' | stable) ;;
    nightly) ;;
    source) from_source=1 ;;
    *) die "unknown channel $channel. Use --channel stable or --channel nightly." ;;
esac
version=${version#v}
if [ "$from_source" = 1 ] && [ -n "$version" ]; then
    die "--version picks a release; it does not go with --from-source"
fi
if [ "$channel" = nightly ] && [ -n "$version" ]; then
    die "--version picks a release; it does not go with --channel nightly"
fi

target() {
    os=$(uname -s)
    cpu=$(uname -m)
    case $cpu in
        x86_64 | amd64) cpu=x86_64 ;;
        arm64 | aarch64) cpu=aarch64 ;;
    esac
    case $os in
        Darwin)
            # An Intel shell under Rosetta on Apple silicon still gets the native build.
            if [ "$cpu" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
                cpu=aarch64
            fi
            case $cpu in
                aarch64) echo aarch64-apple-darwin ;;
                x86_64) echo x86_64-apple-darwin ;;
                *) return 1 ;;
            esac
            ;;
        Linux)
            if ldd --version 2>&1 | grep -qi musl; then
                return 1
            fi
            case $cpu in
                x86_64) echo x86_64-unknown-linux-gnu ;;
                aarch64) echo aarch64-unknown-linux-gnu ;;
                *) return 1 ;;
            esac
            ;;
        *) return 1 ;;
    esac
}
case $(uname -s) in
    Darwin) platform="macOS $(uname -m)" ;;
    *) platform="$(uname -s) $(uname -m)" ;;
esac

header installer "$platform"
if [ "$yes" = 0 ] && [ "$ask_ok" = 0 ]; then
    out "note: no terminal to ask on, so taking the defaults (see --help for the options)"
fi

if [ "$from_source" = 0 ] && [ -z "$channel" ] && [ -z "$version" ] && [ "$ask_ok" = 1 ]; then
    {
        out "  $(paint "$c_text" "How do you want to install H7?")"
        out "    $(paint "$c_accent" 1)  $(paint "$c_text" "stable   ")$(paint "$c_dim" "the latest release (recommended)")"
        out "    $(paint "$c_accent" 2)  $(paint "$c_text" "nightly  ")$(paint "$c_dim" "a build of staging, every night; may be broken")"
        out "    $(paint "$c_accent" 3)  $(paint "$c_text" "source   ")$(paint "$c_dim" "clone staging and build it; needs git, Rust, Node.js")"
    } >/dev/tty
    while :; do
        ask Choice 1
        case $answer in
            1 | stable) break ;;
            2 | nightly)
                channel=nightly
                break
                ;;
            3 | source)
                from_source=1
                break
                ;;
            *) out "  $(paint "$c_warn" "Choose 1, 2 or 3.")" >/dev/tty ;;
        esac
    done
fi
[ -n "$channel" ] || channel=stable
[ "$from_source" = 0 ] || channel=source

default_dir=${H7_HOME:-$HOME/.h7}
if [ -z "$dir" ] && [ "$ask_ok" = 1 ]; then
    ask "Install folder" "$default_dir" "$(shown "$default_dir")"
    dir=$answer
fi
dir=$(resolve_dir "$dir" "$default_dir")
bin=$dir/bin

add_path=0
path_there=0
startup_file
case ":$PATH:" in *":$bin:"*) path_there=1 ;; esac
if [ "$no_path" = 0 ] && [ "$path_there" = 0 ]; then
    if [ -f "$rc" ] && grep -Fq "$bin" "$rc"; then
        add_path=1
    elif [ "$ask_ok" = 1 ]; then
        ask "Add $(shown "$bin") to your PATH in $(shown "$rc")?" y Y/n
        case $answer in y | Y | yes | Yes | YES) add_path=1 ;; esac
    else
        add_path=1
    fi
fi
[ "$ask_ok" = 0 ] || out "" >/dev/tty

# --- Python -------------------------------------------------------------------------

python=
for candidate in python3 python; do
    if have "$candidate" && "$candidate" -c 'import sys; sys.exit(sys.version_info < (3, 9))' 2>/dev/null; then
        python=$candidate
        break
    fi
done
[ -n "$python" ] || die "H7 needs Python 3.9 or newer (for this install, h7 update and plugins), and none was found (tried python3 and python). Install it with your package manager or from https://www.python.org/downloads/, then run this again."
export PYTHONDONTWRITEBYTECODE=1

# --- From source ----------------------------------------------------------------------

install_from_source() {
    step_total=5
    step tools "git, Rust and Node.js"
    missing=
    have git || missing="$missing, git"
    have cargo || missing="$missing, Rust 1.95 or newer (cargo; https://rustup.rs)"
    if ! have bun && ! { have node && have npm; }; then
        missing="$missing, Node.js with npm (https://nodejs.org) or Bun"
    fi
    if [ -n "$missing" ]; then
        done_step fail "missing: ${missing#, }"
        die "building H7 needs what is missing here: ${missing#, }. Install it and run this again, or install a release instead."
    fi
    js=Node.js
    have bun && js=Bun
    done_step ok "git, cargo, $js"
    src=$dir/src
    step clone "$CLONE_URL ($BRANCH)"
    if [ ! -d "$src/.git" ]; then
        mkdir -p "$dir"
        GIT_TERMINAL_PROMPT=0 git clone --quiet --branch "$BRANCH" "$CLONE_URL" "$src" >"$tmp/git.log" 2>&1 ||
            die "git clone failed: $(tr '\n' ' ' <"$tmp/git.log") Check your connection and try again."
        done_step ok "$(shown "$src")"
    else
        done_step skip "$(shown "$src") is there; install.py brings it up to date"
    fi
    step build "cargo and the web UI; this takes a few minutes"
    [ "$tty" = 0 ] || printf '\n'
    step_open=0
    # Run a copy of install.py, from outside the clone: on its own it
    # brings the clone up to date (fast-forward only) before it builds.
    cp "$src/install.py" "$tmp/install.py"
    if ! "$python" "$tmp/install.py" --home "$dir" --no-path; then
        done_step fail "install.py failed"
        die "the build failed (its output is above). Fix what it names and run this again."
    fi
    done_step ok "built and installed in $(shown "$dir")"
    version=$(cat "$dir/current" 2>/dev/null || echo "from source")
}

# --- From a release -------------------------------------------------------------------

fetch() { # URL FILE
    if have curl; then
        curl -fsSL --retry 2 -o "$2" "$1"
    elif have wget; then
        wget -q -O "$2" "$1"
    else
        die "neither curl nor wget is installed. Install one of them and run this again."
    fi
}

size_of() { # BYTES
    awk -v b="$1" 'BEGIN {
        if (b >= 1048576) printf "%.1f MB", b / 1048576
        else if (b >= 1024) printf "%d KB", b / 1024
        else printf "%d B", b
    }'
}

# fetch_shown URL FILE NAME: fetch, with how far it is on a terminal.
fetch_shown() {
    if [ "$tty" = 0 ] || ! have curl; then
        fetch "$1" "$2"
        return
    fi
    total=$(curl -fsSIL "$1" 2>/dev/null | tr -d '\r' | awk 'tolower($1) == "content-length:" { n = $2 } END { print n + 0 }') || total=0
    curl -fsSL --retry 2 -o "$2" "$1" &
    pid=$!
    while kill -0 "$pid" 2>/dev/null; do
        got=0
        [ ! -f "$2" ] || got=$(wc -c <"$2" | tr -d ' ')
        if [ "$total" -gt 0 ]; then
            progress "$3  $((got * 100 / total))%  $(size_of "$got") of $(size_of "$total")"
        else
            progress "$3  $(size_of "$got")"
        fi
        sleep 0.2 2>/dev/null || sleep 1
    done
    wait "$pid"
}

sha256() {
    if have sha256sum; then
        sha256sum "$1" | cut -d' ' -f1
    elif have shasum; then
        shasum -a 256 "$1" | cut -d' ' -f1
    elif have openssl; then
        openssl dgst -sha256 "$1" | sed 's/.*= *//'
    else
        die "no sha256sum, shasum or openssl to check the download with. Install one and run this again."
    fi
}

install_release() {
    step_total=7
    case $(uname -s) in
        MINGW* | MSYS* | CYGWIN*) die "on Windows, install from PowerShell: irm https://raw.githubusercontent.com/$REPO/master/packaging/install/install.ps1 | iex" ;;
    esac
    target=$(target) || die "there is no release build of H7 for $(uname -s) $(uname -m) (builds: Linux x86-64 and arm64 with glibc 2.28 or newer, macOS). Build it from source instead: --from-source"

    step release "asking GitHub for the $channel release"
    if [ "$channel" = nightly ]; then
        # The rolling release `nightly`: its SHA256SUMS names this
        # target's archive, and so its version. No API call.
        base=$DOWNLOAD/nightly
        fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" ||
            die "cannot download $base/SHA256SUMS. Is a nightly build published? See https://github.com/$REPO/releases/tag/nightly"
        name=$(awk -v t="-$target.tar.gz" '{
            n = $2; sub(/^\*/, "", n)
            if (substr(n, 1, 3) == "h7-" && substr(n, 1, 10) != "h7-server-" && length(n) > length(t) &&
                substr(n, length(n) - length(t) + 1) == t) print n
        }' "$tmp/SHA256SUMS" | head -n 1)
        [ -n "$name" ] || die "the nightly build has no archive for $target. Try --channel stable."
        version=${name#h7-}
        version=${version%"-$target.tar.gz"}
        release="the nightly build"
        done_step ok "$version (nightly)"
    else
        latest=
        if [ -z "$version" ]; then
            fetch "$API/releases/latest" "$tmp/latest.json" ||
                die "cannot ask $API for the latest release (offline, or GitHub's limit of 60 requests an hour is used up). Try again later, or pass --version X."
            tag=$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$tmp/latest.json" | head -n 1)
            [ -n "$tag" ] || die "$API/releases/latest named no release"
            version=${tag#v}
            latest=", the latest"
        fi
        name=h7-$version-$target.tar.gz
        base=$DOWNLOAD/v$version
        release="release v$version"
        fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" ||
            die "cannot download $base/SHA256SUMS. Is there a release v$version? See https://github.com/$REPO/releases"
        done_step ok "v$version (stable$latest)"
    fi
    expected=$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1 }' "$tmp/SHA256SUMS" | head -n 1)
    [ -n "$expected" ] || die "$release has no build for $target (SHA256SUMS does not list $name)"

    step download "$name"
    fetch_shown "$base/$name" "$tmp/$name" "$name" ||
        die "cannot download $base/$name. Check your connection and try again."
    done_step ok "$name, $(size_of "$(wc -c <"$tmp/$name" | tr -d ' ')")"

    step verify SHA-256
    got=$(sha256 "$tmp/$name")
    if [ "$got" != "$expected" ]; then
        done_step fail "SHA-256 does not match"
        die "SHA-256 MISMATCH: $name is not the file $release lists.
  downloaded: $got
  SHA256SUMS: $expected
Nothing was installed. Try again later; if it happens again, report it at https://github.com/$REPO/issues"
    fi
    done_step ok "checked its SHA-256 ${got%"${got#????????????}"}"

    # The updater in the archive installs it, so a release install is
    # recorded exactly as h7 update records one.
    step unpack "the updater (h7up)"
    mkdir "$tmp/x"
    tar -xzf "$tmp/$name" -C "$tmp/x" "h7-$version-$target/h7up" 2>/dev/null ||
        die "$name holds no h7up (the updater), so it cannot be installed this way. Install a newer --version, or build from source: --from-source"
    h7up=$tmp/x/h7-$version-$target/h7up
    if ! "$python" -I -B "$h7up" install-archive --help >/dev/null 2>&1; then
        die "h7 $version is older than this installer: its updater cannot install a release. Install a newer --version, or build from source: --from-source"
    fi
    done_step ok h7up

    step install "$(shown "$dir")"
    if ! "$python" -I -B "$h7up" install-archive "$tmp/$name" --sums "$tmp/SHA256SUMS" \
        --home "$dir" --channel "$channel" --no-path >"$tmp/h7up.log" 2>&1; then
        done_step fail "$(shown "$dir")"
        while IFS= read -r l; do note "$l" "$c_err"; done <"$tmp/h7up.log"
        # The updater ends its error line with the code (: h7/update_failed).
        # The sentence here reads better without it; the code is shown above.
        why=$(sed -n 's/^error: *//p' "$tmp/h7up.log" | head -n 1 | sed 's/: h7\/[a-z0-9_]*$//')
        case $why in '' | *.) ;; *) why="$why." ;; esac
        die "${why:-the updater failed (its output is above).} Nothing else was changed."
    fi
    plugins=$(grep -c '^default plugins: installed' "$tmp/h7up.log" || true)
    if grep -q 'installed already' "$tmp/h7up.log"; then what="$version was installed already"; else what="installed h7 $version"; fi
    [ "${plugins:-0}" = 0 ] || what="$what, $plugins default plugins"
    done_step ok "$what"
    grep '^warning:' "$tmp/h7up.log" | while IFS= read -r l; do note "$l" "$c_warn"; done
}

if [ "$from_source" = 1 ]; then
    install_from_source
else
    install_release
fi

# --- PATH -------------------------------------------------------------------------------

step path "$(shown "$rc")"
path_state=
hint=
if [ "$no_path" = 1 ]; then
    done_step skip "left your PATH alone"
    path_state="left alone; run $(shown "$bin")/h7"
elif [ "$path_there" = 1 ]; then
    done_step ok "$(shown "$bin") is on it already"
    path_state="on your PATH"
elif [ "$add_path" = 0 ]; then
    done_step skip "left your PATH alone"
    path_state="not on your PATH; run $(shown "$bin")/h7, or add: $line"
elif [ -f "$rc" ] && grep -Fq "$bin" "$rc"; then
    done_step ok "$(shown "$rc") has it already"
    path_state="on your PATH in new terminals ($(shown "$rc"))"
    hint="open a new terminal, or run: $line"
else
    mkdir -p "$(dirname "$rc")"
    printf '\n# H7 (https://h7.adam.lol)\n%s\n' "$line" >>"$rc"
    done_step ok "added $(shown "$bin") to $(shown "$rc")"
    path_state="added to $(shown "$rc")"
    hint="open a new terminal, or run: $line"
fi

# --- Check -------------------------------------------------------------------------------

step check "which h7 runs"
check_ok=1
[ -e "$bin/h7" ] || die "the install left no h7 in $bin. Run this again; if it happens again, report it at https://github.com/$REPO/issues"
if [ "$no_path" = 1 ] || { [ "$add_path" = 0 ] && [ "$path_there" = 0 ]; }; then
    done_step skip "not on your PATH; run $(shown "$bin")/h7"
else
    # shellcheck disable=SC2030,SC2031 # each PATH is the subshell's own
    found=$(
        PATH="$bin:$PATH"
        command -v h7 2>/dev/null || true
    )
    # What a new shell finds: the PATH this one has, with the startup line.
    # shellcheck disable=SC2031
    first=$(
        PATH="$PATH:$bin"
        command -v h7 2>/dev/null || true
    )
    if [ "$found" = "$bin/h7" ] && [ "$first" = "$bin/h7" ]; then
        done_step ok "h7 runs $(shown "$bin")/h7"
    else
        check_ok=0
        done_step warn "a new terminal runs $first"
        note "$first comes before $(shown "$bin") on your PATH: delete it, or move $bin first in $(shown "$rc")." "$c_warn"
    fi
    [ -z "$hint" ] || note "This terminal: $hint"
fi

# H7 runs an agent CLI it does not install: say which are there, or how to get one.
agents=
for a in claude codex gemini opencode; do
    command -v "$a" >/dev/null 2>&1 && agents="${agents:+$agents, }$a"
done

title="H7 $version is installed"
[ "$check_ok" = 1 ] || title="H7 $version is installed, with a warning above"
{
    printf 'folder\t%s\n' "$(shown "$dir")"
    printf 'version\t%s\n' "$version, $channel"
    printf 'PATH\t%s\n' "$path_state"
    [ -z "$hint" ] || printf 'terminals\t%s\n' "$hint"
    if [ -n "$agents" ]; then
        printf 'agents\t%s (sign in to one once in its own terminal)\n' "$agents"
    else
        printf 'agents\tnone found. Install Claude Code: npm install -g @anthropic-ai/claude-code, then run claude once to sign in\n'
    fi
    printf '\n'
    if [ "$no_path" = 1 ] || { [ "$add_path" = 0 ] && [ "$path_there" = 0 ]; }; then
        printf 'start\t%s/h7 (it needs an agent CLI such as Claude Code, signed in)\n' "$(shown "$bin")"
    else
        printf 'h7\tstart H7 (it needs an agent CLI such as Claude Code, signed in)\n'
    fi
    printf 'h7 update\tupdate it, on the same channel\n'
    printf 'uninstall\trun this installer with --uninstall\n'
} | box "$title"
if [ "$tty" = 1 ] && [ "$started" -gt 0 ]; then
    out ""
    out "  $(paint "$c_dim" "Done in $(($(date +%s) - started))s")"
fi
out ""
