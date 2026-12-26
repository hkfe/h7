#!/usr/bin/env bash
# Soak the ProtoWire chaos suites over fresh seeds.
#
# Runs `cargo test -p $H7_CHAOS_PKG --release -- --ignored chaos` again and
# again, each run with a new H7_CHAOS_SEED, until H7_CHAOS_SECS seconds have
# passed. Every failing seed is appended to $H7_CHAOS_FAILS with its log
# file, so a failure replays with:
#   H7_CHAOS_SEED=<seed> cargo test -p h7-wire --release -- --ignored chaos
#
# Environment (all optional):
#   H7_CHAOS_SECS   how long to run, default 600
#   H7_CHAOS_PKG    the package to test, default h7-wire
#   H7_CHAOS_FILTER the test name filter, default chaos
#   H7_CHAOS_FAILS  where failing seeds go, default target/chaos-failures.txt
#   H7_CHAOS_LOGS   where failing runs' output goes, default target/chaos-logs
# Exit status: 0 when no run failed, 1 otherwise.
set -u

secs="${H7_CHAOS_SECS:-600}"
pkg="${H7_CHAOS_PKG:-h7-wire}"
filter="${H7_CHAOS_FILTER:-chaos}"
fails="${H7_CHAOS_FAILS:-target/chaos-failures.txt}"
logs="${H7_CHAOS_LOGS:-target/chaos-logs}"

mkdir -p "$(dirname "$fails")" "$logs"

# Build once up front so the loop only runs tests.
if ! cargo test -p "$pkg" --release --no-run; then
    echo "soak: the build failed" >&2
    exit 1
fi

fresh_seed() {
    # 64 bits from the OS; fall back to the clock and the loop count.
    if [ -r /dev/urandom ]; then
        od -An -N8 -tu8 /dev/urandom | tr -d ' \n'
    else
        echo "$(date +%s%N)$runs"
    fi
}

end=$(( $(date +%s) + secs ))
runs=0
failed=0
while [ "$(date +%s)" -lt "$end" ]; do
    seed="$(fresh_seed)"
    runs=$((runs + 1))
    log="$logs/seed-$seed.log"
    if H7_CHAOS_SEED="$seed" cargo test -p "$pkg" --release -- --ignored "$filter" >"$log" 2>&1; then
        rm -f "$log"
    else
        failed=$((failed + 1))
        echo "$seed $pkg $filter $log" >>"$fails"
        echo "soak: run $runs failed, seed=$seed (log: $log)" >&2
    fi
done

echo "soak: $runs runs, $failed failed, ${secs}s, package $pkg, filter '$filter'"
[ "$failed" -eq 0 ]
