#!/bin/sh
# Installs H7 on Linux and macOS.
#
#   curl -fsSL https://h7.adam.lol/install.sh | sh
#   curl -fsSL https://h7.adam.lol/install.sh | sh -s -- --yes --dir ~/.h7
#
# It asks how to install (the latest release, or a build from source) and
# where (~/.h7), then downloads the release archive for this machine and
# its SHA256SUMS from GitHub, checks the archive's SHA-256 and hands it to
# the updater inside it (h7up install-archive), which installs it the way
# h7 update does: <home>/versions/<version>, <home>/bin, install.json.
# From source it clones staging and runs install.py. sh --help lists the
# options. Windows: install.ps1.

set -eu

REPO=hkfe/h7
# Overridden by the tests, which serve a fake release on 127.0.0.1.
API=${H7_RELEASES_API:-https://api.github.com/repos/$REPO}
DOWNLOAD=${H7_RELEASES_DOWNLOAD:-https://github.com/$REPO/releases/download}
CLONE_URL=${H7_CLONE_URL:-https://github.com/$REPO.git}
BRANCH=staging

usage() {
    cat <<'EOF'
Installs H7 (https://h7.adam.lol).

  curl -fsSL https://h7.adam.lol/install.sh | sh -s -- [options]

  --yes            Ask nothing: take the defaults and the options given
  --channel NAME   stable (the latest release; the default), or nightly
                   (a build of staging, every night; h7 update then
                   follows it)
  --version X      Install release X (0.3.0) instead of the latest
  --dir PATH       Install into PATH (default: $H7_HOME, else ~/.h7)
  --from-source    Clone the staging branch and build it (needs git,
                   Rust and Node.js with npm, or Bun)
  --no-path        Leave your PATH and shell startup files alone
  -h, --help       Show this

With no terminal to ask on (in CI, say), it takes the defaults and says so.
Every way needs Python 3.9 or newer: h7 update and plugins use it too.
EOF
}

say() { printf '%s\n' "$*"; }
note() { printf 'note: %s\n' "$*"; }
die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

yes=0
channel=
version=
dir=
from_source=0
no_path=0
while [ $# -gt 0 ]; do
    case $1 in
        -y | --yes) yes=1 ;;
        --channel | --version | --dir)
            [ $# -ge 2 ] || die "$1 needs a value (see --help)"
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
        -h | --help)
            usage
            exit 0
            ;;
        *) die "unknown option $1 (see --help)" ;;
    esac
    shift
done

# Questions go to the terminal even when this script comes through a pipe.
tty=0
if [ "$yes" = 0 ] && (: </dev/tty) 2>/dev/null; then
    tty=1
fi

# ask QUESTION DEFAULT: the answer, or DEFAULT for an empty one.
ask() {
    printf '%s ' "$1" >/dev/tty
    answer=
    read -r answer </dev/tty || answer=
    [ -n "$answer" ] || answer=$2
}

# yes_no QUESTION: true for yes (the default).
yes_no() {
    [ "$tty" = 1 ] || return 0
    ask "$1 [Y/n]" y
    case $answer in
        y | Y | yes | Yes | YES) return 0 ;;
        *) return 1 ;;
    esac
}

have() { command -v "$1" >/dev/null 2>&1; }

# --- What and where -----------------------------------------------------------

if [ "$yes" = 0 ] && [ "$tty" = 0 ]; then
    note "no terminal to ask on, so taking the defaults (see --help for the options)"
fi

case $channel in
    '' | stable) ;;
    nightly) ;;
    source) from_source=1 ;;
    *) die "unknown channel $channel (stable or nightly)" ;;
esac

if [ "$from_source" = 0 ] && [ -z "$channel" ] && [ -z "$version" ] && [ "$tty" = 1 ]; then
    say "How do you want to install H7?"
    say "  1) stable   the latest release (recommended)"
    say "  2) nightly  a build of staging, every night (may be broken)"
    say "  3) source   clone staging and build it (needs git, Rust, Node.js)"
    while :; do
        ask "Choice [1]:" 1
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
            *) say "Choose 1, 2 or 3." ;;
        esac
    done
