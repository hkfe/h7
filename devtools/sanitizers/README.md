# Sanitizer runs

`run.sh` runs a crate's lib and integration tests under AddressSanitizer
(with LeakSanitizer) or ThreadSanitizer. It needs nightly with `rust-src`
on x86_64 Linux. The `asan` and `tsan` suites of
`.github/workflows/nightly-deep.yml` run it on a GitHub ubuntu runner, one
0.6 crate per night each (see "In the nightly" below). On any x86_64 Linux
machine:

```
devtools/sanitizers/run.sh <asan|tsan> <crate> [<crate>...]
```

For each crate it runs

```
cargo +nightly test -Zbuild-std --target x86_64-unknown-linux-gnu --locked \
  -p <crate> --lib --tests
```

with `RUSTFLAGS` and `RUSTDOCFLAGS` set to
`-Zsanitizer=<address|thread> -Cforce-frame-pointers=yes`.

- `-Zbuild-std` rebuilds std with the sanitizer, so std's own atomics and
  locks are seen and the ABI matches across every crate.
- `--target` keeps the flags off build scripts and proc macros.
- `CARGO_TARGET_DIR` is `target-asan` or `target-tsan`, so normal builds
  keep their cache. Both are gitignored.
- TSan: `TSAN_OPTIONS=halt_on_error=1 second_deadlock_stack=1
  suppressions=devtools/sanitizers/tsan.supp`.
- ASan: `ASAN_OPTIONS=detect_leaks=1 detect_stack_use_after_return=1`, and
  `LSAN_OPTIONS=suppressions=devtools/sanitizers/lsan.supp`.
- Cargo starts each test binary in its package directory, so the script
  passes the suppression files by absolute path. It also sets
  `print_suppressions=1`, so a log shows every suppression that matched.

A crate passes when every run exits 0 and its log holds no
`WARNING: ThreadSanitizer`, `ERROR: AddressSanitizer` or
`ERROR: LeakSanitizer` line. The script scans the logs as well as the exit
status because a report in a test's child process need not fail the
parent test. Logs and a `summary.txt` table go to `target-<kind>/logs`.

Knobs (env):

| Variable | Effect |
|---|---|
| `SAN_REPEAT` | run each crate this many times, to shake out flaky races (default 1) |
| `SAN_LOG_DIR` | log directory (default `target-<kind>/logs`) |
| `SAN_EXTRA_RUSTFLAGS` | appended to `RUSTFLAGS`, e.g. `--cfg h7_loom` |
| `SAN_TARGET_SUFFIX` | appended to the target dir, e.g. `-loom`, so a different cfg keeps its own cache |
| `SAN_TEST_ARGS` | passed after `--` to every test binary |

## Suppressions

`tsan.supp` and `lsan.supp` hold only reports from third-party frames
that are noise, not bugs:

- TSan does not model `std::sync::atomic::fence`, so crates that
  synchronize with fences (crossbeam, some of std) can show false races.
- C and assembly built without instrumentation (ring, blake3 asm, Luau
  via mlua) can hide or misplace accesses.
- parking_lot's futex paths.

Every entry has a one-line reason above it. A report whose top frame is
H7 code is a bug: fix it in the crate, with the failing test as the
regression test. Never suppress it.

## Running loom models under TSan

A crate's loom models can also run under TSan:

```
SAN_EXTRA_RUSTFLAGS="--cfg h7_loom" SAN_TARGET_SUFFIX=-loom \
  SAN_TEST_ARGS=loom devtools/sanitizers/run.sh tsan h7-backend-claude
```

## In the nightly

`.github/workflows/nightly-deep.yml` is the deep half of layer 2
(scheduled, never in the PR gate). Each suite has a fixed time slice, its
job's timeout, and a suite that runs out of time is red:

| Suite | What it runs | Slice |
|---|---|---|
| `asan` | `run.sh asan <crate>`, one 0.6 crate a night | 60 min |
| `tsan` | `run.sh tsan <crate>`, the same crate | 60 min |
| `models` | `RUSTFLAGS="--cfg h7_loom"` (or `shuttle`) `cargo test --release -p <crate> -- loom` (or `shuttle`) for every crate with `cfg(h7_loom)` or `cfg(shuttle)` dependencies: a model test's path must name its model (`loom_tests::...`), and a crate where none ran is red | 60 min |
| `mutants` | `cargo mutants -p <crate> --no-shuffle --shard k/n` on one 0.6 crate a night (settings in `.cargo/mutants.toml`): a crate with more than 200 mutants is cut into shards, one shard per visit of the rotation. Missed mutants do not make it red: they go to the job summary and the issue `Mutants missed: <crate>` (label `mutants`, which does not block a release) | 150 min |
| `bench` | `devtools/bench/run.sh` for every crate with `benches/` (devtools/bench/README.md) | 60 min |

A manual run (Actions, nightly-deep, "Run workflow") can pick `suites`
and a `crate` for asan, tsan and mutants. A pull request that changes the
workflow, `.cargo/mutants.toml`, `devtools/bench/` or this folder runs every suite
in smoke mode on `h7-errors`, without touching issues.

The sanitizers have one job each, `asan` and `tsan`, each with a 60 minute slice. Each night
`.github/scripts/nightly_plan.py` picks the next 0.6 crate in its rotation
for each job, so every 0.6 crate is covered every N nights for N crates.
The job installs a dated nightly (`SAN_TOOLCHAIN` in the workflow, passed
to `run.sh`; move it forward by hand) with `rust-src` and `llvm-tools` (for
`llvm-symbolizer`) and runs `run.sh <kind> <crate>`; the logs and
`summary.txt` are a 7-day artifact of the run.

A red job opens or updates the issue for that suite and crate
(`Nightly red: asan h7-wire`, labels `nightly` and `nightly:asan`),
and an open `nightly` issue blocks the next release. Only a green run of
the same suite on the same crate closes it. Fix the report in the crate (a report whose top frame is
H7 code is a bug), then rerun the job for that crate by hand: Actions,
nightly-deep, "Run workflow", suite `asan` or `tsan`, crate `<name>`.
