# Fuzzing H7

The workspace tests in [h7-fuzz-targets](../h7-fuzz-targets) write the
seeds and replay saved regressions. Only a local fuzz run needs nightly
Rust and [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz).

From the repo root, replace `<target>` in both places with `claude_lines`,
`lenient_json`, `rules`, `scrub` or one of the h7-backend-contract
targets: `contract_lines`, `contract_lenient`, `contract_rpc`,
`contract_event_json`, `contract_agents` and `contract_parser`; or a
0.6 backend line parser: `codex_lines` and `acp_lines`. The [`--fuzz-dir` option](https://github.com/rust-fuzz/cargo-fuzz/blob/main/src/options/run.rs)
points at the separate workspace under `devtools/`.

```
cargo test -p h7-fuzz-targets --test seeds
cargo test -p h7-fuzz-targets --test seeds_backends -- --include-ignored
cargo +nightly fuzz run <target> devtools/fuzz/seeds/<target> --fuzz-dir devtools/fuzz
```

A prebuilt cargo-fuzz (for example from `taiki-e/install-action`) is a
musl binary and builds for musl by default, where the sanitizer cannot
link: add `--target x86_64-unknown-linux-gnu`, as the nightly does.

The backend targets read three header bytes before the stream: how to
split it (whole, fixed pieces, single bytes, around newlines, random
pieces), the piece size or seed, and the setup (line limit, an
oversized first line, parser options). Each checks that the events do
not depend on the split, that turns start and end in pairs, that
subagent events follow their spawn, that every warning or error has a
`h7_backend_contract::codes` code and that each bad or oversized line
gives exactly one `h7/backend_bad_line` warning.
Their seeds (`tests/seeds_backends.rs`) are `#[ignore = "nightly"]`:
the backends' own tests cover the same streams in the PR gate, so only
the nightly fuzz job, or a local run with `--include-ignored`, writes
them.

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

## h7-services-gen

`services_gen_grammar` (field types, rates, error-message placeholders),
`services_gen_schema` (one schema file as TOML through lower, validate,
lock and every emitter: a schema that validates must generate) and
`services_gen_lock` (`fields.lock` text) call the generator directly and
have no seeds in h7-fuzz-targets. Seed `services_gen_schema` with the
sample schema:

```
mkdir -p /tmp/sg && cp server/services/gen/tests/fixtures/sample/*.toml /tmp/sg/
cargo +nightly fuzz run services_gen_schema /tmp/sg --fuzz-dir devtools/fuzz
```

The same checks run as property tests in
`server/services/gen/tests/gen_props.rs` (a few cases on every PR, the
pipeline oracle only at night). These three targets are not in the
`quality-nightly.yml` fuzz matrix yet; add them there to fuzz them every
night. For a crash, fix the bug and add a test for the rule it broke
(a row in `tests/validate.rs`, `tests/ir.rs` or `tests/lock.rs`), not a
replay of the crashing input.
