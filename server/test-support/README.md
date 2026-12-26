# h7-test-support

Dev-only helpers for H7 0.6 tests. Add it under `[dev-dependencies]` only:

```toml
[dev-dependencies]
h7-test-support = { workspace = true, features = ["proptest", "tokio"] }
```

Use these instead of writing your own:

| Instead of | Use |
|---|---|
| `ProptestConfig::with_cases(512)` or a bare `proptest!` (256 cases) | `h7_test_support::prop::config(32)` (feature `proptest`), or `with_cases(h7_test_support::cases(32))` |
| `std::thread::sleep`, a real `tokio::time::sleep`, poll-until loops | `#[tokio::test(start_paused = true)]` with `clock::advance(d)` and `clock::settle()` (feature `tokio`) |
| a runtime built by hand in a sync test | `clock::paused_runtime().block_on(...)` |
| `tempfile::tempdir()`, a folder under the repo, `~/.h7` | `temp::temp_dir()`, `temp::temp_home()` |

- `cases(n)` returns `PROPTEST_CASES` when it is a positive integer, else `n`. Layer 1 passes 32; the nightly job sets `PROPTEST_CASES=20000`, so do not hard-code counts.
- `prop::config(n)` also turns off failure persistence. Its seed is fixed in layer 1 (same inputs on every machine) and random once `PROPTEST_CASES` is set, so each nightly run explores new inputs. `PROPTEST_RNG_SEED` always wins: set it to replay a run.
- `temp_home()` never sets `H7_HOME`: pass its `path()` to the code under test.

This crate holds helpers, never fakes. A fake (`fake_<thing>()`) lives in the crate that owns the boundary, behind its `testing` feature.

`h7-kernel` cannot depend on it (its layering test forbids h7 dependencies) and inlines `cases()`.

The rules: `docs/contributing/testing.md`.
