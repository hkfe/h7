# How we would like patches made

## Size and scope of a fix
- As narrow as possible: change only what the bug needs. No refactoring, renames or moved files.
- Keep the existing file layout and module boundaries. Do not add a dependency unless there is no other way; devtools/scripts/check-deps.py enforces the crate dependency rules.
- If a fix weakens a check elsewhere, it is wrong. A plugin must never gain a way to turn a request into Allow.

## Code style
- Rust: format with cargo fmt (rustfmt defaults). It must pass cargo clippy --workspace --all-targets -- -D warnings with the pinned toolchain.
- No unwrap() or expect() in new non-test code; the workspace warns on both. Return or log an error instead.
- Few comments: only where the code is not obvious, in plain English, saying why.
- TypeScript in clients/tui must pass tsc --noEmit. Python in tools/ uses the standard library only.

## Tests
- Every fix adds a regression test that fails before the fix and passes after it.
- Put it next to the code's existing tests: a #[cfg(test)] module in the same file for unit tests, or the crate's tests/ folder for integration tests.
- Tests use fake-claude and a temporary H7_HOME and H7_LOCK_DIR. Never the real claude CLI, the network, or ~/.h7.
- Run cargo test for the crate you changed (and cargo test --workspace if the change crosses crates).

## Branch and commit message
- Against the staging branch.
- Subject line in the form "Area: what changed", for example "Gate: a hook that overruns counts as Ask".
