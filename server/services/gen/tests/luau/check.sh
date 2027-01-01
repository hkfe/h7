#!/usr/bin/env bash
# Usage: check.sh <generated dir>, the --out folder of an h7-services-gen run.
# Loads its .d.luau bundle and Global.d.luau in luau-lsp (pinned in
# devtools/plugins/plugin-toolchain.toml, as CI's luau job does) with the real
# server/plugins/runtime/types/Core.d.luau and the committed code table
# devtools/docs/types/services/Errors.d.luau, and type-checks uses.luau
# against them. Linux only (the nightly job runs it).
set -euo pipefail
gen="$(cd "${1:?usage: check.sh <generated dir>}" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
read -r url sha < <(python3 -c 'import sys, tomllib; b = tomllib.load(open(sys.argv[1], "rb"))["luau-lsp"]["builds"]["linux-x86_64"]; print(b["url"], b["sha256"])' "$root/devtools/plugins/plugin-toolchain.toml")
curl -fsSL -o "$work/luau-lsp.zip" "$url"
echo "$sha  $work/luau-lsp.zip" | sha256sum -c -
if command -v unzip >/dev/null; then
  unzip -q -o "$work/luau-lsp.zip" -d "$work"
else
  python3 -m zipfile -e "$work/luau-lsp.zip" "$work"
fi
chmod +x "$work/luau-lsp"
"$work/luau-lsp" analyze \
  --platform=standard \
  --definitions="$root/server/plugins/runtime/types/Core.d.luau" \
  --definitions="$root/devtools/docs/types/services/Errors.d.luau" \
  --definitions="$gen/luau/h7-services.d.luau" \
  --definitions="$gen/luau/Global.d.luau" \
  "$here/uses.luau"
echo "luau-lsp: the generated definitions load and uses.luau type-checks"
