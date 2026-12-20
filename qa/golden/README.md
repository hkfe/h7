# Golden captures

What v1 shows for a few scenarios, kept so a refactor (the canonical
ToolView, the view tree, the hub split, each plugin port) can be checked
against it. See spec §22.2 of the 0.5.0 design.

```
cargo build --locked -p h7-server -p fake-claude -p h7-qa -j 2 --features h7-server/testkit
target/debug/h7-qa golden qa/golden                       # capture again, write v1/
target/debug/h7-qa golden qa/golden --check --repeat 2    # compare, write nothing
target/debug/h7-qa golden qa/golden --check --out kept    # ... and keep what it captured
cd clients/tui
H7_SERVER=../../target/debug/h7-server bun snap/golden.ts --update            # the TUI's render
H7_SERVER=../../target/debug/h7-server bun snap/golden.ts --repeat 2          # compare it (--out DIR keeps the frames)
```

- `scenarios/<area>/<name>.toml` (one folder deep, where the TUI's
  scenes look) are `h7-qa` scenarios (see
  `devtools/h7-qa/README.md`); fixtures they name sit next to them.
  A capture must be the same on every OS: a fixture's paths are
  relative (`write-allow.jsonl` is `approval_allow.jsonl` with
  `probe.txt` for its Windows path; `write-refused.jsonl` is
  `write-deny.jsonl` with the approvals plugin's refusal as the result).
- Each scenario waits for what it captures (a turn's end, the title that
  comes after it) with `expect` steps, not with time. A scenario whose
  plugins read the clock sets `H7_TEST_CLOCK` in `[env]`, and one whose
  plugins draw random numbers `H7_TEST_SEED`; only a `testkit` server
  reads them (h7-qa refuses any other). v1 seeds the one Lua VM all
  plugins share; a v2 that seeds each plugin on its own draws other
  numbers, so the saver's screen is an expected `DIFFERENCES.md` entry.
- Both sides start the same: the scenario's config with
  `motion.reduced` on (unless it says), its `[env]` (the TUI's render
  needs a `testkit` server too), and its clients as the scene's windows:
  every client says hello as the TUI does (kind `tui`, the TUI's
  capabilities, so no request lanes; h7-qa refuses another kind, an old
  protocol or `no_hello`), a scenario that opens a stored chat is a
  scene whose first window opens it (`chat`), and a `ui.key` says the
  scene's size. Each scenario has its scene and each scene its scenario
  (`clients/tui/test/golden.test.ts`).
- `v1/<area>/<name>.jsonl` is what each client got, client by client
  and step by step: before each step that sends, the capture waits for
  every client to be quiet for one 300 ms window they share, and for
  each client's thread list to catch up with every thread it heard of,
  left (by opening another or `session.detach`) or saw closed
  (`sessions_changed` comes on its own, after the change; a capture that
  is not quiet in 10 s fails), and what came before that step is
  the steps' before it. A step with `together = true` is sent right
  after the one before, with no wait (as the TUI's No sends its deny and
  an interrupt at once), and belongs to it. Within a step: its events,
  transcripts (a paged transcript put together) and the UI pieces that
  do not last (notices, actions, screens; a `ui.load` reply's too) in
  the order they came, each thread's `session_updated` only where its
  last one came; then the last state of each piece that lasts, by thread
  and where the server keeps it (a status segment by slot and key, a
  panel by key, a label by target), in the order the TUI shows them (the
  order each first came; one cleared and shown again goes last; a
  thread's status segments by key, in each slot); then,
  when it changed, the thread list the client was told of
  (`sessions_changed` folded, as a `threads` line by session id). Last,
  the `claude` lines: what H7 answered fake-claude's permission requests
  (`allow` or `deny`, from its `fake-claude.log`), which no event
  carries.
- `v1/<area>/<name>.txt` renders the same lines as text, one per event.
- `v1/<area>/<name>.snap` is the TUI's render: the scene
  `clients/tui/snap/golden/<area>/<name>.scene.ts` plays the same
  scenario (its fixture, config, chats, scripts and repositories) in the
  real TUI with `h7-snap`'s stage; a second window is `<name>.2.snap`,
  and a frame taken on the way is `<name>.<label>.snap` (an approval
  scene's pending card: `<name>.pending.snap`). An approval scene also
  fails unless fake-claude was told the answer it gave.

Paths become `$WORK`, `$HOME7` and `$TEMP`, UUIDs `<id N>`, UI ids
`<ui N>`, and clock readings (`since_ms`, `started_at`, `ended_at`,
`updated_at`, a thinking block's measured `duration_ms`) 0. What only
timing decides is left out: `chats_changed`, the `sessions_changed` on
the way to a step's last thread list, a snapshot's `busy` and `rev` (a
thread list's `rev` too), and the states a plugin shows on its way to
its last one within a step. Capturing again with `--repeat N` writes
nothing when two runs differ.

The CI `qa` job runs `--check --repeat 2` on every OS, and the `snap`
job compares the TUI's renders. When a capture changes on purpose,
capture again, commit `v1/`, and say why in the PR (a failed check
uploads what that check captured: `qa-<os>/golden-v1`,
`golden-snap-<os>`);
once `v2` replays these, intended differences go in `DIFFERENCES.md`.

| Area | Scenario | Shows |
|---|---|---|
| transcript | `text` | a plain turn |
| transcript | `tool-kinds` | one call of each tool kind (hand-built fixture), the batch unfolded |
| agents | `subagents` | todos and a batch of two subagents, one asking an approval (fixed clock) |
| approvals | `allowed`, `denied` | an approval answered allow or deny |
| approvals | `narrowed` | the approvals plugin's deny list refuses a call; no one is asked |
| chats | `reopened` | a stored chat's transcript, then a turn |
| chats | `fork` | `/fork` on a stored chat, the new thread opened |
| windows | `two-repos` | two TUI windows, each on a repository of its own, each with a turn |
| saver | `idle` | a chat open, the `idle` key after five quiet minutes, and the saver's screen (`H7_TEST_SEED`, 60x20) |
