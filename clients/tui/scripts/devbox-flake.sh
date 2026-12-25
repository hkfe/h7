#!/usr/bin/env bash
# Flake hunt for the TUI on the devbox. Same pinned Node and npm ci as
# devbox-test.sh (its NODE_VERSION and NODE_SHA256 lines are read from
# there), then the whole suite runs again and again:
#
#   H7_TUI_RUNS=10 bash scripts/devbox-flake.sh [bun test args...]
#
# Env: H7_TUI_RUNS runs (default 5); H7_TUI_TIMEOUT per-test timeout in ms
# (default 5000, bun's own, as in CI); H7_TUI_RUN_TIMEOUT seconds before a
# hung run is killed (default 900); H7_TUI_OUT keeps the JUnit and logs
# there (default: a temp dir, removed at exit); BUN_TEST_SERIAL=1 drops
# --parallel, as .github/scripts/bun-test.sh does; H7_TS_LOCK=1 as in
# devbox-test.sh.
#
# Prints one table row per test file (runs passed, runs failed, mean time,
# slowest test), then every test that failed in any run with its first
# error. Exits non-zero if any run failed.
set -euo pipefail
cd "$(dirname "$0")/.."
runs="${H7_TUI_RUNS:-5}"
timeout_ms="${H7_TUI_TIMEOUT:-5000}"
run_timeout="${H7_TUI_RUN_TIMEOUT:-900}"
eval "$(grep -E '^NODE_(VERSION|SHA256)=' scripts/devbox-test.sh)"
: "${NODE_VERSION:?not found in devbox-test.sh}" "${NODE_SHA256:?not found in devbox-test.sh}"

node_dir="$(mktemp -d)"
out="${H7_TUI_OUT:-}"
if [ -z "$out" ]; then
    out="$(mktemp -d)"
    trap 'rm -rf "$node_dir" "$out"' EXIT
else
    mkdir -p "$out"
    trap 'rm -rf "$node_dir"' EXIT
fi
tarball="node-$NODE_VERSION-linux-x64.tar.xz"
curl -fsSL -o "$node_dir/$tarball" "https://nodejs.org/dist/$NODE_VERSION/$tarball"
echo "$NODE_SHA256  $node_dir/$tarball" | sha256sum -c -
tar -xJf "$node_dir/$tarball" -C "$node_dir"
export PATH="$node_dir/node-$NODE_VERSION-linux-x64/bin:$PATH"
if [ "${H7_TS_LOCK:-}" = 1 ]; then npm install --no-audit --no-fund; else npm ci --no-audit --no-fund; fi

parallel=(--parallel)
if [ "${BUN_TEST_SERIAL:-}" = 1 ]; then parallel=(); fi
echo "tui-flake: $runs runs, --timeout $timeout_ms, ${parallel[*]:-serial}, $(nproc) cpus"
failed_runs=0
for i in $(seq 1 "$runs"); do
    start=$(date +%s)
    code=0
    timeout --kill-after=30 "$run_timeout" npx bun test "${parallel[@]}" --timeout "$timeout_ms" \
        --reporter=junit --reporter-outfile="$out/run-$i.xml" "$@" > "$out/run-$i.log" 2>&1 || code=$?
    echo "$code" > "$out/run-$i.code"
    summary="$(grep -E '^ *[0-9]+ (pass|fail|skip)' "$out/run-$i.log" | tr -s ' \n' ' ' || true)"
    echo "run $i/$runs: exit $code in $(( $(date +%s) - start ))s:$summary"
    if [ "$code" -ne 0 ]; then
        failed_runs=$((failed_runs + 1))
        if [ "$code" -eq 124 ] || [ "$code" -eq 137 ]; then echo "  run $i hung: killed after ${run_timeout}s"; fi
        grep -E '^\(fail\)|error:' "$out/run-$i.log" | head -40 | sed 's/^/  /' || true
    fi
done

if python3 -c "" > /dev/null 2>&1; then py=python3; else py=python; fi
"$py" - "$out" "$runs" "$(cd ../../.github/scripts && pwd)" <<'PY'
import os, sys
out, runs, scripts = sys.argv[1], int(sys.argv[2]), sys.argv[3]
sys.path.insert(0, scripts)
from junit_report import cases, status, test_id  # noqa: E402

files = {}   # file -> {"ok": runs passed, "bad": runs failed, "time": [s], "slow": (s, name)}
tests = {}   # test id -> {"passed": n, "failed": n, "error": first message}
for i in range(1, runs + 1):
    path = os.path.join(out, "run-%d.xml" % i)
    seen = {}
    if os.path.getsize(path) if os.path.exists(path) else 0:
        for case, file in cases(path):
            file = (file or "?").removeprefix("./")
            st = status(case)
            t = float(case.get("time") or 0)
            f = seen.setdefault(file, {"failed": False, "time": 0.0})
            f["time"] += t
            f["failed"] |= st == "failed"
            row = files.setdefault(file, {"ok": 0, "bad": 0, "time": [], "slow": (0.0, "")})
            if t > row["slow"][0]:
                row["slow"] = (t, case.get("name") or "")
            entry = tests.setdefault(test_id(case, file), {"passed": 0, "failed": 0, "error": ""})
            if st == "failed":
                entry["failed"] += 1
                if not entry["error"]:
                    for child in case:
                        if child.tag in ("failure", "error"):
                            text = (child.get("message") or child.text or "").strip()
                            entry["error"] = text.splitlines()[0][:160] if text else child.tag
            elif st == "passed":
                entry["passed"] += 1
    else:
        print("run %d: no JUnit report (crash or hang)" % i)
    for file, f in seen.items():
        row = files[file]
        row["bad" if f["failed"] else "ok"] += 1
        row["time"].append(f["time"])

print()
print("| file | pass | fail | mean s | slowest test (max s) |")
print("|---|---:|---:|---:|---|")
for file in sorted(files, key=lambda k: (-files[k]["bad"], -sum(files[k]["time"]))):
    row = files[file]
    mean = sum(row["time"]) / max(len(row["time"]), 1)
    slow_s, slow_name = row["slow"]
    print("| %s | %d | %d | %.2f | %s (%.2f) |" % (file, row["ok"], row["bad"], mean, slow_name.replace("|", "/")[:70], slow_s))
total = sum(len(r["time"]) for r in files.values())
print()
bad = {k: v for k, v in tests.items() if v["failed"]}
print("%d files, %d tests, %d file-runs, %d tests failed at least once" % (len(files), len(tests), total, len(bad)))
for name, v in sorted(bad.items()):
    kind = "flaky" if v["passed"] else "failing"
    print("  %s %d/%d: %s: %s" % (kind, v["failed"], v["failed"] + v["passed"], name, v["error"]))
PY

if [ "$failed_runs" -ne 0 ]; then
    echo "tui-flake: $failed_runs of $runs runs failed"
    exit 1
fi
echo "tui-flake: ok ($runs runs)"
