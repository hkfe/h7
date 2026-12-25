# Sanitizer runs

`run.sh` runs a crate's lib and integration tests under AddressSanitizer
(with LeakSanitizer) or ThreadSanitizer. It needs nightly with `rust-src`
on x86_64 Linux, so run it on the devbox, never on a dev PC:

```
PYTHONPATH=... python -m devbox run --timeout 7200 -- \
  bash devtools/sanitizers/run.sh tsan h7-kernel h7-warden
```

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
| `SAN_EXTRA_RUSTFLAGS` | appended to `RUSTFLAGS`, e.g. `--cfg loom` |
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

## Covered so far

`h7-kernel` (types), `h7-identity`, `h7-warden`, `h7-statetree`,
`h7-trace`, `h7-errors`, `h7-config`, `h7-services-gen`,
`h7-services-gen-sample`, and `h7-backend-{api,claude,codex,acp,contract}`
are clean under both sanitizers. The claude crate's loom models also run
under TSan:

```
SAN_EXTRA_RUSTFLAGS="--cfg loom" SAN_TARGET_SUFFIX=-loom \
  SAN_TEST_ARGS=loom devtools/sanitizers/run.sh tsan h7-backend-claude
```
