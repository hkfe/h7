# Test rules check

`check.py` checks that the tests of the 0.6 crates follow the layer-1 rules:
fast, deterministic, no real clock, no real network, no real agent CLIs, no
snapshot files and small property-test runs. It needs Python 3.9+ and only
the standard library. It reads files; it never runs cargo and never touches
the network, so it takes seconds on a bare runner.

```
python3 devtools/test-rules/check.py            # this repo
python3 devtools/test-rules/check.py ROOT       # another checkout
python3 devtools/test-rules/check.py --all      # fail on a hit in any crate
python -m unittest discover -s devtools/test-rules -p "test_*.py" -v
```

## The layers, in short

1. **PR gate** (GitHub `ci`, Linux and Windows): contract tests with fakes,
   for the touched crates. This check guards this layer.
2. **Nightly** (a scheduled GitHub Actions job): big property runs, fuzzing,
   chaos, crash-kill, sanitizers, loom/shuttle, mutation testing, benches.
   A heavy test stays in the code, marked `#[ignore = "nightly"]`; the
   nightly job runs `cargo test --workspace -- --ignored` with
   `PROPTEST_CASES=20000`.
3. **Release**: real binaries on every OS, `tests/e2e-06`, soaks, installers.
4. **In use**: crash reports and dogfooding.

## What it scans

- Crates: every folder holding a `Cargo.toml` under `server/`, except the
  0.5 `server/h7-*` crates, plus `devtools/h7-fuzz-targets`. A new crate is
  picked up without editing the script. `tests/e2e-06` (release layer) is
  skipped.
- Test code: `<crate>/tests/**/*.rs` (not `tests/fixtures/` or
  `tests/golden/`), `src/**/tests.rs`, `src/**/tests/*.rs`, a file pulled
  in by `#[cfg(test)] mod x;`, and the body of an inline
  `#[cfg(test)] mod x { .. }` (also with other attributes between the cfg
  and `mod`, and in the middle of a file).
- Skipped: a test fn with `#[ignore = "nightly"]`, and a whole file with
  `#![cfg(feature = "nightly")]` or
  `#![cfg_attr(not(feature = "nightly"), ignore)]`.

A small lexer blanks comments (nested too), strings, raw strings
(`r#".."#`) and char literals while keeping line numbers, so a rule word
inside a string or a comment is never a hit, and attributes spread over
several lines are read whole. Test fn bodies are found by brace matching.

## Rules

| Id | Flags | Fine |
|---|---|---|
| `sleep` | `std::thread::sleep` (always); `tokio::time::sleep`, `time::sleep(`, a bare `sleep(` imported from tokio | tokio sleep in a `#[tokio::test(start_paused = true)]` fn, or in a helper of a file whose every tokio test is paused |
| `network` | a non-loopback literal (`0.0.0.0`, `[::]`, a non-127 IPv4, a hostname) or `UNSPECIFIED` passed to `TcpListener::bind`, `TcpStream::connect`, `UdpSocket::bind`, quinn `Endpoint::server`/`client`, `connect_async`; any `reqwest::`, `ureq::` or hyper client use | loopback (`127.x`, `localhost`, `[::1]`); an address string that is only parsed, not passed to one of those calls |
| `agent-cli` | `Command::new` or `which()` with `claude`, `codex`, `gemini`, `opencode`, `cursor-agent` or `amp` (any path, `.exe` too) | other commands, such as `Command::new("true")`; use `fake_backend()` |
| `snapshot` | `insta::`, `assert_*snapshot!`, `expect_file!`, reading a `*_BLESS` env var, a path with a `golden` or `snapshots` segment or a `.snap` file, any `tests/golden/`, `tests/snapshots/` or `snapshots/` dir | input files under `tests/fixtures/` |
| `cases` | a `proptest!` block, `#[proptest]` or `TestRunner` whose config is missing, is the default, or sets `with_cases(N)` / `cases: N` with a literal N > 64 | a config built with `cases(..)` (`h7_test_support::cases`, or the same logic inlined), or a literal N <= 64. A config named by a fn or const in the same file is followed one level |
| `ignore-reason` | `#[ignore]` with no reason or a reason other than `"nightly"`; `#[cfg_attr(cond, ignore..)]` (except under `miri`) | `#[ignore = "nightly"]` |
| `timeout` | `tokio::time::timeout` in a test (or its helper) on a real clock. **Warning only, never fails** | a paused clock; run time is reported, never limited |

Each hit is one line:

```
test-rules: <rule> <file>:<line> <fn>: <what to do>
```

`<fn>` is the enclosing fn, or `-` at module level.

## Escape hatch

A reviewed exception is a comment on the line of the hit or the line above:

```rust
// test-rules: allow(network): the contract is the dual-stack listener itself
let l = TcpListener::bind("[::]:0").await?;
```

Several rules may share one comment: `allow(sleep, timeout): <reason>`.
The reason is required: an allow without one, or with an unknown rule id,
is itself a hit (rule `allow-reason`) and suppresses nothing. Every allow
that suppressed a hit is printed (`test-rules: allowed ...`), so exceptions
stay visible in the job log.

## Report or enforce

`enforced.txt` lists the crate dirs (relative to the repo root, one per line,
`#` comments) whose hits fail the check. Every other crate is report only.

- Under GitHub Actions (`GITHUB_ACTIONS` set), a hit in an enforced crate is
  an `::error` annotation and any other hit a `::warning`, so both show on
  the PR's diff.
- The exit code is 1 only when an enforced crate has a hit (`timeout` never
  counts). `--all` makes a hit in any crate fail, for a local look at the
  whole tree.
- A line `*` enforces every crate.

### Adding a crate

When a crate's slimming PR lands, the same PR adds the crate dir to
`enforced.txt`:

1. Run `python3 devtools/test-rules/check.py` and fix or allow (with a
   reason) every hit for the crate. Heavy tests move to nightly with
   `#[ignore = "nightly"]`; nothing is deleted without the rule it guarded
   being guarded elsewhere.
2. Add the line, for example `server/wire`, to `enforced.txt`.
3. The `RealRepo` test in `test_check.py` then asserts the crate stays clean.

Once every crate is listed, the list becomes `*`.
