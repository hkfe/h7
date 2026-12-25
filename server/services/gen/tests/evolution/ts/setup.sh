#!/usr/bin/env bash
# Sets up <work> for tests/evolution.rs's TS leg: the Node pinned in
# tests/ts/check.sh, the npm packages pinned by tests/ts/package-lock.json
# (protobuf-es), and evolve.ts. Node runs evolve.ts as is (type stripping).
# Reruns reuse a finished setup. Linux x86_64 devbox or CI only.
set -euo pipefail
work="$1"
here="$(cd "$(dirname "$0")" && pwd)"
pins="$here/../../ts"
NODE_VERSION="$(sed -n 's/^NODE_VERSION=//p' "$pins/check.sh")"
NODE_SHA256="$(sed -n 's/^NODE_SHA256=//p' "$pins/check.sh")"
mkdir -p "$work"
cp "$here/evolve.ts" "$work/"
stamp="$NODE_VERSION $(sha256sum "$pins/package-lock.json" | cut -d' ' -f1)"
if [ -f "$work/.ready" ] && [ "$(cat "$work/.ready")" = "$stamp" ]; then
  exit 0
fi
rm -rf "$work/node" "$work/node_modules" "$work/.ready"
tarball="node-$NODE_VERSION-linux-x64.tar.xz"
curl -fsSL -o "$work/$tarball" "https://nodejs.org/dist/$NODE_VERSION/$tarball"
echo "$NODE_SHA256  $work/$tarball" | sha256sum -c -
tar -xJf "$work/$tarball" -C "$work"
rm "$work/$tarball"
mv "$work/node-$NODE_VERSION-linux-x64" "$work/node"
cp "$pins/package.json" "$pins/package-lock.json" "$work/"
(cd "$work" && PATH="$work/node/bin:$PATH" npm ci --no-audit --no-fund --ignore-scripts)
echo "$stamp" > "$work/.ready"
