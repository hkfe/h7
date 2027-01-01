#!/usr/bin/env bash
# Prints the given paths (relative to the repo root) as one base64 tar
# between markers. Run last on the devbox; unship.sh unpacks the log locally.
set -euo pipefail
root="$(cd "$(dirname "$0")/../../.." && pwd)"
echo "H7-SHIP-BEGIN"
tar czf - -C "$root" "$@" | base64 -w0
echo
echo "H7-SHIP-END"
