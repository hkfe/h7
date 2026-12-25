#!/usr/bin/env bash
# The SDK's gate on the devbox: generation is fresh, tsc is clean, every
# bun test passes. H7_TS_LOCK=1 rewrites package-lock.json first.
#
# Freshness compares src/gen before and after gen.sh, not against git: the
# devbox may receive the work as uncommitted changes, so git's view of
# src/gen depends on how they were applied. So a regenerated file that is
# in the working tree but not committed passes here: run the gate on a
# clean, committed tree.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
# One Node for gen.sh and this script.
source "$here/scripts/node.sh"
cd "$here"
rm -rf work-check
trap 'rm -rf "$here/work-check"' EXIT
mkdir -p work-check/before
if [ -d src/gen ]; then cp -R src/gen/. work-check/before/; fi
# A pb file whose proto is gone must not survive generation (buf.gen.yaml
# has clean: true); plant one and require gen.sh to remove it.
orphan=src/gen/pb/h7/svc/zz_orphan_pb.ts
mkdir -p "$(dirname "$orphan")"
echo "// orphan" > "$orphan"
bash "$here/scripts/gen.sh"
if [ -e "$orphan" ]; then
  echo "check: gen.sh left an orphan pb file behind ($orphan)" >&2
  rm -f "$orphan"
  exit 1
fi
# git diff --no-index: the devbox has git but no diffutils.
if ! git diff --no-index --stat --exit-code work-check/before src/gen; then
  echo "check: src/gen is stale; run scripts/gen.sh and commit it" >&2
  exit 1
fi
want="Version $(node -p 'require("./package.json").devDependencies.typescript')"
have="$(npx tsc --version)"
if [ "$have" != "$want" ]; then
  echo "check: tsc is '$have', package.json pins '$want'; run npm install on the devbox and commit package-lock.json" >&2
  exit 1
fi
echo "$have"
npx tsc --noEmit -p .
npx bun test
echo "check: sdk/ts ok"
