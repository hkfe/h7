#!/usr/bin/env bash
# Loads the golden .d.luau bundle and Global.d.luau in luau-lsp (pinned in
# tools/plugin-toolchain.toml, as CI's luau job does) with the real
# apis/_shared/Core.d.luau plus stream.d.luau, and type-checks uses.luau
# against them. Linux devbox or CI only.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
read -r url sha < <(python3 -c 'import sys, tomllib; b = tomllib.load(open(sys.argv[1], "rb"))["luau-lsp"]["builds"]["linux-x86_64"]; print(b["url"], b["sha256"])' "$root/tools/plugin-toolchain.toml")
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
  --definitions="$root/apis/_shared/Core.d.luau" \
  --definitions="$here/stream.d.luau" \
  --definitions="$here/../golden/luau/h7-services.d.luau" \
  --definitions="$here/../golden/luau/Global.d.luau" \
  "$here/uses.luau"
echo "luau-lsp: the generated definitions load and uses.luau type-checks"