fi
[ -n "$channel" ] || channel=stable
if [ "$from_source" = 1 ] && [ -n "$version" ]; then
    die "--version picks a release; it does not go with --from-source"
fi
if [ "$channel" = nightly ] && [ -n "$version" ]; then
    die "--version picks a release; it does not go with --channel nightly"
fi

default_dir=${H7_HOME:-$HOME/.h7}
if [ -z "$dir" ] && [ "$tty" = 1 ]; then
    shown=$default_dir
    case $shown in "$HOME"/*) shown="~${shown#"$HOME"}" ;; esac
    ask "Install folder [$shown]:" "$default_dir"
    dir=$answer
fi
[ -n "$dir" ] || dir=$default_dir
# A ~ typed at the prompt is the home folder, as the shell would have it.
# shellcheck disable=SC2088
case $dir in
    "~") dir=$HOME ;;
    "~/"*) dir=$HOME/${dir#"~/"} ;;
esac
case $dir in
    /*) ;;
    *) dir=$(pwd)/$dir ;;
esac
dir=${dir%/}
bin=$dir/bin

# --- Python -------------------------------------------------------------------

python=
for candidate in python3 python; do
    if have "$candidate" && "$candidate" -c 'import sys; sys.exit(sys.version_info < (3, 9))' 2>/dev/null; then
        python=$candidate
        break
    fi
done
[ -n "$python" ] || die "H7 needs Python 3.9 or newer (for this install, h7 update and plugins), and none was found (tried python3 and python). Install it with your package manager or from https://www.python.org/downloads/, then run this again."
export PYTHONDONTWRITEBYTECODE=1

tmp=$(mktemp -d 2>/dev/null || mktemp -d -t h7-install)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 130' INT TERM

# --- From source --------------------------------------------------------------

install_from_source() {
    missing=
    have git || missing="$missing, git"
    have cargo || missing="$missing, Rust 1.95 or newer (cargo; https://rustup.rs)"
    if ! have bun && ! { have node && have npm; }; then
        missing="$missing, Node.js with npm (https://nodejs.org) or Bun"
    fi
    [ -z "$missing" ] || die "building H7 needs what is missing here: ${missing#, }. Install it and run this again, or install a release instead."
    src=$dir/src
    if [ ! -d "$src/.git" ]; then
        say "cloning $CLONE_URL ($BRANCH) into $src"
        mkdir -p "$dir"
        GIT_TERMINAL_PROMPT=0 git clone --quiet --branch "$BRANCH" "$CLONE_URL" "$src" || die "git clone failed"
    fi
    # Run a copy of install.py, from outside the clone: on its own it
    # brings the clone up to date (fast-forward only) before it builds.
    cp "$src/install.py" "$tmp/install.py"
    "$python" "$tmp/install.py" --home "$dir" --no-path || die "install.py failed (see above)"
}

# --- From a release -----------------------------------------------------------

fetch() { # URL FILE
    if have curl; then
        curl -fsSL --retry 2 -o "$2" "$1"
    elif have wget; then
        wget -q -O "$2" "$1"
    else
        die "neither curl nor wget is installed"
    fi
}

sha256() {
    if have sha256sum; then
        sha256sum "$1" | cut -d' ' -f1
    elif have shasum; then
        shasum -a 256 "$1" | cut -d' ' -f1
    elif have openssl; then
        openssl dgst -sha256 "$1" | sed 's/.*= *//'
    else
        die "no sha256sum, shasum or openssl to check the download with"
    fi
}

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

