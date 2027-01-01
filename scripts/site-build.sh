#!/usr/bin/env bash
# Builds h7.adam.lol into site/: copies in the install scripts (served at
# h7.adam.lol/install.sh and /install.ps1), builds the docs (site/docs/, from
# docs/guide and the registry: devtools/docs/build.py), builds the plugin
# library (site/plugins/: devtools/docs/library.py), overlays the reviewed
# design, builds the changelog page (site/changelog/, from CHANGELOG.md:
# devtools/docs/changelog.py) and checks that every relative link resolves.
# Vercel runs it as the build command (vercel.json), and so does the Site
# workflow, so a broken link fails both.
#
# This is the stable release's layout (Root Directory: the repo). The
# website is hotfixed here from staging, where this script is
# devtools/scripts/site-build.sh and the output is site/dist/.
#
#   bash scripts/site-build.sh

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

if command -v python3 > /dev/null 2>&1; then py=python3; else py=python; fi
cp packaging/install/install.sh packaging/install/install.ps1 site/

# The signed plugin index H7 installs from (h7.adam.lol/plugins/index.json, its
# signature and builds/), from the plugin-index branch that the Plugins
# publish workflow keeps. None is published yet when the branch is missing.
# On a production deploy any other failure stops the build, so Vercel keeps
# serving the last index; elsewhere it only warns. It is fetched here and
# copied into site/plugins/ after the library is built there.
index_url="${H7_PLUGIN_INDEX_URL:-https://codeload.github.com/hkfe/h7/tar.gz/refs/heads/plugin-index}"
index_tmp="$(mktemp -d)"
trap 'rm -rf "$index_tmp"' EXIT
code="$(curl -sSL -o "$index_tmp/index.tar.gz" -w '%{http_code}' "$index_url" || true)"
if [ "$code" = "200" ]; then
  mkdir -p "$index_tmp/x"
  tar -xzf "$index_tmp/index.tar.gz" -C "$index_tmp/x" --strip-components=1
elif [ "$code" = "404" ]; then
  echo "site-build: no plugin index is published yet"
elif [ "${VERCEL_ENV:-}" = "production" ]; then
  echo "site-build: cannot fetch the plugin index (HTTP ${code:-none})" >&2
  exit 1
else
  echo "site-build: warning: cannot fetch the plugin index (HTTP ${code:-none}); building without it" >&2
fi
"$py" devtools/docs/build.py --out site/docs

# The plugin library, in the design's pages (devtools/docs/library.py). The
# stable release's plugins/ folders are H7 0.5.0's, which its binary ships;
# the library shows the registry's development plugins, as staging builds it,
# from a snapshot of staging's index and the plugins' READMEs, changelogs and
# screenshots (devtools/docs/library-data/). It is refreshed with the next
# website hotfix and goes away at the next release.
rm -rf site/plugins
library_data=devtools/docs/library-data
"$py" devtools/docs/library.py --index "$library_data/marketplace.json" --root "$library_data" --out site/plugins
if [ "$code" = "200" ]; then
  mkdir -p site/plugins
  # index.json and its signature are what H7 0.5.0 reads; the branch may
  # also hold marketplace.json (H7 0.6.1 and newer) and revoked.json, the
  # signed revocation feed.
  cp "$index_tmp/x/index.json" "$index_tmp/x/index.json.sig" site/plugins/
  for f in marketplace.json marketplace.json.sig revoked.json revoked.json.sig; do
    if [ -f "$index_tmp/x/$f" ]; then cp "$index_tmp/x/$f" site/plugins/; fi
  done
  if [ -d "$index_tmp/x/builds" ]; then cp -R "$index_tmp/x/builds" site/plugins/; fi
fi

# Overlay the reviewed design (site-next/); the installers, signed index and
# other generated pages remain in place. The plugin library and the
# changelog are generated in the design and are not overlaid.
"$py" scripts/site-next-overlay.py

# The changelog page (site/changelog/, from CHANGELOG.md). It uses the
# design's stylesheets, so it is built after the overlay. The overlay only
# adds and replaces files, so one link check afterwards covers every page
# that is served.
"$py" devtools/docs/changelog.py --out site/changelog --site site
bash scripts/check-site-links.sh site
