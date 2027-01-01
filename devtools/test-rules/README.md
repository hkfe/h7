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
3. **Release**: real binaries on every OS, `devtools/e2e`, soaks, installers.
4. **In use**: crash reports and dogfooding.

## What it scans

- Crates: every folder holding a `Cargo.toml` under `server/`, except the
  0.5 `server/h7-*` crates, plus `devtools/h7-fuzz-targets`. A new crate is
  picked up without editing the script. `devtools/e2e` (release layer) is
  skipped.
- Test code: `<crate>/tests/**/*.rs` (not `tests/fixtures/` or
  `tests/golden/`), `src/**/tests.rs`, `src/**/tests/*.rs`, a file pulled
  in by a test-gated `mod x;`, the body of an inline test-gated
  `mod x { .. }` (also with other attributes between the cfg and `mod`, and
  in the middle of a file), a test-gated fn, and a `#[test]` fn anywhere in
  `src/`. Test-gated means a `cfg` with `test` outside a `not(..)`
  (`cfg(test)`, `cfg(all(test, ..))`, `cfg(any(test, ..))`) or with
  `feature = "testing"`: fakes run in every layer-1 test that uses them, so
  they follow the same rules.
- Skipped: a test fn with `#[ignore = "nightly"]`. That is the only
  marker: the nightly job runs `-- --ignored` with no features, so
  `#![cfg(feature = "nightly")]` compiles tests out of both layers and a
  crate-level `#![cfg_attr(not(feature = "nightly"), ignore)]` ignores
  nothing. Both are `ignore-reason` hits, and the file is still scanned.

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
| `snapshot` | `insta::`, `assert_*snapshot!`, `expect_file!`, reading a `*_BLESS` or `UPDATE_*` env var, a path with a `golden` or `snapshots` segment or a `.snap` file, any `tests/golden/`, `tests/snapshots/` or `snapshots/` dir | input files under `tests/fixtures/` |
| `cases` | a `proptest!` block, `#[proptest]` or `TestRunner` whose config is missing or the default, or whose count is above 64 or cannot be resolved. The count is read from `with_cases(N)`, `cases: N`, `cases(N)` and `prop::config(N)` | `prop::config(32)` (`h7_test_support::prop`), `with_cases(cases(32))` (`h7_test_support::cases`, or the same logic inlined), or any N <= 64. N is a literal or a const of the same file; a config fn of the same file is followed, with a call's arguments put in for its parameters |
| `ignore-reason` | `#[ignore]` with no reason or a reason other than `"nightly"`; `#[cfg_attr(cond, ignore..)]` (except under `miri`); any `cfg(feature = "nightly")` | `#[ignore = "nightly"]` |
| `timeout` | `tokio::time::timeout` in a test (or its helper) on a real clock | a paused clock; run time is reported, never limited |

Each hit is one line:

```
test-rules: <rule> <file>:<line> <fn>: <what to do>
```

`<fn>` is the enclosing fn, or `-` at module level.

## One test binary per crate

Cargo links every top-level `tests/*.rs` as a test binary of its own, and
in CI the links take most of the test build. So a crate's integration tests
are one binary, `it`: `tests/it/main.rs` declares a module per test file
(`tests/it/<name>.rs`), and shared helpers stay in their folders
(`tests/support/mod.rs`), declared once in `main.rs` with `#[path]`. nextest
still runs each test in its own process. A test is named
`<file>::<test>`, so `cargo test -p <crate> --test it <file>::` runs one
file, and a nextest filter is `package(<crate>) & binary(it) &
test(/^<file>::/)`.

Once a crate has `tests/it/main.rs`, a new top-level `tests/*.rs` in it is
a `one-binary` error in every crate, enforced or not: move it to
`tests/it/` and add its `mod` line to `main.rs`.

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
stay visible in the job log, and so is every allow that suppresses nothing
(`test-rules: stale allow ...`), so it can be removed.

Loopback is allowed only where the transport is the contract. A loopback
HTTP client (for example a gateway transport test calling `127.0.0.1`) is
still a `network` hit, because the rule cannot tell which contract a test
covers: mark it with an allow that says so.

## Report or enforce

`enforced.txt` lists the crate dirs (relative to the repo root, one per line,
`#` comments) whose hits fail the check. Every other crate is report only.

- Under GitHub Actions (`GITHUB_ACTIONS` set), a hit in an enforced crate is
  an `::error` annotation and any other hit a `::warning`, so both show on
  the PR's diff.
- The exit code is 1 when an enforced crate has a hit. `--all` makes a hit
  in any crate fail, for a local look at the whole tree.
- A line `*` enforces every crate.
- Every other line must name a scanned crate: a typo or a moved crate would
  enforce nothing, so the check exits 2 and names the line.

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
