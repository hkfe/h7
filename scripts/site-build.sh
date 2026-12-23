#!/usr/bin/env bash
# Builds h7.dev into site/: copies in the install scripts (served at
# h7.dev/install.sh and /install.ps1), builds the docs (site/docs/, from
# docs/guide and the registry: devtools/docs/build.py), builds the plugin
# library (site/plugins/, from the index of plugins/: devtools/docs/library.py)
# and checks that every relative link resolves. Vercel runs it as the build
# command (vercel.json), and so does the Site workflow, so a broken link
# fails both.
#
#   bash scripts/site-build.sh

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

if command -v python3 > /dev/null 2>&1; then py=python3; else py=python; fi
cp packaging/install/install.sh packaging/install/install.ps1 site/
"$py" devtools/docs/build.py --out site/docs

# The library needs an index, and build_index.py needs Python 3.11
# (tomllib). Without one it is left out, and nothing else links to it. The
# index is built outside site/: publishing it at h7.dev/plugins/index.json,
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
    "$index_py" devtools/registry/build_index.py build --out "$index_dir/index.json"
    "$py" devtools/docs/library.py --index "$index_dir/index.json" --out site/plugins
    rm -rf "$index_dir"
else
    echo "site-build: no Python 3.11 or newer; h7.dev/plugins is not built" >&2
fi
bash scripts/check-site-links.sh site