install_release() {
    case $(uname -s) in
        MINGW* | MSYS* | CYGWIN*) die "on Windows, install from PowerShell: irm https://h7.adam.lol/install.ps1 | iex" ;;
    esac
    target=$(target) || die "there is no release build of H7 for $(uname -s) $(uname -m) (builds: Linux x86-64 and arm64 with glibc 2.28 or newer, macOS). Build it from source instead: --from-source"
    if [ "$channel" = nightly ]; then
        # The rolling release `nightly`: its SHA256SUMS names this
        # target's archive, and so its version. No API call.
        base=$DOWNLOAD/nightly
        fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" ||
            die "cannot download $base/SHA256SUMS: is a nightly build published? See https://github.com/$REPO/releases/tag/nightly"
        name=$(awk -v t="-$target.tar.gz" '{
            n = $2; sub(/^\*/, "", n)
            if (substr(n, 1, 3) == "h7-" && substr(n, 1, 10) != "h7-server-" && length(n) > length(t) &&
                substr(n, length(n) - length(t) + 1) == t) print n
        }' "$tmp/SHA256SUMS" | head -n 1)
        [ -n "$name" ] || die "the nightly build has no archive for $target"
        version=${name#h7-}
        version=${version%"-$target.tar.gz"}
        release="the nightly build"
    else
        if [ -z "$version" ]; then
            fetch "$API/releases/latest" "$tmp/latest.json" ||
                die "cannot ask $API for the latest release (offline, or GitHub's limit of 60 requests an hour is used up). Try again later, or pass --version X"
            tag=$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$tmp/latest.json" | head -n 1)
            [ -n "$tag" ] || die "$API/releases/latest named no release"
            version=${tag#v}
        fi
        version=${version#v}
        name=h7-$version-$target.tar.gz
        base=$DOWNLOAD/v$version
        release="release v$version"
        fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" ||
            die "cannot download $base/SHA256SUMS: is there a release v$version? See https://github.com/$REPO/releases"
    fi
    say "installing h7 $version ($target) into $dir"
    expected=$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1 }' "$tmp/SHA256SUMS" | head -n 1)
    [ -n "$expected" ] || die "$release has no build for $target (SHA256SUMS does not list $name)"
    say "downloading $name"
    fetch "$base/$name" "$tmp/$name" || die "cannot download $base/$name"
    got=$(sha256 "$tmp/$name")
    if [ "$got" != "$expected" ]; then
        printf '%s\n' \
            "error: SHA-256 MISMATCH: $name is not the file $release lists." \
            "  downloaded: $got" \
            "  SHA256SUMS: $expected" \
            "Nothing was installed. Try again later; if it happens again, report it at https://github.com/$REPO/issues" >&2
        exit 1
    fi
    say "checked its SHA-256 (${got%"${got#????????????}"}...)"

    # The updater in the archive installs it, so a release install is
    # recorded exactly as h7 update records one.
    mkdir "$tmp/x"
    tar -xzf "$tmp/$name" -C "$tmp/x" "h7-$version-$target/h7up" 2>/dev/null ||
        die "$name holds no h7up (the updater); it cannot be installed this way"
    h7up=$tmp/x/h7-$version-$target/h7up
    if ! "$python" -I -B "$h7up" install-archive --help >/dev/null 2>&1; then
        die "h7 $version is older than this installer: its updater cannot install a release. Install a newer --version, or build from source: --from-source"
    fi
    "$python" -I -B "$h7up" install-archive "$tmp/$name" --sums "$tmp/SHA256SUMS" \
        --home "$dir" --channel "$channel" --no-path || die "the install failed (see above)"
}

# --- PATH ---------------------------------------------------------------------

put_on_path() {
    if [ "$no_path" = 1 ]; then
        say "left your PATH alone (--no-path); h7 is in $bin"
        return
    fi
    case ":$PATH:" in
        *":$bin:"*)
            say "$bin is on your PATH"
            return
            ;;
    esac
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
    if [ -f "$rc" ] && grep -Fq "$bin" "$rc"; then
        say "$rc puts $bin on your PATH already; open a new terminal to use it"
        return
    fi
    if ! yes_no "Add $bin to your PATH in $rc?"; then
        say "left your PATH alone. To run h7 from anywhere, add this line to your shell's startup file:"
        say "  $line"
        return
    fi
    mkdir -p "$(dirname "$rc")"
    printf '\n# H7 (https://h7.adam.lol)\n%s\n' "$line" >>"$rc"
    say "added $bin to your PATH in $rc; open a new terminal, or run: $line"
}

if [ "$from_source" = 1 ]; then
    install_from_source
else
    install_release
fi
put_on_path
say ""
say "Done. Run h7 to start (it needs Claude Code, signed in). Later: h7 update."
