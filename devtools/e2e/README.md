# h7-e2e: H7 0.6 release scenarios

Whole-app scenarios that wire the merged 0.6 crates together and drive
them with the fake CLIs in `devtools/fake-claude`. They run in the release
layer (layer 3) only; see `docs/contributing/testing.md` for the layers.

## Run it

    cargo build -p fake-claude && cargo test -p h7-e2e -- --ignored

This is the release job's command (`release-checks.yml`, job `e2e`, with
`--locked`), on Linux, Windows and macOS. Every test is
`#[ignore = "nightly"]`; without `--ignored` no scenario runs.

`H7_E2E_FAKE=<path>` picks another `fake-claude`; otherwise the debug or
release build in `CARGO_TARGET_DIR` (or `target/`) is used. A missing fake
fails the test with the command that builds it. Nothing is skipped.

## Which layer runs what

- **PR gate (layer 1)** runs contract tests with fakes, crate by crate, and
  should take minutes. A scenario is a whole-app, multi-step flow across
  many crates and real processes: that is release-layer work. The gate
  builds and lints every scenario file (`cargo clippy --workspace
  --all-targets`), so an API change that breaks one fails the PR, but it
  runs none of them: every test is `#[ignore = "nightly"]`.
- **Nightly (layer 2)** runs `-- --ignored` with `--exclude h7-e2e`. This
  crate is the one exception to "the nightly runs every
  `#[ignore = "nightly"]` test"; its ignored tests run at release. Keep the
  exclusion: it is how each layer runs each test once.
- **Release (layer 3)** runs them on release PRs. The release job's own
  time limit bounds a hang; no scenario has a time limit of its own.

## Rules for a scenario

- One file per scenario under `tests/`, each test `#[ignore = "nightly"]`.
- It drives real processes or real transports end to end. A rule that one
  crate owns is tested in that crate, not here.
- No per-test timeouts and no sleeps. Wait on explicit signals: a stdout
  line (`Proc::next_line`), the child's exit (`Proc::wait`, which also
  reads stderr to the end), a channel or a `Notify`.
- No skips: a scenario whose crates are not merged yet is not added yet
  (see "Not buildable yet").
- Interim scenarios wire crates together inside the test (an adapter in
  place of a recorder, a hand-wrapped Warden in place of the gate). Each
  one switches to driving the real `h7` binary once the serve command
  (Plan 11b Task 12) lands, and its in-test glue is deleted then.

The harness is `src/lib.rs`: `Home` (a throwaway `H7_HOME`, never the
owner's `~/.h7`), `fake_claude()`, `scenario()`, the address helpers
(`node`, `thread`, `agent`) and `Proc` (no console window on Windows,
killed on drop).

## Scenarios

Each scenario PR adds its row here.

| File | Scenario |
|---|---|
| `tests/record_reopen.rs` | A Codex turn (completed, failed, a spawned agent, a backend that dies) is parsed by `CodexParser`, written to the hash-chained log, and the reopened store has the same head. Interim adapter for the 6B recorder. |
| `tests/approval_warden.rs` | Codex command and patch approvals decided by the Jail take effect (run, written, declined); a vault secret reaches the agent's environment. Interim adapter for `WardenGate`. |

## Not buildable yet

Each waits for the crates named; add its file when they are on `core-0.6`.

| Scenario | Waits for |
|---|---|
| `claude-end-to-end` | the h7-backend-claude stream-json parser (Plan 6A Task 10) |
| `approval-warden-gate` | WardenGate in h7-warden (Plan 4 Task 12), the kernel gate (Plan 1B Task 10) and the statetree PromptBook (Plan 8 Task 6) |
| `subagents-as-threads` | mirrored subagents: Claude and Codex mirroring (Plan 6A Tasks 11 and 15), the backend runtime mirror (Plan 6B Task 5) and child threads (Plan 9 Task 15) |
| `actor-park-wake` | the kernel runtime's park and lazy wake (Plan 1B Tasks 5 and 6) |
| `gateway-reconnect` | the h7-wire link and handshake (Plan 3) and the gateway (Plan 8 Task 18) |
| `thread-system` | the thread system (Plan 9 Task 18) |
| `serve` | h7 serve (Plan 11b Task 12); every interim scenario then drives the real binary |
