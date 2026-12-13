# H7

A terminal app for working with Claude Code. It drives the real `claude`
CLI, so Claude Code's config, sessions, slash commands and skills just
apply. See `docs/superpowers/specs/2026-12-13-h7-iteration-02-design.md`.

Iteration 02 is being built on the `preview-iteration02` branch.

## Build and check

Needs Rust 1.95 or newer and, to use it, Claude Code (`claude`) on the
`PATH`.

```
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Tests never run the real `claude`: they use `fake-claude`, which replays
the recorded output in `crates/h7-claude/tests/fixtures`. Run the tests
with `--workspace` so that binary is built.
