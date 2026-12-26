#!/usr/bin/env bash
# Runs a rotating subset of the nightly criterion benches inside a fixed
# time slice, then checks each target against its baseline and the alarms.
#
#   bash devtools/bench/run.sh [--slice-minutes N] [--night N] [--update]
#                              [--baselines DIR] [target...]
#
# Targets are this package's [[bench]] entries (benches/<target>.rs). With
# no target named, run.sh picks the night's subset: as many targets as fit
# in the slice at BENCH_TARGET_MINUTES each, starting at an offset that
# moves on every night (--night, default the day of the year), so every
# target runs every few nights. It never starts a target that would not
# finish inside the slice.
#
# Each target runs BENCH_RUNS times. The result goes to
# results/<target>.json and is compared with <baselines>/<target>.json
# (default devtools/bench/baselines, not tracked: the nightly job restores
# it from the last good run's artifact) and alarms.toml. A target that
# passes becomes the new baseline; one that fails is re-run once on the
# failing ids before it counts as an alarm. --update writes the result
# over the baseline whatever the check says.
#
# Exit 0: every run target passed. Exit 1: an alarm (the nightly job opens
# an issue). Exit 2: usage or build error.
#
# Env: BENCH_RUNS (default 3), BENCH_TARGET_MINUTES (default 10),
# BENCH_ARGS (criterion flags), CARGO, PYTHON.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
cd "$HERE"

slice=60
night=$((10#$(date -u +%j)))
update=0
baselines=$HERE/baselines
picked=()
while [ $# -gt 0 ]; do
  case "$1" in
    --slice-minutes) slice=$2; shift 2 ;;
    --night) night=$2; shift 2 ;;
    --baselines) baselines=$2; shift 2 ;;
    --update) update=1; shift ;;
    -h|--help) sed -n '2,27p' "$0"; exit 0 ;;
    -*) echo "run.sh: unknown flag $1" >&2; exit 2 ;;
    *) picked+=("$1"); shift ;;
  esac
done

CARGO=${CARGO:-cargo}
PY=${PYTHON:-python3}
RUNS=${BENCH_RUNS:-3}
PER=${BENCH_TARGET_MINUTES:-10}
read -r -a CRIT_ARGS <<< "${BENCH_ARGS:---warm-up-time 1 --measurement-time 3 --sample-size 30 --noplot}"
SHA=$(git rev-parse --short HEAD 2>/dev/null || echo unknown)
BOX="$(uname -s) $(nproc 2>/dev/null || echo '?')c $(uname -r)"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HERE/target}
case "$CARGO_TARGET_DIR" in /*) ;; *) CARGO_TARGET_DIR=$HERE/$CARGO_TARGET_DIR ;; esac
CRIT_DIR=$CARGO_TARGET_DIR/criterion
WORK=$HERE/results/.work
mkdir -p "$WORK" "$baselines"

mapfile -t all < <("$CARGO" metadata --format-version 1 --no-deps --manifest-path Cargo.toml | "$PY" -c '
import json, sys
for pkg in json.load(sys.stdin)["packages"]:
    for t in pkg["targets"]:
        if "bench" in t["kind"]:
            print(t["name"])
' | tr -d '\r' | sort)
if [ ${#all[@]} -eq 0 ]; then
  echo "run.sh: no bench targets in Cargo.toml" >&2
  exit 2
fi

if [ ${#picked[@]} -eq 0 ]; then
  fit=$((slice / PER))
  [ "$fit" -lt 1 ] && fit=1
  [ "$fit" -gt ${#all[@]} ] && fit=${#all[@]}
  start=$(( (night * fit) % ${#all[@]} ))
  for i in $(seq 0 $((fit - 1))); do
    picked+=("${all[$(( (start + i) % ${#all[@]} ))]}")
  done
fi
for t in "${picked[@]}"; do
  if ! printf '%s\n' "${all[@]}" | grep -qx "$t"; then
    echo "run.sh: no bench target '$t' (have: ${all[*]})" >&2
    exit 2
  fi
done
echo "=== night $night, slice ${slice}m, ${PER}m per target: ${picked[*]}"

# Build every picked target first, so a compile error is a build failure
# (exit 2) and not an alarm, and build time stays out of the slice.
build=()
for t in "${picked[@]}"; do build+=(--bench "$t"); done
"$CARGO" bench --no-run "${build[@]}" || exit 2

bench_once() {
  local t=$1 filter=${2:-}
  rm -rf "$CRIT_DIR"
  if [ -n "$filter" ]; then
    "$CARGO" bench --bench "$t" -- "${CRIT_ARGS[@]}" "$filter"
  else
    "$CARGO" bench --bench "$t" -- "${CRIT_ARGS[@]}"
  fi
}

began=$(date +%s)
status=0
for t in "${picked[@]}"; do
  used=$(( ($(date +%s) - began) / 60 ))
  if [ $((used + PER)) -gt "$slice" ]; then
    echo "=== skip $t: ${used}m of the ${slice}m slice used"
    continue
  fi
  echo "=== bench $t ($RUNS runs, $SHA)"
  snaps=()
  for n in $(seq 1 "$RUNS"); do
    bench_once "$t"
    "$PY" collect.py snapshot "$CRIT_DIR" "$WORK/$t-$n.json"
    snaps+=("$WORK/$t-$n.json")
  done
  result=$HERE/results/$t.json
  baseline=$baselines/$t.json
  "$PY" collect.py assemble --target "$t" --sha "$SHA" --box "$BOX" --out "$result" "${snaps[@]}"

  if [ "$update" -eq 1 ]; then
    "$PY" compare.py "$result" "$baseline" || true
    cp "$result" "$baseline"
    continue
  fi
  failing=$WORK/$t-failing.txt
  rm -f "$failing"
  if "$PY" compare.py "$result" "$baseline" --failing-out "$failing"; then
    cp "$result" "$baseline"
    continue
  fi
  if [ -s "$failing" ]; then
    filter=$("$PY" collect.py filter < "$failing")
    echo "=== re-run $t: $(tr '\n' ' ' < "$failing")"
    bench_once "$t" "$filter"
    rm -f "$WORK/$t-rerun.json"
    if "$PY" collect.py snapshot "$CRIT_DIR" "$WORK/$t-rerun.json"; then
      "$PY" collect.py rerun "$result" "$WORK/$t-rerun.json"
      if "$PY" compare.py "$result" "$baseline"; then
        cp "$result" "$baseline"
        continue
      fi
    fi
  fi
  echo "=== ALARM $t"
  status=1
done
exit "$status"
