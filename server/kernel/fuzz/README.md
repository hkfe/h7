# Fuzzing h7-kernel

Every kernel decoder, parser and validator has a check in
[checks.rs](checks.rs): the protobuf `Envelope` and `LogEntry` decoders
(with `verify_chain`), their canonical JSON readers, `Address`,
`AddrPattern` (absolute and short forms, `matches` against a reference
glob, and "refused as unmatchable" exactly when no address can match),
`WorkspaceRef`, `MsgId`, `Hash`, `Kind` names and the `MsgIdGen` clock.
A check must never panic, and asserts round trips and canonical text
forms on whatever the decoder accepts.

The same checks run two ways:

- `tests/fuzz_props.rs`, a proptest binary in the normal test run (random
  bytes, mutated valid encodings and grammar-shaped text). It also
  replays every reproducer in `regressions/<target>/`.
- The cargo-fuzz targets here, one per check. This is its own workspace,
  outside the main one, and needs nightly Rust and cargo-fuzz.

From `server/kernel`:

```
cargo test -p h7-kernel --test fuzz_props -- --ignored write_fuzz_seeds
cargo +nightly fuzz run <target> fuzz/corpus/<target> fuzz/seeds/<target> -- -max_total_time=1200
```

Targets: `envelope_proto`, `log_entry_proto`, `envelope_json`,
`log_entry_json`, `address_text`, `pattern_text`, `workspace_text`,
`id_text`, `msgid_gen`. A prebuilt (musl) cargo-fuzz needs
`--target x86_64-unknown-linux-gnu`.

For a crash, minimize it (`cargo +nightly fuzz tmin <target> <input>`),
fix the bug, and commit the minimized input in `regressions/<target>/`
with the fix. `corpus/`, `seeds/` and `artifacts/` stay out of git.
