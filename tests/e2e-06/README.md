# h7-e2e: H7 0.6 end-to-end tests

Tests that wire the merged 0.6 crates together and drive them with the
fake CLIs in `devtools/fake-claude`. The harness is `src/lib.rs`
(`Home`, `fake_claude`, `scenario`, `Proc`, `skip`, `require!`, `PENDING`).

## Run

    cargo build -p fake-claude
    cargo test -p h7-e2e -- --nocapture

`H7_E2E_FAKE=<path>` picks another `fake-claude`; otherwise the debug or
release build in `CARGO_TARGET_DIR` (or `target/`) is used.

## Skips

A test that cannot run (no `fake-claude` build, a crate not merged yet)
does not fail: it prints `E2E-SKIP <scenario>: <reason>` to stderr and
appends the line to `<target>/e2e-skips.log`. Read that file after a run
to see what was not covered; delete it to start fresh.

## Moving a scenario out of PENDING

1. Wait until the crates in its `PENDING` reason are on `core-0.6`.
2. Add `tests/<scenario>.rs` (and `tests/fixtures/<scenario>/` if it needs
   data); start each test with `require!` for the binaries it runs.
3. Remove its entry from `PENDING` in `src/lib.rs` in the same PR.
4. Run it 20 times on the devbox to show it is not flaky.
