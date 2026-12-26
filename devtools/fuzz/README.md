# Fuzzing H7

The workspace tests in [h7-fuzz-targets](../h7-fuzz-targets) write the
seeds and replay saved regressions. Only a local fuzz run needs nightly
Rust and [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz).

From the repo root, replace `<target>` in both places with `claude_lines`,
`lenient_json`, `rules`, `scrub` or one of the h7-backend-contract
targets: `contract_lines`, `contract_lenient`, `contract_rpc`,
`contract_event_json`, `contract_agents` and `contract_parser`. The [`--fuzz-dir` option](https://github.com/rust-fuzz/cargo-fuzz/blob/main/src/options/run.rs)
points at the separate workspace under `devtools/`.

```
cargo test -p h7-fuzz-targets --test seeds
cargo +nightly fuzz run <target> devtools/fuzz/seeds/<target> --fuzz-dir devtools/fuzz
```

A prebuilt cargo-fuzz (for example from `taiki-e/install-action`) is a
musl binary and builds for musl by default, where the sanitizer cannot
link: add `--target x86_64-unknown-linux-gnu`, as the nightly does.

The `trace_*` targets (`trace_tree_root`, `trace_cause_spans`,
`trace_rotating_log`, `trace_rotating_log_faults`) include
`server/trace/tests/props/mod.rs`, whose properties h7-trace's
`fuzz_props` tests also run; that test replays
`regressions/trace_*/`:

```
cargo test -p h7-trace --test fuzz_props
cargo +nightly fuzz run trace_cause_spans --fuzz-dir devtools/fuzz
```

Triage a crash privately. Keep the original input in the ignored
`artifacts/<target>/` folder. For a security issue, follow
[SECURITY.md](../../SECURITY.md). Minimize the input, remove any private
data and commit the reproducer in `regressions/<target>/` with its fix.
Run `cargo test -p h7-fuzz-targets --test regressions` to replay it.

## Nightly

`.github/workflows/quality-nightly.yml` fuzzes each target for ten
minutes every night (not again on a commit whose last run was green,
except on Sundays), keeping its corpus in the Actions cache and
minimizing it on Sundays, and runs the property tests (`*_props` test
binaries) with `PROPTEST_CASES=50000` (3000 for h7-lua's `api_props`,
whose cases each build a sandbox). The fuzzer's output never reaches
the log: a crashing input and that output are the run's
`fuzz-crash-<target>` artifact for three days (anyone who can read the
repository can download it). Download it, triage it as above, and never
paste it into an issue. A red night on the default branch opens or
updates the issue "Nightly quality broken" (label `nightly`); a night
where the fuzzers and the property tests all ran green closes it.

## Wire handshake targets

`wire_handshake_msg` decodes `HandshakeMsg` bytes and checks
`pick_version` and `check_features` against an oracle;
`wire_handshake_accept` and `wire_handshake_dial` run `accept_handshake`
and `dial_handshake` against a peer that plays a script decoded from the
input (mutated hellos and welcomes, garbage and valid proofs, refusals,
extra envelopes, sleeps, close) on a paused-time runtime. Their checks
live in [server/wire/fuzz/handshake.rs](../../server/wire/fuzz/handshake.rs),
which h7-wire's `tests/fuzz_handshake_props.rs` also runs under proptest;
that test replays `regressions/wire_handshake_<name>/` and the minimized
corpora in `server/wire/fuzz/corpus/`, and writes the seeds:

```
cargo test -p h7-wire --test fuzz_handshake_props -- --ignored write_fuzz_seeds
cargo +nightly fuzz run wire_handshake_<name> server/wire/fuzz/corpus/wire_handshake_<name> devtools/fuzz/seeds/wire_handshake_<name> --fuzz-dir devtools/fuzz
```

They are not in the nightly matrix yet.
