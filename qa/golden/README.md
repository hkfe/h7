# Golden captures

What v1 shows for a few scenarios, kept so a refactor (the canonical
ToolView, the view tree, the hub split, each plugin port) can be checked
against it. See spec §22.2 of the 0.5.0 design.

```
cargo build --locked -p h7-server -p fake-claude -p h7-qa -j 2
target/debug/h7-qa golden qa/golden            # capture again, write v1/
target/debug/h7-qa golden qa/golden --check    # compare, write nothing
```

- `scenarios/<area>/<name>.toml` are `h7-qa` scenarios (see
  `devtools/h7-qa/README.md`); fixtures they name sit next to them.
  A capture must be the same on every OS: a fixture's paths are
  relative (`write-allow.jsonl` is `approval_allow.jsonl` with
  `probe.txt` for its Windows path).
- `v1/<area>/<name>.jsonl` is what each client got, client by client:
  its events and transcripts in order, each thread's last
  `session_updated`, then the UI pieces (notices and actions in order,
  and the last piece of each plugin file and thread).
- `v1/<area>/<name>.txt` renders the same lines as text, one per event.

Paths become `$WORK`, `$HOME7` and `$TEMP`, UUIDs `<id N>`, UI ids
`<ui N>`, and clock and duration numbers (`*_ms`, `*_at`) 0. What only
timing decides is left out: `sessions_changed` and `chats_changed`, a
snapshot's `busy` and `rev`, and the states a plugin shows on its way to
its last one.

The CI `qa` job runs `--check` on every OS. When a capture changes on
purpose, capture again, commit `v1/`, and say why in the PR; once `v2`
replays these, intended differences go in `DIFFERENCES.md`.

| Area | Scenario | Shows |
|---|---|---|
| transcript | `text` | a plain turn |
| transcript | `tool-kinds` | one call of each tool kind (hand-built fixture) |
| agents | `subagents` | todos and a subagent batch with an approval |
| approvals | `allowed`, `denied` | an approval answered allow or deny |
| approvals | `narrowed` | the approvals plugin's deny list refuses a call |
| chats | `reopened` | a stored chat's transcript, then a turn |
| chats | `fork` | `/fork` on a stored chat, the new thread opened |

Not captured yet: two windows on two repositories (a scenario cannot
make git repositories in `$WORK`) and idle into the saver (five idle
minutes, drawn by the TUI).
