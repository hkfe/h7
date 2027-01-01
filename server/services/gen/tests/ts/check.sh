#!/usr/bin/env bash
# Usage: check.sh <generated dir>, the --out folder of an h7-services-gen run.
# Type-checks its TS clients against real protobuf-es output from its .proto
# files, then runs the smoke test. Downloads a pinned Node (no system node is
# used). Linux x86_64 only (the nightly job runs it).
# H7_TS_LOCK=1 runs `npm install` to (re)write package-lock.json instead of
# `npm ci`; commit the result. Install scripts never run (--ignore-scripts):
# buf's bin shim finds its platform package at runtime.
set -euo pipefail
gen="$(cd "${1:?usage: check.sh <generated dir>}" && pwd)"
NODE_VERSION=v26.15.1
NODE_SHA256=382e7f8a496c242fcfa2063d23d7904cb5b0629a6cb059e26548f047511e41ae
cd "$(dirname "$0")"
node_dir="$(mktemp -d)"
trap 'rm -rf "$node_dir"' EXIT
tarball="node-$NODE_VERSION-linux-x64.tar.xz"
curl -fsSL -o "$node_dir/$tarball" "https://nodejs.org/dist/$NODE_VERSION/$tarball"
echo "$NODE_SHA256  $node_dir/$tarball" | sha256sum -c -
tar -xJf "$node_dir/$tarball" -C "$node_dir"
export PATH="$node_dir/node-$NODE_VERSION-linux-x64/bin:$PATH"
rm -rf work out proto
mkdir -p work
cp -r "$gen/proto" proto
cp "$gen"/ts/*.ts work/
cp smoke.test.ts work/
if [ "${H7_TS_LOCK:-}" = 1 ]; then
  npm install --no-audit --no-fund --ignore-scripts
else
  npm ci --no-audit --no-fund --ignore-scripts
fi
tsc_want="Version $(node -p 'require("./package.json").devDependencies.typescript')"
tsc_got="$(npx tsc --version)"
echo "$tsc_got"
if [ "$tsc_got" != "$tsc_want" ]; then
  echo "ts: tsc is '$tsc_got', the pin wants '$tsc_want'" >&2
  exit 1
fi
npx buf generate
npx tsc -p tsconfig.json
node --test out/smoke.test.js
echo "ts: the generated clients type-check against protobuf-es and the smoke test passes"
