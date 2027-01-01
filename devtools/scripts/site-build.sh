#!/usr/bin/env bash
# Builds h7.adam.lol into site/: copies in the install scripts (served at
# h7.adam.lol/install.sh and /install.ps1), builds the docs (site/docs/, from
# docs/guide and the registry: devtools/docs/build.py), builds the plugin
# library (site/plugins/, from the index of plugins/: devtools/docs/library.py),
# overlays the reviewed design, builds the changelog page (site/changelog/,
# from CHANGELOG.md: devtools/docs/changelog.py) and checks that every
# relative link resolves. Then it puts what is served
# in site/dist/: site/ without api/ (the Vercel functions), tests/ (their
# tests) and vercel.json. Vercel runs it as the build command
# (site/vercel.json, from the project's Root Directory site/, hence its
# ../), and so does the Site workflow, so a broken link fails both.
#
#   bash devtools/scripts/site-build.sh

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

if command -v python3 > /dev/null 2>&1; then py=python3; else py=python; fi
rm -rf site/dist
cp packaging/install/install.sh packaging/install/install.ps1 site/

# The signed plugin index H7 installs from (h7.adam.lol/plugins/marketplace.json,
# and the same bytes as index.json for H7 0.6.0 and older, their signatures
# and builds/), from the plugin-index branch that the Plugins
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

# The library needs an index, and build_index.py needs Python 3.11
# (tomllib). Without one it is left out: the landing page and the docs link
# to it by its full URL (https://h7.adam.lol/plugins), which the link check
# does not follow, so their links do not depend on this machine. The
# index is built outside site/: publishing it at h7.adam.lol/plugins/marketplace.json,
# signed, is the plugins-publish job's (M9.3).
rm -rf site/plugins
index_py=""
for candidate in python3.13 python3.12 python3.11 "$py"; do
    if command -v "$candidate" > /dev/null 2>&1 && "$candidate" -c "import tomllib" > /dev/null 2>&1; then
        index_py="$candidate"
        break
    fi
done
if [ -n "$index_py" ]; then
    index_dir="$(mktemp -d)"
    # The weekly compat matrix (compat.json on the plugin-compat branch,
    # from the Plugins compat workflow) gives each version its
    # works_with. Without it, or when it does not read, the library is
    # built without works_with.
    compat_url="${H7_PLUGIN_COMPAT_URL:-https://raw.githubusercontent.com/hkfe/h7/plugin-compat/compat.json}"
    # The signed index fetched above gives each trust card the scan and
    # provenance publishing recorded for its build.
    published=""
    if [ -f "$index_tmp/x/marketplace.json" ] || [ -f "$index_tmp/x/index.json" ]; then
        published="$index_tmp/x"
    fi
    compat_code="$(curl -sSL -o "$index_dir/compat.json" -w '%{http_code}' "$compat_url" || true)"
    if [ "$compat_code" = "200" ] \
        && "$index_py" devtools/registry/build_index.py build --compat "$index_dir/compat.json" \
            --out "$index_dir/marketplace.json" ${published:+--published "$published"}; then
        :
    else
        if [ "$compat_code" = "200" ]; then
            echo "site-build: warning: compat.json does not read; building the library without works_with" >&2
        else
            echo "site-build: no compat matrix (HTTP ${compat_code:-none}); building the library without works_with"
        fi
        "$index_py" devtools/registry/build_index.py build --out "$index_dir/marketplace.json" \
            ${published:+--published "$published"}
    fi
    "$py" devtools/docs/library.py --index "$index_dir/marketplace.json" --out site/plugins
    rm -rf "$index_dir"
else
    echo "site-build: no Python 3.11 or newer; h7.adam.lol/plugins is not built" >&2
fi
if [ "$code" = "200" ]; then
  mkdir -p site/plugins
  # marketplace.json from 0.6.1; index.json is all an older branch holds.
  # revoked.json is the signed revocation feed (devtools/registry/revoke.py).
  for f in marketplace.json marketplace.json.sig index.json index.json.sig revoked.json revoked.json.sig; do
    if [ -f "$index_tmp/x/$f" ]; then cp "$index_tmp/x/$f" site/plugins/; fi
  done
  if [ -d "$index_tmp/x/builds" ]; then cp -R "$index_tmp/x/builds" site/plugins/; fi
fi

# Overlay the reviewed design (site-next/, #1841); the installers, signed
# index and other generated pages remain in place. A temporary bridge until
# devtools/docs/build.py produces the new design. The plugin library is
# already in it (library.py) and is not overlaid; its pages use the design's
# stylesheets and pages that the overlay puts in site/, so the link check
# runs once, after it.
"$py" devtools/scripts/site-next-overlay.py

# The changelog page (site/changelog/, from CHANGELOG.md:
# devtools/docs/changelog.py). It uses the design's stylesheets, so it is
# built after the overlay. The overlay only adds and replaces files, so one
# link check afterwards covers every page that is served.
"$py" devtools/docs/changelog.py --out site/changelog --site site
bash devtools/scripts/check-site-links.sh site

# What Vercel serves (vercel.json: outputDirectory). site/ itself holds the
# functions' sources (site/api/), their tests (site/tests/, run with
# node --test site/tests/*.test.mjs) and vercel.json, none of them pages.
mkdir site/dist
for f in site/* site/.[!.]*; do
  [ -e "$f" ] || continue
  case "${f#site/}" in
    api | tests | dist | vercel.json) continue ;;
  esac
  cp -R "$f" site/dist/
done
