# Fuzzing h7-services-gen

cargo-fuzz targets for the schema generator, in their own workspace like
`devtools/fuzz`. Only a fuzz run needs nightly Rust and
[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz). The same checks run
on every `cargo test` as property tests in `../tests/fuzz.rs`
(`PROPTEST_CASES` sets their depth).

- `grammar`: field types, rates and error-message placeholders.
- `schema`: one schema file as TOML text through lower, validate, lock and
  every emitter; a schema that validates must generate.
- `lock`: `fields.lock` text: parse, write back, check.

From the repo root, with the sample schema as seeds for `schema`:

```
mkdir -p /tmp/seeds && cp server/services/gen/tests/fixtures/sample/sample.toml /tmp/seeds/
cargo +nightly fuzz run schema /tmp/seeds --fuzz-dir server/services/gen/fuzz --target x86_64-unknown-linux-gnu
```

Minimize a crash with `cargo +nightly fuzz tmin` and commit it as a
regression test in `../tests/fuzz.rs` with its fix.
