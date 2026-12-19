#!/usr/bin/env bash
# prune-closed.sh: in a checkout of the snapshots branch (the current
# folder), removes the pictures of pull requests of $REPO that are not
# open. Lists every open one, all pages; a failed call stops it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
open=$(gh api --paginate "repos/$REPO/pulls?state=open&per_page=100" --jq ".[].number" | paste -sd, -)
python3 "$here/publish.py" prune --into . --open "$open"
