# h7-e2e: H7 0.6 release scenarios

Whole-app scenarios that wire the merged 0.6 crates together and drive
them with the fake CLIs in `devtools/fake-claude`. They belong to the
release layer (layer 3) only; see `docs/contributing/testing.md` for the
layers.

- **PR gate (layer 1)** builds and lints this crate but runs none of its
  tests: every test is `#[ignore = "nightly"]`.
- **Nightly (layer 2)** skips it too: the nightly suite runs with
  `--exclude h7-e2e`. This crate is the one exception to "the nightly
  runs every `#[ignore = "nightly"]` test"; its ignored tests run at
  release.
- **Release (layer 3)**: the release-checks job builds the fake and runs
  every scenario on Linux, Windows and macOS.

The harness is `src/lib.rs`: `Home` (a throwaway `H7_HOME`, never the
owner's `~/.h7`), `fake_claude()`, `scenario()`, the address helpers and
`Proc`.

## Run it locally

    cargo build -p fake-claude
    cargo test -p h7-e2e -- --ignored

`H7_E2E_FAKE=<path>` picks another `fake-claude`; otherwise the debug or
release build in `CARGO_TARGET_DIR` (or `target/`) is used. A missing
fake fails the test with the command that builds it. Nothing is skipped.

## Rules for a scenario

- One file per scenario under `tests/`, each test `#[ignore = "nightly"]`.
- It drives real processes or real transports end to end. A rule one
  crate owns is tested in that crate, not here.
- No per-step timeouts and no sleeps: wait on the process's output, a
  channel or a `Notify`. The release job's time slice bounds a hang.
- No skips: a scenario whose crate is not merged yet is not added yet.

## Scenarios

Each scenario PR adds its row here.

| File | Scenario |
|---|---|
| `tests/record_reopen.rs` | A Codex turn (completed, failed, a spawned agent, a backend that dies) is parsed by `CodexParser`, written to the hash-chained log, and the reopened store has the same head. Interim adapter for the 6B recorder. |
| `tests/approval_warden.rs` | Codex command and patch approvals decided by the Jail take effect (run, written, declined); a vault secret reaches the agent's environment. Interim adapter for `WardenGate`. |
