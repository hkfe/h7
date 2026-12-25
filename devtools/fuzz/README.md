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

## Wire targets

The `wire_*` targets fuzz what h7-wire adds on top of the kernel's
envelope decoder: `wire_codec` (raw bytes into `codec::decode`: coded
errors, stable re-encoding), `wire_codec_struct` (arbitrary envelopes up
to 16 MiB tokens and payloads: round trip, `FrameCodec` refusing frames
over the limit without writing, `Debug` hiding tokens, `ack_for`,
`busy_for` and `busy_retry_after`), `wire_dump` (frame streams with a bad
frame and junk after valid ones) and `wire_undump` (text with a BOM, CRLF,
blank lines and invalid UTF-8). Their checks live in
[server/wire/fuzz/codec.rs](../../server/wire/fuzz/codec.rs), which
h7-wire's `tests/fuzz_codec_props.rs` also runs under proptest; that test
replays `regressions/wire_<name>/` and the minimized corpora committed in
`server/wire/fuzz/corpus/wire_<name>/`, and writes the seeds:

```
cargo test -p h7-wire --test fuzz_codec_props -- --ignored write_fuzz_seeds
cargo +nightly fuzz run wire_<name> devtools/fuzz/corpus/wire_<name> server/wire/fuzz/corpus/wire_<name> devtools/fuzz/seeds/wire_<name> --fuzz-dir devtools/fuzz -- -rss_limit_mb=2048
```

They are not in the nightly matrix yet.
