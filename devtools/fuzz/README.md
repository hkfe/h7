# Fuzzing H7

The nightly-only tests in [h7-fuzz-targets](../h7-fuzz-targets/tests)
write the seeds from the owners' fixtures. A fuzz run needs nightly Rust
and [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz).

From the repo root, replace `<target>` in both places with `claude_lines`,
`lenient_json` or one of the h7-backend-contract
targets: `contract_lines`, `contract_lenient`, `contract_rpc`,
`contract_event_json`, `contract_agents` and `contract_parser`; or a
0.6 backend line parser: `codex_lines`, `acp_lines` and `claude06_lines`
(Claude Code's stream-json; `claude_lines` is the 0.5 parser). The [`--fuzz-dir` option](https://github.com/rust-fuzz/cargo-fuzz/blob/main/src/options/run.rs)
points at the separate workspace under `devtools/`.

```
cargo test -p h7-fuzz-targets --tests -- --ignored
cargo +nightly fuzz run <target> devtools/fuzz/seeds/<target> devtools/fuzz/regressions/<target> --fuzz-dir devtools/fuzz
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
Their seeds (`tests/seeds_backends.rs`) are `#[ignore = "nightly"]`,
so a plain `cargo test` skips them; the nightly fuzz job writes them
with the `--tests -- --ignored` command above before it fuzzes. The
layer-1 guard for these stream rules is the Backend contract suite run
by each backend; until that lands, `tests/parse.rs` in codex re-chunks
only `turn.jsonl` and ACP does not re-chunk, so the nightly fuzz job
is the only full guard.

The `trace_*` targets (`trace_tree_root`, `trace_cause_spans`,
`trace_rotating_log`, `trace_rotating_log_faults`) include
`server/trace/tests/props/mod.rs`, whose properties h7-trace's
`fuzz_props` tests also run; that test replays
`regressions/trace_*/`:

```
cargo test -p h7-trace --test it fuzz_props::
cargo +nightly fuzz run trace_cause_spans --fuzz-dir devtools/fuzz
```

Triage a crash privately. Keep the original input in the ignored
`artifacts/<target>/` folder. For a security issue, follow
[.github/SECURITY.md](../../.github/SECURITY.md). Minimize the input, remove any private
data and commit the reproducer in `regressions/<target>/` with its fix.
The fuzz run reads `regressions/<target>/` as part of its corpus, so the
nightly replays every reproducer each time it fuzzes that target, and a
local run like the one above does too. The rule the crash broke gets its
test in the crate that owns it, not a replay of the input.

## Nightly

The fuzz suite of `.github/workflows/nightly-tests.yml` (layer 2, see
docs/contributing/releasing.md, "Nightly (layer 2)") fuzzes 6 targets a night for 15
minutes each. `.github/scripts/nightly_plan.py` takes the targets from
the `[[bin]]` list in `Cargo.toml` here and moves the window 6 places a
night (counted from 2026-01-01), so a new target joins the rotation with
no workflow change, and each comes round every few nights. A manual run
(*Actions -> Nightly tests -> Run workflow*) can name targets with
`fuzz`.

Each target's job first runs the seed tests, then fuzzes with three
folders: its corpus from earlier nights (kept in the Actions cache and
minimized on Sundays), its seeds and its `regressions/<target>/`. The
fuzzer's output never reaches the log: a crashing input and that output
are the run's `fuzz-crash-<target>` artifact for 14 days, longer than a
full rotation (anyone who can read the repository can download it).
Download it, triage it as above, and never paste it into an issue.

A red target on the default branch or on `core-0.6` opens or updates
the issue "Nightly red: fuzz <target>" (labels `nightly` and
`nightly:fuzz`). Only the next green run of that same target closes it:
the other targets' green nights do not. An open `nightly` issue blocks
the next release.

## Kernel targets

The `kernel_*` targets fuzz every h7-kernel decoder, parser and
validator: `kernel_envelope_proto`, `kernel_log_entry_proto`,
`kernel_envelope_json`, `kernel_log_entry_json`, `kernel_address_text`,
`kernel_pattern_text`, `kernel_workspace_text`, `kernel_id_text` and
`kernel_msgid_gen`. Their checks live in
[server/kernel/fuzz/checks.rs](../../server/kernel/fuzz/checks.rs). The
kernel's `tests/hostile_input_props.rs` runs the same checks under
proptest: a few cases in the PR gate, many in the nightly. Fuzzing itself
is nightly only. The ignored tests in
[h7-fuzz-targets/tests/seeds_kernel.rs](../h7-fuzz-targets/tests/seeds_kernel.rs)
write a seed corpus for each target to `seeds/kernel_<name>/`:

```
cargo test -p h7-fuzz-targets --test it seeds_kernel:: -- --ignored
cargo +nightly fuzz run kernel_<name> devtools/fuzz/seeds/kernel_<name> --fuzz-dir devtools/fuzz
```

A kernel crash reproducer goes in `regressions/kernel_<name>/`, which
the fuzz job replays; the fix gets a test only for the rule it broke.

## Wire targets

The `wire_*` targets fuzz what h7-wire adds on top of the kernel's
decoders: `wire_frame_codec` and `wire_frame_read` (framing against a
prost reference), `wire_codec` and `wire_codec_struct` (the codec's error
mapping, frame limits and control envelopes), and `wire_dump` and
`wire_undump` (the `h7 wire dump` streams). Their checks live in
[server/wire/fuzz/](../../server/wire/fuzz/). h7-wire's
`tests/fuzz_frame_props.rs` and `tests/fuzz_codec_props.rs` run the same
checks under proptest: a few cases in the PR gate, many in the nightly.
The ignored tests in
[h7-fuzz-targets/tests/seeds_wire.rs](../h7-fuzz-targets/tests/seeds_wire.rs)
write a seed corpus for each target to `seeds/wire_<name>/`:

```
cargo test -p h7-fuzz-targets --test it seeds_wire:: -- --ignored
cargo +nightly fuzz run wire_<name> devtools/fuzz/seeds/wire_<name> --fuzz-dir devtools/fuzz
```

## h7-services-gen

`services_gen_grammar` (field types, rates, error-message placeholders),
`services_gen_schema` (one schema file as TOML through lower, validate,
lock and every emitter: a schema that validates must generate) and
`services_gen_lock` (`fields.lock` text) include
`server/services/gen/fuzz/checks.rs`. h7-services-gen's
`tests/gen_props.rs` includes the same file and runs every check at a
low case count on each PR (the whole-pipeline properties on generated
schemas run only at night). `tests/seeds_services_gen.rs` writes the
seeds from the sample schema, its `fields.lock` and a few grammar
strings:

```
cargo test -p h7-fuzz-targets --test it seeds_services_gen:: -- --ignored
cargo +nightly fuzz run services_gen_schema devtools/fuzz/seeds/services_gen_schema --fuzz-dir devtools/fuzz
```

The nightly fuzz rotation picks the three targets up from the `[[bin]]`
list like any other. For a crash, fix the bug and add a test for the
rule it broke (a row in `tests/validate.rs`, `tests/ir.rs` or
`tests/lock.rs`), not a replay of the crashing input.
