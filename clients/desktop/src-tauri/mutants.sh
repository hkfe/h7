#!/usr/bin/env bash
# Breaks the core's code on purpose, one small change at a time, and lists
# the changes no test notices.   mutants.sh 0/12: that part of them
set -uo pipefail
cd "$(dirname "$0")"
command -v cargo-mutants >/dev/null || cargo install -q --locked cargo-mutants || exit 1
(cd ../../.. && cargo build --locked -q -p h7-server -p fake-claude) || exit 1
export H7_SERVER=${CARGO_TARGET_DIR:-$PWD/../../../target}/debug/h7-server H7_HOME=$(mktemp -d)
cargo mutants --in-place --shard "$1" --timeout 120 --no-shuffle -o "$(mktemp -d)" 2>&1 | grep -v "^ok"
