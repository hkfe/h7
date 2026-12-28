#!/usr/bin/env bash
# Runs a client's tests (bun test) for CI, from clients/tui/ or clients/desktop/:
#
#   bun-test.sh OUT_DIR NAME [FILTER...]
#
# Writes OUT_DIR/NAME.xml (JUnit). When tests fail, their files run once
# more (OUT_DIR/NAME-retry.xml): a test that fails again fails the step; a
# test that passes on the retry is flaky, written to OUT_DIR/flaky-NAME.json
# for the report job (.github/scripts/junit_report.py) and warned about here.
#
# Test files run in parallel, one worker process per core (bun test
# --parallel, which also gives each file a fresh global object).
#
# Env: JOB names the job in the report; NO_SKIPS=1 fails on any skipped
# test and on a run that passed none (the e2e and desktop jobs);
# BUN_TEST_SERIAL=1 runs the files one after another in one process.
set -uo pipefail

out="$1"
name="$2"
shift 2
mkdir -p "$out"
here="$(cd "$(dirname "$0")" && pwd)"
report="$here/junit_report.py"
# python3 is the Microsoft Store stub on some Windows machines.
if python3 -c "" > /dev/null 2>&1; then py=python3; else py=python; fi
bun=node_modules/.bin/bun
parallel=(--parallel)
if [ "${BUN_TEST_SERIAL:-}" = 1 ]; then parallel=(); fi

first="$out/$name.xml"
"$bun" test "${parallel[@]}" "$@" --reporter=junit --reporter-outfile="$first"
code=$?
final="$first"

if [ "$code" -ne 0 ]; then
    if [ ! -s "$first" ]; then
        echo "::error::bun test failed (exit $code) and wrote no JUnit report"
        exit "$code"
    fi
    # Not mapfile: macOS has bash 3.2.
    files=()
    while IFS= read -r file; do files+=("$file"); done < <("$py" "$report" failed-files "$first" | tr -d '\r')
    if [ "${#files[@]}" -eq 0 ]; then
        echo "::error::bun test failed (exit $code) outside any test"
        exit "$code"
    fi
    echo "::group::Retrying ${files[*]}"
    retry="$out/$name-retry.xml"
    "$bun" test "${parallel[@]}" "${files[@]}" --reporter=junit --reporter-outfile="$retry"
    code=$?
    echo "::endgroup::"
    if [ -s "$retry" ]; then
        "$py" "$report" bun-flaky "$first" "$retry" --job "${JOB:-$name}" --out "$out/flaky-$name.json"
    fi
    if [ "$code" -ne 0 ]; then
        echo "::error::tests failed again on retry"
        exit "$code"
    fi
    final="$retry"
fi

"$py" "$report" timing "$first" --title "${JOB:-$name}: tests"

if [ "${NO_SKIPS:-}" = 1 ]; then
    read -r passed failed skipped < <("$py" "$report" counts "$first" | tr -d '\r')
    echo "first run: $passed passed, $failed failed, $skipped skipped"
    if [ "$skipped" -ne 0 ]; then
        echo "::error::$skipped test(s) were skipped"
        exit 1
    fi
    if [ "$passed" -eq 0 ] && [ "$final" = "$first" ]; then
        echo "::error::no test passed"
        exit 1
    fi
fi
exit 0
