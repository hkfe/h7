# Testing H7 0.6

This guide says how H7 0.6 is tested: what runs where, what a test may
do, and what never gets a test. Read it before you write or change a
test. The reasoning behind it is in
[docs/architecture/testing.html](../architecture/testing.html).

## Scope

It applies to the 0.6 crates: `server/kernel`, `server/store`,
`server/wire`, `server/identity`, `server/warden`, `server/statetree`,
`server/gateway`, `server/services`, `server/backends`, `server/config`,
`server/errors`, `server/trace`, `sdk/ts`, and `server/plugins` and
`server/commands` when they land.

The 0.5 suite described in [.github/CONTRIBUTING.md](../../.github/CONTRIBUTING.md#tests)
stays as it is while 0.5 is maintained. It is not carried into 0.6.

## The four layers

Each layer catches what the one before it cannot see. No layer does
another layer's job.

| Layer | Where it runs | What it runs | Blocks |
| --- | --- | --- | --- |
| 1. PR gate | GitHub `ci`, Linux and Windows | contract tests with fakes for the touched crates, plus clippy and fmt | merging |
| 2. Nightly | a scheduled GitHub Actions job | big property runs, fuzz, chaos, crash-kill, sanitizers, loom and shuttle, mutants, benches against baselines | the next release |
| 3. Release | release pull requests | real binaries on Linux, Windows and macOS, the `devtools/e2e` scenarios, soaks (50-thread, 1,000-agent, 6-hour), installers, client conformance | the release |
| 4. In use | people's machines | crash reports and dogfooding | nothing |

- **Layer 1** takes minutes. It is the only layer that blocks merging.
- **Layer 2** never runs on the devbox. Each suite gets a fixed time
  slice, and targets rotate across nights. A red nightly opens an issue
  and blocks the next release until it is fixed or explained.
- **Layer 3** runs on release pull requests only.
- **Layer 4** feeds new tests only through the bug-fix rule below.

**The devbox is for manual testing only.** No layer runs on it.

## Zones

Each crate is a zone. CI tests the crates a change touches and every
crate that depends on them, worked out from the crate graph by
`.github/scripts/affected.py`. Docs-only changes run nothing. Changes to
CI run everything.

## Contracts per crate

A contract is what a caller relies on. Layer 1 tests contracts.

| Crate | Contract | Test style |
| --- | --- | --- |
| kernel | mailbox limits, admission, park and wake, supervision restarts | rules with a paused clock |
| store | append, read, flush, recover; the chain verifies | model test against an in-memory reference |
| wire | encode then decode gives the same envelope; dedupe and ordering | round-trip properties at low case counts |
| identity, warden | which grants pass and which are refused, with which code | tables of cases, one parametrised test |
| statetree, gateway | the replica equals the server's state; first answer wins | fake store and mem transport |
| backends | a recorded agent stream in, events out | fixture files: recorded inputs, not expected-output snapshots |
| services-gen | schema in, code or a diagnostic out | small example schemas with expected output |
| config, errors, trace | what a file parses to; every code unique and rendered | examples |

- Assert outcomes: return values, errors and the state left behind.
  Never assert which internal function ran.
- Test each thing once, in the crate that owns it. Other crates trust
  those tests and do not repeat them.
- One behaviour per test. Name the test after the behaviour, for example
  `a_full_mailbox_refuses_the_next_send`.
- When cases repeat, write one table-driven test.

## Fakes

A fake is a small working version of a boundary, in memory.

- It is named `fake_<thing>()`.
- It lives in the crate that owns the boundary, behind a `testing`
  cargo feature.
- It passes the same contract suite as the real implementation. A fake
  without that suite is not allowed.
- Other crates use the fake. They do not re-test the owner's contract.

The contract suite is written once, as a function generic over the trait
(or a macro), and run against both the real implementation and the fake.
A sketch with made-up names:

```rust
// In the owning crate, behind the `testing` feature.
pub async fn transport_contract<T: Transport>(make: impl Fn() -> T) {
    a_sent_frame_arrives_once(make()).await;
    a_closed_peer_reports_closed(make()).await;
}

// tests/transport_contract.rs: one file runs the suite on both.
#[tokio::test(start_paused = true)]
async fn the_fake_transport_meets_the_contract() {
    transport_contract(fake_transport).await;
}

#[tokio::test]
async fn the_quic_transport_meets_the_contract() {
    transport_contract(quic_loopback).await;
}
```

| Fake | Owning crate | State |
| --- | --- | --- |
| `MemTransport` | h7-wire | exists, feature `testing` |
| `fake_transport()` | h7-wire | exists, feature `testing`; `tests/transport_contract.rs` runs the transport contract over it and every real transport, `tests/conformance.rs` runs the link suite over it, pipe, ws and quic |
| `fake_log_store()` | h7-store | exists, feature `testing`; `tests/contract_log.rs` runs the log contract over it and the real `LogStore` |
| `fake_blob_store()` | h7-store | exists, feature `testing`; `tests/contract_blob.rs` runs the blob contract over it and the real `BlobStore` |
| `fake_backend()` | the backend contract crate | exists, feature `testing`; a scripted agent in process, checked by `tests/fake_contract.rs` |
| `fake_store()` | h7-kernel | exists, feature `testing`; the in-memory `ActorStore`, checked by `actor_store_contract!` |

For time, use tokio's paused clock. For files, use a temporary directory.

## Shared conventions

Every 0.6 crate follows these. A rule check in CI enforces most of them.

- **Heavy tests get `#[ignore = "nightly"]`.** They stay in the code and
  leave layer 1. The nightly job runs them. No other ignore reason is
  allowed. The one exception: when a whole file is heavy and marking each
  test is impractical, gate the file with
  `#![cfg(feature = "nightly")]` (or a
  `#![cfg_attr(not(feature = "nightly"), ...)]` form) and give the crate
  an empty `nightly = []` feature. The nightly job builds with
  `--features nightly` for those crates, so the file compiles and runs
  there and nowhere else. One crate differs: `h7-e2e` (`devtools/e2e`)
  marks its scenarios `#[ignore = "nightly"]` too, but the nightly runs
  with `--exclude h7-e2e` and the release job runs them (layer 3).
- **Property tests use a low case count in layer 1:**
  `Config::with_cases(cases(32))`. `cases(n)` reads `PROPTEST_CASES` when
  it is set, else returns `n`. The helper is `h7_test_support::cases`, in
  the dev-only test-support crate `h7-test-support` (`devtools/test-support`).
  Until it lands, and in h7-kernel, which takes no h7 dependency, inline it:

  ```rust
  fn cases(default: u32) -> u32 {
      std::env::var("PROPTEST_CASES")
          .ok()
          .and_then(|v| v.parse().ok())
          .unwrap_or(default)
  }
  ```

  Use it like this:

  ```rust
  proptest! {
      #![proptest_config(ProptestConfig::with_cases(cases(32)))]
      #[test]
      fn decode_inverts_encode(e in any_envelope()) { /* ... */ }
  }
  ```

- **No sleeps.** Use `#[tokio::test(start_paused = true)]`,
  `tokio::time::advance` or an explicit signal. Never
  `std::thread::sleep` or a real `tokio::time::sleep`.
- **No real network**, except loopback where the transport itself is the
  contract.
- **No real agent CLIs.** Use `fake_backend()`.
- **No snapshot files.** Assert the specific outcome.
- **No per-test timeouts or time budgets.** Run time is reported, never
  limited. A slow test is at the wrong layer.

## What never gets a test

| Never test | Instead |
| --- | --- |
| TUI layout, colours, exact copy, screen snapshots | look at it; screenshots in PRs |
| Multi-step flows through the whole app | a few release-layer scenarios |
| Generated code, types, trivial getters | the compiler |
| Third-party crates | pin the version |
| Config files and workflows | schema checks and linters |
| Agent or model behaviour | evals, a separate track |
| Performance by timing | count operations in layer 1; benches in layer 2 |

## Bug fixes

A fixed bug gets a test only when both are true:

1. It broke a rule that matters: permissions or isolation, lost or
   corrupted data, an API or error contract a caller relies on, or a
   core domain rule.
2. No test guards that rule yet.

Write the test for the rule, not for the reproducer. Most fixes need no
new test. Delete tests that only replay one old input, once the rule
they touched is guarded.

## How to run each layer

### Layer 1

Push and read `ci`:

```
gh pr checks N -R hkfe/h7 --watch
gh run view RUN -R hkfe/h7 --log-failed
```

People on their own machine may run `cargo test -p CRATE` for the
touched crates. Agents never build or run cargo locally and never use
the devbox: CI is their only gate.

### Layer 2, nightly

The nightly workflow runs:

```
PROPTEST_CASES=20000 cargo nextest run --workspace --exclude h7-e2e --run-ignored all --profile nightly
```

`--run-ignored all` runs the ignored tests and the normal ones together,
so the `#[ignore = "nightly"]` tests run, and the layer-1 property tests
run again at 20000 cases. Plain `cargo test` users get the same set with
`cargo test --workspace -- --include-ignored`; `-- --ignored` alone would
skip the layer-1 property tests. Crates with file-level `nightly` gates
are built with `--features nightly`. To start a run by
hand, trigger `nightly-tests.yml`:

```
gh workflow run nightly-tests.yml -R hkfe/h7
```

Fuzz triage is in [devtools/fuzz/README.md](../../devtools/fuzz/README.md).

### Layer 3, release

The release pull request runs the release checks: real binaries on
Linux, Windows and macOS, the `devtools/e2e` scenarios, the soaks, the
installers and client conformance. How releases work is in
[releasing.md](releasing.md).

## Regenerated files

Some committed files are written by tools, never by hand:
`server/services/schema/fields.lock` and `schema.json`, the `H7_BLESS`
fixtures (`server/kernel/tests/golden`, `server/wire/tests/golden`,
`server/services/gen/tests/golden`, the sample schema's `fields.lock`)
and `sdk/ts/src/gen`. Nobody regenerates them locally. Push the change,
then add the `regen` label to the pull request. The `regen` workflow
(`.github/workflows/regen.yml`) reruns the generators on the branch,
commits only those files back, removes the label and comments the
result; `ci` then reruns on the new commit. To start it by hand:

```
gh workflow run regen.yml -R hkfe/h7 --ref core-0.6 -f pr=N
```

## Reviewer checklist

- Each new test checks one behaviour of a contract and is named after it.
- It asserts outcomes, not which internal function ran.
- It lives in the crate that owns the behaviour, and no other crate
  tests the same thing.
- It has no sleeps, no real network beyond a loopback transport, no real
  agent CLI, no snapshot file and no timeout.
- Property tests use `cases(32)`; heavy tests carry `#[ignore = "nightly"]`.
- A fake is named `fake_<thing>()`, sits behind `testing` and runs the
  same contract suite as the real implementation.
- A bug-fix test guards a rule that matters, not one old input.
- Deleted or rewritten tests leave their rule guarded in layer 1 or
  nightly.
