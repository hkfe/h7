#!/usr/bin/env bash
# The TS SDK against the real gateway: pinned Node, the SDK's dependencies
# (Bun among them), then the ignored Rust tests that drive it. Runs on Linux
# and Windows (Git Bash); CI provides Node through actions/setup-node.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
# The pin lives in node.sh only.
pin="$(sed -n 's/^NODE_VERSION=//p' "$here/scripts/node.sh")"
if [ "$(node --version 2>/dev/null || true)" != "$pin" ]; then
  # Linux x86_64 only: elsewhere, put Node $pin on PATH first.
  source "$here/scripts/node.sh"
fi
(cd "$here" && npm ci --no-audit --no-fund)
bun="$here/node_modules/.bin/bun"
if [ ! -e "$bun" ] && [ -e "$bun.exe" ]; then bun="$bun.exe"; fi
export H7_SDK_BUN="$bun"
cd "$root"
cargo test -p h7-gateway --test it sdk_ts:: -- --include-ignored --nocapture
echo "e2e: sdk/ts against h7-gateway ok"
