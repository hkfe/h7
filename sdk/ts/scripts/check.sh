#!/usr/bin/env bash
# The SDK's gate, run the same way by GitHub ci (the `sdk` job) and by
# people: install, generation fresh, tsc clean, every bun test passing.
#
#   bash scripts/check.sh [--no-cargo] [deps] [fresh] [tsc] [test]
#
# No step named runs them all, in that order. Node, npm and npx come from
# PATH (H7_PINNED_NODE=1 sources scripts/node.sh first, Linux x86_64 only).
# H7_TS_LOCK=1 rewrites package-lock.json (npm install instead of npm ci).
#
# fresh: with cargo on PATH, gen.sh regenerates all of src/gen and the
# result must match what was there; a planted orphan pb file must be
# removed. With --no-cargo (or no cargo), only the pb files generated from
# the committed kernel and wire protos are regenerated (buf, into a temp
# folder) and compared; the pb files of the service schema need
# h7-services-gen. The schema's .ts half is checked by the Rust test
# h7-services-gen sdk_ts_fresh either way.
#
# Freshness compares with the working tree, not with git: run it on a
# clean, committed tree.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
if [ "${H7_PINNED_NODE:-}" = 1 ]; then source "$here/scripts/node.sh"; fi
cd "$here"

cargo_ok=1
steps=()
for arg in "$@"; do
  case "$arg" in
    --no-cargo) cargo_ok=0 ;;
    deps | fresh | tsc | test) steps+=("$arg") ;;
    *) echo "check: unknown argument '$arg'" >&2; exit 2 ;;
  esac
done
if [ ${#steps[@]} -eq 0 ]; then steps=(deps fresh tsc test); fi
if ! command -v cargo >/dev/null 2>&1; then cargo_ok=0; fi

rm -rf work-check
trap 'rm -rf "$here/work-check"' EXIT

deps() {
  if [ "${H7_TS_LOCK:-}" = 1 ]; then npm install --no-audit --no-fund; else npm ci --no-audit --no-fund; fi
}

fresh_all() {
  mkdir -p work-check/before
  if [ -d src/gen ]; then cp -R src/gen/. work-check/before/; fi
  # A pb file whose proto is gone must not survive generation (buf.gen.yaml
  # has clean: true); plant one and require gen.sh to remove it.
  local orphan=src/gen/pb/h7/svc/zz_orphan_pb.ts
  mkdir -p "$(dirname "$orphan")"
  echo "// orphan" > "$orphan"
  bash "$here/scripts/gen.sh"
  if [ -e "$orphan" ]; then
    echo "check: gen.sh left an orphan pb file behind ($orphan)" >&2
    rm -f "$orphan"
    exit 1
  fi
  # git diff --no-index: works where diffutils is missing.
  if ! git -c core.autocrlf=false diff --no-index --stat --exit-code work-check/before src/gen; then
    echo "check: src/gen is stale; run scripts/gen.sh and commit it" >&2
    exit 1
  fi
}

fresh_pb() {
  # buf.gen.yaml without the generator's proto input, writing to a temp
  # folder. clean: true there, so an orphan in src/gen/pb shows as a
  # file only on one side.
  mkdir -p work-check/want work-check/have
  sed -e '/work\/out\/proto/d' -e 's#out: src/gen/pb#out: work-check/want#' buf.gen.yaml > work-check/buf.gen.yaml
  npx buf generate --template work-check/buf.gen.yaml
  if [ -d src/gen/pb ]; then cp -R src/gen/pb/. work-check/have/; fi
  rm -rf work-check/have/h7/svc
  if ! git -c core.autocrlf=false diff --no-index --stat --exit-code work-check/want work-check/have; then
    echo "check: src/gen/pb is stale; run scripts/gen.sh (needs cargo) and commit it" >&2
    exit 1
  fi
}

tsc_check() {
  local want have
  want="Version $(node -p 'require("./package.json").devDependencies.typescript')"
  have="$(npx tsc --version)"
  if [ "$have" != "$want" ]; then
    echo "check: tsc is '$have', package.json pins '$want'; run H7_TS_LOCK=1 bash scripts/check.sh deps and commit package-lock.json" >&2
    exit 1
  fi
  echo "$have"
  npx tsc --noEmit -p .
}

for step in "${steps[@]}"; do
  case "$step" in
    deps) deps ;;
    fresh) if [ "$cargo_ok" = 1 ]; then fresh_all; else fresh_pb; fi ;;
    tsc) tsc_check ;;
    test) npx bun test ;;
  esac
done
echo "check: sdk/ts ok (${steps[*]})"
