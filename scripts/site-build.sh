#!/usr/bin/env bash
# Builds h7.dev into site/: copies in the install scripts (served at
# h7.dev/install.sh and /install.ps1), builds the docs (site/docs/, from
# docs/guide and the registry: devtools/docs/build.py) and checks that every
# relative link resolves. Vercel runs it as the build command (vercel.json),
# and so does the Site workflow, so a broken link fails both.
#
#   bash scripts/site-build.sh

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

if command -v python3 > /dev/null 2>&1; then py=python3; else py=python; fi
cp packaging/install/install.sh packaging/install/install.ps1 site/

# The signed plugin index H7 installs from (h7.dev/plugins/index.json, its
# signature and builds/), from the plugin-index branch that the Plugins
# publish workflow keeps. None is published yet when the branch is missing.
# On a production deploy any other failure stops the build, so Vercel keeps
# serving the last index; elsewhere it only warns.
index_url="${H7_PLUGIN_INDEX_URL:-https://codeload.github.com/hkfe/h7/tar.gz/refs/heads/plugin-index}"
index_tmp="$(mktemp -d)"
trap 'rm -rf "$index_tmp"' EXIT
code="$(curl -sSL -o "$index_tmp/index.tar.gz" -w '%{http_code}' "$index_url" || true)"
if [ "$code" = "200" ]; then
  mkdir -p "$index_tmp/x" site/plugins
  tar -xzf "$index_tmp/index.tar.gz" -C "$index_tmp/x" --strip-components=1
  cp "$index_tmp/x/index.json" "$index_tmp/x/index.json.sig" site/plugins/
  if [ -d "$index_tmp/x/builds" ]; then cp -R "$index_tmp/x/builds" site/plugins/; fi
elif [ "$code" = "404" ]; then
  echo "site-build: no plugin index is published yet"
elif [ "${VERCEL_ENV:-}" = "production" ]; then
  echo "site-build: cannot fetch the plugin index (HTTP ${code:-none})" >&2
  exit 1
else
  echo "site-build: warning: cannot fetch the plugin index (HTTP ${code:-none}); building without it" >&2
fi
"$py" devtools/docs/build.py --out site/docs
bash scripts/check-site-links.sh site
