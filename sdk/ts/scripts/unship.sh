#!/usr/bin/env bash
# Unpacks what ship.sh printed: `bash sdk/ts/scripts/unship.sh devbox.log`.
set -euo pipefail
root="$(cd "$(dirname "$0")/../../.." && pwd)"
sed -n '/^H7-SHIP-BEGIN\r\{0,1\}$/,/^H7-SHIP-END\r\{0,1\}$/p' "$1" | sed '1d;$d' | tr -d '\r\n' | base64 -d | tar xzf - -C "$root"
echo "unship: unpacked into $root"
