#!/usr/bin/env bash
# Runs the criterion benches and checks them against
# devtools/bench/baselines/<crate>.json and devtools/bench/alarms.toml. The nightly-deep
# workflow's bench suite runs it on a GitHub ubuntu runner.
#
#   devtools/bench/run.sh [--update] [crate...]
#
# With no crate, every workspace package that has a bench target under
# benches/ is run. Each crate is run 3 times; the result goes to
# devtools/bench/results/<crate>.json and is printed between '=== RESULT <crate>'
# and '=== END'. Ids that fail on time are re-run once before the crate
# fails. --update writes the result over the baseline instead of failing.
#
# Env: BENCH_RUNS (default 3), BENCH_ARGS (criterion flags), CARGO (cargo),
# BENCH_BOX (the machine label recorded in the result), BENCH_PREVIOUS (a
# dir of the previous night's results: a ratio regression then fails only
# when <dir>/<crate>.json was over the limit too; ceilings fail at once).
set -euo pipefail
cd "$(dirname "$0")/../.."

update=0
crates=()
for arg in "$@"; do
  case "$arg" in
    --update) update=1 ;;
    -h|--help) sed -n '2,19p' "$0"; exit 0 ;;
    -*) echo "run.sh: unknown flag $arg" >&2; exit 2 ;;
    *) crates+=("$arg") ;;
  esac
done

CARGO=${CARGO:-cargo}
PY=${PYTHON:-python3}
RUNS=${BENCH_RUNS:-3}
read -r -a CRIT_ARGS <<< "${BENCH_ARGS:---warm-up-time 2 --measurement-time 5 --sample-size 50 --noplot}"
SHA=$(git rev-parse --short HEAD 2>/dev/null || echo unknown)
BOX=${BENCH_BOX:-"$(uname -s) $(nproc 2>/dev/null || echo '?')c $(uname -r)"}
# compare.py's extra flags: the previous night, when the nightly gives one.
prev_args() {
  if [ -n "${BENCH_PREVIOUS:-}" ]; then
    printf '%s\n' --previous "$BENCH_PREVIOUS/$1.json"
  fi
}
# criterion resolves a relative CARGO_TARGET_DIR from the bench's cwd (the
# package dir), so pin it to an absolute path from the repo root.
if [ -n "${CARGO_TARGET_DIR:-}" ] && [ "${CARGO_TARGET_DIR#/}" = "$CARGO_TARGET_DIR" ]; then
  export CARGO_TARGET_DIR="$PWD/$CARGO_TARGET_DIR"
fi
CRIT_DIR=${CARGO_TARGET_DIR:-$PWD/target}/criterion
WORK=devtools/bench/results/.work
mkdir -p "$WORK"

# Prints "<package> <bench-target>" for every bench target under benches/.
bench_targets() {
  "$CARGO" metadata --format-version 1 --no-deps --locked | "$PY" -c '
import json, os, sys
meta = json.load(sys.stdin)
members = set(meta["workspace_members"])
for pkg in meta["packages"]:
    if pkg["id"] not in members:
        continue
    benches = os.path.join(os.path.dirname(pkg["manifest_path"]), "benches") + os.sep
    for t in pkg["targets"]:
        if "bench" in t["kind"] and t["src_path"].startswith(benches):
            print(pkg["name"], t["name"])
'
}

targets=$(bench_targets)
if [ ${#crates[@]} -eq 0 ]; then
  mapfile -t crates < <(printf '%s\n' "$targets" | awk 'NF {print $1}' | sort -u)
  if [ ${#crates[@]} -eq 0 ]; then
    echo "run.sh: no workspace crate has benches/" >&2
    exit 1
  fi
fi

# Runs the crate's bench targets once (only those, so the lib's libtest
# harness never sees criterion flags), optionally filtered to a regex.
bench_once() {
  local crate=$1 filter=${2:-}
  local args=()
  local t
  for t in $(printf '%s\n' "$targets" | awk -v c="$crate" '$1 == c {print $2}'); do
    args+=(--bench "$t")
  done
  if [ ${#args[@]} -eq 0 ]; then
    echo "run.sh: $crate has no bench target under benches/" >&2
    return 1
  fi
  rm -rf "$CRIT_DIR"
  if [ -n "$filter" ]; then
    "$CARGO" bench -p "$crate" --locked "${args[@]}" -- "${CRIT_ARGS[@]}" "$filter"
  else
    "$CARGO" bench -p "$crate" --locked "${args[@]}" -- "${CRIT_ARGS[@]}"
  fi
}

status=0
for crate in "${crates[@]}"; do
  echo "=== bench $crate ($RUNS runs, $SHA)"
  snaps=()
  for n in $(seq 1 "$RUNS"); do
    bench_once "$crate"
    "$PY" devtools/bench/collect.py snapshot "$CRIT_DIR" "$WORK/$crate-$n.json"
    snaps+=("$WORK/$crate-$n.json")
  done
  result=devtools/bench/results/$crate.json
  baseline=devtools/bench/baselines/$crate.json
  "$PY" devtools/bench/collect.py assemble --crate "$crate" --sha "$SHA" --box "$BOX" --out "$result" "${snaps[@]}"

  if [ "$update" -eq 1 ]; then
    "$PY" devtools/bench/compare.py "$result" "$baseline" || true
    cp "$result" "$baseline"
    echo "run.sh: wrote $baseline"
    continue
  fi

  failing=$WORK/$crate-failing.txt
  rm -f "$failing"
  mapfile -t prev < <(prev_args "$crate")
  if "$PY" devtools/bench/compare.py "$result" "$baseline" --failing-out "$failing" "${prev[@]}"; then
    continue
  fi
  if [ -s "$failing" ]; then
    filter=$("$PY" devtools/bench/collect.py filter < "$failing")
    echo "=== re-run $crate: $(tr '\n' ' ' < "$failing")"
    bench_once "$crate" "$filter"
    rm -f "$WORK/$crate-rerun.json"
    if "$PY" devtools/bench/collect.py snapshot "$CRIT_DIR" "$WORK/$crate-rerun.json"; then
      "$PY" devtools/bench/collect.py rerun "$result" "$WORK/$crate-rerun.json"
      if "$PY" devtools/bench/compare.py "$result" "$baseline" "${prev[@]}"; then
        continue
      fi
    else
      echo "run.sh: the re-run of $crate matched no bench" >&2
    fi
  fi
  status=1
done
exit "$status"
