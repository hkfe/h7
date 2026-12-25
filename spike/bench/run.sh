#!/usr/bin/env bash
# Runs the spike bench on the devbox: both runtimes, three runs each,
# interleaved to spread box noise. Writes bench/results/<runtime>-<n>.json
# and prints each one between === RESULT markers (a devbox job only
# returns stdout).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release -p spike-bench
BENCH_SHA=$(git rev-parse --short HEAD 2>/dev/null || echo unknown)
export BENCH_SHA
mkdir -p bench/results
for n in 1 2 3; do
  for rt in ractor kameo; do
    target/release/spike-bench --runtime "$rt" --run "$n" --out "bench/results/$rt-$n.json"
  done
done
