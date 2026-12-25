#!/usr/bin/env bash
# The TUI's gate on the devbox: pinned Node (as Plan 5 Task 14), npm ci,
# typecheck, then bun test (all tests, or the files given).
set -euo pipefail
NODE_VERSION=v26.15.1
NODE_SHA256=382e7f8a496c242fcfa2063d23d7904cb5b0629a6cb059e26548f047511e41ae
cd "$(dirname "$0")/.."
node_dir="$(mktemp -d)"
trap 'rm -rf "$node_dir"' EXIT
tarball="node-$NODE_VERSION-linux-x64.tar.xz"
curl -fsSL -o "$node_dir/$tarball" "https://nodejs.org/dist/$NODE_VERSION/$tarball"
echo "$NODE_SHA256  $node_dir/$tarball" | sha256sum -c -
tar -xJf "$node_dir/$tarball" -C "$node_dir"
export PATH="$node_dir/node-$NODE_VERSION-linux-x64/bin:$PATH"
if [ "${H7_TS_LOCK:-}" = 1 ]; then npm install --no-audit --no-fund; else npm ci --no-audit --no-fund; fi
npm run typecheck
npx bun test "$@"
echo "tui: ok"
