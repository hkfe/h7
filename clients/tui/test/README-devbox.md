# The TUI suite on the devbox

Two scripts, both run from the repo root through `devbox run` (never on a
dev PC). Both download the pinned Node from `scripts/devbox-test.sh` and run
`npm ci` (`H7_TS_LOCK=1`: `npm install`, to regenerate the lock).

```
# The gate: typecheck, then every test once.
python -m devbox run --timeout 3600 -- bash clients/tui/scripts/devbox-test.sh

# Flake hunt: the whole suite N times, as CI runs it (bun test --parallel).
python -m devbox run --timeout 7200 -- env H7_TUI_RUNS=10 bash clients/tui/scripts/devbox-flake.sh
```

`devbox-flake.sh` settings (env): `H7_TUI_RUNS` (default 5),
`H7_TUI_TIMEOUT` per-test timeout in ms (default 5000, bun's own),
`H7_TUI_RUN_TIMEOUT` seconds before a hung run is killed (default 900),
`H7_TUI_OUT` a directory to keep each run's JUnit and log in,
`BUN_TEST_SERIAL=1` to run the files in one process. Extra arguments go to
`bun test` (a file or `-t` filter, to hammer one test).

## Reading the output

One line per run (`run 3/10: exit 0 in 41s: 1234 pass 0 fail`), then a
table, failing files first, then slowest:

| column | meaning |
|---|---|
| file | the test file |
| pass / fail | runs in which every test in the file passed / at least one failed |
| mean s | the file's summed test time, averaged over runs |
| slowest test (max s) | the file's slowest test in any run, and that time |

Under the table, every test that failed at least once: `failing` (failed
every run it ran) or `flaky` (passed in some runs), with `failed/ran` and its
first error. The script exits non-zero if any run failed, so a green
`tui-flake: ok (10 runs)` is the pass mark. A slowest time near the
`--timeout` is a flake waiting to happen.
