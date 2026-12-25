#!/usr/bin/env bash
# The robot on Linux: builds the app, its server and the stand-ins once,
# then runs the scenarios in the real window on a screen of its own, over
# and over until MINUTES have gone (once, without it). Prints what failed.
#
#   test/robot/box.sh [file ...]     from clients/desktop
set -uo pipefail
# The devbox's jobs keep the PATH it started with: a tool added since is only here.
for at in /nix/var/nix/profiles/devbox-extra/bin /run/current-system/sw/bin "$HOME/.nix-profile/bin" /nix/var/nix/profiles/default/bin; do
  [ -d "$at" ] && PATH=$PATH:$at
done
export PATH
for tool in xvfb-run xdotool; do
  # Before anything is built.
  command -v $tool >/dev/null || { echo "no $tool here: the robot needs a screen and hands"; exit 1; }
done
cd "$(dirname "$0")/../.."
desktop=$PWD
target=${CARGO_TARGET_DIR:-$desktop/../../target}
(cd ../.. && cargo build --locked -q -p h7-server -p fake-claude) || exit 1
bun install --frozen-lockfile >/dev/null 2>&1 || bun install >/dev/null || exit 1
# What `tauri build --debug` does; its own program is one for node, which the box has not.
step() { "$@" >"$log" 2>&1 || { echo "failed: $*"; tail -40 "$log"; exit 1; }; }
log=$(mktemp)
step bun --bun run build:page
step cargo build --locked --manifest-path src-tauri/Cargo.toml --bin h7-desktop --features tauri/custom-protocol
export H7_SERVER=$target/debug/h7-server
export H7_APP=${CARGO_TARGET_DIR:-$desktop/src-tauri/target}/debug/h7-desktop
if [ -z "${WEBKIT_DRIVER:-}" ]; then
  WEBKIT_DRIVER=$(command -v WebKitWebDriver)
  for lib in $(pkg-config --libs-only-L webkit2gtk-4.1 | sed 's/-L//g'); do
    for at in "$lib/../bin/WebKitWebDriver" "$lib/webkit2gtk-4.1/WebKitWebDriver" "$lib/../libexec/webkit2gtk-4.1/WebKitWebDriver"; do
      [ -x "$at" ] && WEBKIT_DRIVER=$at
    done
  done
fi
export WEBKIT_DRIVER
echo "app: $(ls -la "$H7_APP"); driver: ${WEBKIT_DRIVER:-none}; xdotool: $(command -v xdotool || echo none)"
[ -x "${WEBKIT_DRIVER:-}" ] || { echo "no WebKitWebDriver here"; exit 1; }
out=$(mktemp -d)
files=("$@")
# Not named .test.ts: `bun test` alone does not run them.
[ $# -gt 0 ] || files=(./test/robot/{chat,agents,window,everyday}.robot.ts)
export ROBOT_PICTURES=$out ROBOT_PATIENCE=${ROBOT_PATIENCE:-6}
echo "disk: 50 small files take $( { TIMEFORMAT=%Rs; time for i in $(seq 50); do dd if=/dev/zero of="$out/probe" bs=4k count=1 conv=fsync 2>/dev/null; done; } 2>&1 ); load $(cut -d" " -f1-3 /proc/loadavg 2>/dev/null)"
end=$((SECONDS + ${MINUTES:-0} * 60)) round=0 bad=0
while :; do
  round=$((round + 1))
  xvfb-run -a -s "-screen 0 1400x1000x24" node_modules/.bin/bun test --timeout 60000 "${files[@]}" >"$out/$round.log" 2>&1 || bad=$((bad + 1))
  echo "round $round: $(grep -E '^ *[0-9]+ (pass|fail|skip)' "$out/$round.log" | tr -s ' \n' ' ')"
  grep -aE "^\(fail\)" "$out/$round.log" | sed 's/ \[.*//' | tee -a "$out/failed"
  [ $round = 1 ] && grep -aE "error:|says:" -A25 "$out/$round.log" | head -${LINES_SAID:-400}
  # Nothing works here: more rounds would say no more.
  if [ $round = 1 ] && ! grep -qE '^ *[1-9][0-9]* pass' "$out/1.log"; then
    echo "nothing passed in the first round"
    tail -40 "$out/1.log"
    break
  fi
  [ $SECONDS -lt $end ] || break
done
echo "== over $round rounds, $bad with a failure"
[ -f "$out/failed" ] && sort "$out/failed" | uniq -c | sort -rn
exit $((bad > 0))
