#!/usr/bin/env bash
# Builds h7.adam.lol into site/: copies in the install scripts (served at
# h7.adam.lol/install.sh and /install.ps1), builds the docs (site/docs/, from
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
"$py" devtools/docs/build.py --out site/docs
bash scripts/check-site-links.sh site
