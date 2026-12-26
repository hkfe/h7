#!/usr/bin/env bash
# Rewrites sdk/ts/src/gen from the kernel and wire protos and the service
# schema. Needs cargo (it builds and runs h7-services-gen) and Node on PATH:
# run it in CI or on a machine of your own with cargo, never on the devbox.
# H7_PINNED_NODE=1 sources scripts/node.sh first (Linux x86_64 only).
# H7_TS_LOCK=1 rewrites package-lock.json (npm install instead of npm ci).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
if [ "${H7_PINNED_NODE:-}" = 1 ]; then source "$here/scripts/node.sh"; fi
cd "$here"
rm -rf work
mkdir -p work/out
(cd "$root" && cargo run -q -p h7-services-gen -- --schema server/services/schema --lock server/services/schema/fields.lock --out "$here/work/out")
mkdir -p src/gen
find src/gen -maxdepth 1 -type f -name '*.ts' -delete
cp work/out/ts/*.ts src/gen/
# bun and buf run from their platform packages (optional dependencies), so
# npm's install-script policy does not matter here.
if [ "${H7_TS_LOCK:-}" = 1 ]; then npm install --no-audit --no-fund; else npm ci --no-audit --no-fund; fi
npx buf generate
rm -rf work
echo "gen: src/gen written"
