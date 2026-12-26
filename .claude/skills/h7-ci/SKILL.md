---
name: h7-ci
description: Read why an H7 CI job failed from the evidence it keeps (server logs, crash records, tap traces, fake-claude logs), and reproduce it. Use when a rust, qa or e2e job is red on a pull request, when the owner asks why CI failed, or before re-running a job.
---

# h7-ci

## Rules

- CI is the test runner: do not run cargo builds or tests locally to find out why a job failed. Read what the job kept.
- Never re-run a job blind: say what failed first. A test that passes on a retry is flaky, and the report job lists it.
- Never use the admin bypass to merge past a red `ci` check.
- Commits and pull requests end with the h7-agent co-author line and no
  other attribution (AGENTS.md).

## Where the evidence is

| Job | Summary | Artifact |
|---|---|---|
| rust | "Evidence of N failed test(s)" in the job summary | `evidence-rust-<os>` (7 days) |
| qa | "qa: failed scenarios" in the job summary | `qa-<os>`: `results.jsonl` and each failed scenario's folder (`--keep`) |
| any | "Flaky tests and timing" | `junit-*` |

A failed server test keeps `$H7_ARTIFACTS/rust/<test>-<pid>/`:
- `server.log*`, `threads.json`, `config.toml`;
- `crash-*.json` (a panic, or a server that ended without a clean stop);
- `trace-server-<pid>.jsonl`: every tap record the server made (`H7_TRACE_DIR`). Each line is a request a client sent (`wire_in`), a message the server queued (`wire_out`), a client coming or going (`life`), or a log line (`log`);
- `fake-claude-<folder>.log`: the arguments and stdin lines fake-claude got.

## Read it

```
gh run view <run> --repo hkfe/h7 --log-failed        the failing test and its panic
gh run download <run> --repo hkfe/h7 -n evidence-rust-windows-latest -D %TEMP%\h7-evidence
h7-server debug view %TEMP%\h7-evidence\rust\<test>\trace-server-<pid>.jsonl --kind wire
h7-server debug stats %TEMP%\h7-evidence\rust\<test>\trace-server-<pid>.jsonl
h7-server debug chrome %TEMP%\h7-evidence\rust\<test>\trace-server-<pid>.jsonl --out %TEMP%\trace.json
```

(Any built `h7-server` works for `debug view`, `debug stats` and `debug chrome`: they read the file and need no server. The chrome trace opens in ui.perfetto.dev.)

- **A timeout** ("no message from the server in time"): look in the trace for the last `wire_out` to that connection and in `server.log` for what the server was doing. `debug stats` lists requests with no reply.
- **A panic in the server:** read `crash-*.json` first.
- **A wrong reply:** find the request in the trace (`--type <type>`) and read the reply just after it on the same connection.

## Reproduce

Write the failing case as an h7-qa scenario when you can (the `h7-qa` skill), and push it so CI runs it. The scenario commit goes first, then the fix.
For 0.6 crates, follow the bug-fix rule in docs/contributing/testing.md: a test only when the bug broke a rule that matters and nothing guards it, written for the rule, not the reproducer.
