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

The same checks run on every `cargo test` as property tests in
`server/services/gen/tests/fuzz.rs`. Commit a crash there as a
regression test with its fix.
