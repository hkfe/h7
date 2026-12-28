---
name: h7-chaos
description: Make h7-server or a fake claude fail on purpose (full disk, a dead pipe, a panic, a kill mid-write, a claude that dies or garbles) and check H7 survives it. Use when writing a test for a crash, a lost write or a hang, or when a chaos test in CI fails.
---

# h7-chaos

## Rules

- A temp `H7_HOME`, never `~/.h7`. The test support (`server/h7-server/tests/support`) makes one per server.
- `fake-claude` only. Never run the real `claude`.
- Stop only processes you started, by pid (the test's `Child`, the pids in `fake-claude.pid`).
- One cargo build at a time, with `-j 2`. No console windows, no browsers.
- Faults exist only in a `testkit` build. Never ship one: `h7-server --version` says `+testkit`, and the release smoke test refuses it.

## Server faults (`H7_CHAOS`)

`server/h7-core/src/testkit.rs` documents them. Comma separated, `point=kind[:times]`:

- points: `kept.write`, `kept.rename` (the new `threads.json` is whole in its temp file, not yet renamed), `home.write`, `log.write`, `request.panic`, `conn.write`;
- kinds: `enospc`, `epipe`, `panic`, `pause` (writes `<home>/chaos.<point>.reached`, waits for `chaos.<point>.go`);
- `times`: `n` (the first n calls), `a-b` (calls a to b, from 1), none (every call). Call 1 of `kept.write` is the start's epoch write.

Also `H7_TEST_CLOCK` (ms since the epoch) and `H7_TEST_SEED` (plugins' `math.random`, `os.time`).

```
cargo nextest run --locked --profile testkit -p h7-core -p h7-server --features h7-server/testkit -j 2
```

The `testkit` profile runs the `testkit`, `crash` and `chaos_*` test binaries (CI runs them in its integration tier: its test build has the feature). In a test: `Server::start_with(&[("H7_CHAOS", "kept.write=enospc:2-2")])`, then `server.clear_env(); server.restart()` for a start without faults. `tests/support/chaos.rs` has `home_is_sound` (after a start or a stop) and `file_is_whole` (while a write may be under way).

## A claude that misbehaves

`fake-claude.chaos.json` in the chat folder (documented at the top of `devtools/fake-claude/src/main.rs`): `line_delay_ms`, `truncate_line`, `garbage_after_lines`, `pause_after_lines` (`fake-claude.reached` / `fake-claude.go`, both removed after), `abort_after_lines`, `exit_after_lines`, `code` (0 to 255). Lines count from 1, the `init` line included. Examples: `server/h7-server/tests/chaos_process.rs`.

## When a chaos test fails

- A pause that never comes: the fault point was not reached; count the calls (which write is which).
- A timeout in `events_until`: the turn waits for something (an approval a new claude asks again, say).
- Temporary files left: a write was under way; check with `file_is_whole` mid-run and `home_is_sound` only after a start or a stop.

Write the failing chaos test first, show it fails for the reported reason, then fix the code.
For 0.6 crates, follow the bug-fix rule in docs/contributing/testing.md: a test only when the bug broke a rule that matters and nothing guards it, written for the rule, not the reproducer.
