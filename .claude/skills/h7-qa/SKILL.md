---
name: h7-qa
description: Run H7's scripted QA (h7-qa) against a real h7-server, read a failure, and add a scenario. Use when checking a server or protocol change end to end, when the qa CI job fails, or when a bug needs a regression scenario before its fix.
---

# h7-qa

## Rules

- A temp `H7_HOME` and `H7_LOCK_DIR`, never `~/.h7`. h7-qa makes its own
  for every scenario; never point it, or a server, at the owner's home.
- `fake-claude` only. Never run the real `claude`.
- Stop only processes you started, by pid. h7-qa stops its own servers.
- One cargo build at a time, with `-j 2`, and no `bun` while it runs.
- No console windows and no browsers.
- Commits and pull requests end with the h7-agent co-author line and no
  other attribution (AGENTS.md).

## Run

```
cargo build --locked -p h7-server -p fake-claude -p h7-qa -j 2
target/debug/h7-qa run protocol/conformance qa/scenarios/smoke --json
```

Narrow it with `--filter TEXT` (scenario names containing TEXT); keep a
failed scenario's temp folder with `--keep` (its path is printed). CI
runs the same in the `qa` job on Windows, Linux and macOS and uploads
`results.jsonl` as the `qa-<os>` artifact.

## Read a failure

Each `--json` line is one scenario. For a failure, quote:

- `failure.step`: the step number (1-based; 0 is the `assert.never` check);
- `failure.why`: what went wrong;
- `failure.expected`: what the step waited for;
- `failure.got_last`: the last messages that client got;
- `failure.log_last`: the end of `server.log`.

Decide from those whether the server, the scenario or the timing is
wrong before changing anything.

## Add a scenario

Format: `devtools/h7-qa/README.md`. Protocol behaviour goes in
`protocol/conformance/`, user flows in `qa/scenarios/smoke/`, stored
chats and fake-claude scripts in `qa/fixtures/`.

For a bug: write the scenario first, show it fail for the reported
reason, commit it, then fix the code so it passes.
For 0.6 crates, follow the bug-fix rule in docs/contributing/testing.md: a test only when the bug broke a rule that matters and nothing guards it, written for the rule, not the reproducer.

From a recording: `h7 debug --conn N --out trace.jsonl` while the bug
happens, then `h7-qa record trace.jsonl --conn N --name my-bug`. It
writes `qa/private/my-bug.toml` (never committed): the client's requests
again, with `$WORK` for its folder, `$s1` for the threads it opened, the
same error codes and a wait for each turn that ended. It refuses a
recording that lost records, was `--redact`ed or has a request without
its reply. Read it, cut what a person typed down to what the bug needs,
then move it with `--reviewed --out qa/scenarios/regressions/my-bug.toml`
or by hand. Ids from events (approvals, questions) and Claude's replies
are not recorded yet: add those steps by hand.
