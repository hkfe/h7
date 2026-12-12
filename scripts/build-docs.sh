#!/usr/bin/env bash
# Builds the user documentation (docs/book) into site/docs with a pinned
# mdBook release, so Vercel, CI and a local build all use the same binary.
#
#   scripts/build-docs.sh           # download mdBook if needed, then build
#   MDBOOK=mdbook scripts/build-docs.sh   # use an mdbook already installed
#
# The download is the official linux x86_64 (musl, static) release asset,
# checked against the SHA-256 below before it runs. On other systems, install
# the same version yourself (`cargo install mdbook --version 0.5.4 --locked`)
# and set MDBOOK.

set -euo pipefail

MDBOOK_VERSION=0.5.4
MDBOOK_ASSET="mdbook-v${MDBOOK_VERSION}-x86_64-unknown-linux-musl.tar.gz"
MDBOOK_SHA256=5222beabd3e37dc5be0d18ff99b79058469354db5c220153a1b92db5ba12be89

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

if [ -z "${MDBOOK:-}" ]; then
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) ;;
        *)
            echo "build-docs: the pinned download is for linux x86_64; install mdbook ${MDBOOK_VERSION} and set MDBOOK" >&2
            exit 1
            ;;
    esac
    bin_dir="$root/.mdbook/${MDBOOK_VERSION}"
    MDBOOK="$bin_dir/mdbook"
    if [ ! -x "$MDBOOK" ]; then
        mkdir -p "$bin_dir"
        tmp="$(mktemp -d)"
        trap 'rm -rf "$tmp"' EXIT
        curl --proto '=https' --tlsv1.2 -sSfL --retry 3 -o "$tmp/$MDBOOK_ASSET" \
            "https://github.com/rust-lang/mdBook/releases/download/v${MDBOOK_VERSION}/${MDBOOK_ASSET}"
        echo "${MDBOOK_SHA256}  $tmp/$MDBOOK_ASSET" | sha256sum -c --quiet -
        tar -xzf "$tmp/$MDBOOK_ASSET" -C "$bin_dir" mdbook
        chmod +x "$MDBOOK"
    fi
    if [ -n "${GITHUB_PATH:-}" ]; then
        echo "$bin_dir" >>"$GITHUB_PATH"
    fi
fi

"$MDBOOK" --version
rm -rf site/docs
"$MDBOOK" build docs/book
test -f site/docs/index.html
echo "build-docs: wrote site/docs"
