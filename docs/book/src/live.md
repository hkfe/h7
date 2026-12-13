# Live tool output and reasoning

While an agent works, H7 streams two things to the window: the output of a
running tool, and the agent's reasoning ("thinking"). They travel on a
**live channel**: they are shown as they arrive and are never written to the
session's log. What the log keeps is the final, whole event: the tool's
result, the complete reasoning block, the final text.

## In the window

- **A running tool call** is open: a spinner, its elapsed time, and the last
  lines of its output under `⎿`. How many lines is `[tools] live_lines`
  (default 3, at most 50).
- **Reasoning** shows as a dim `∴ thinking…` row with its newest line. When
  the block ends it folds to `∴ thought for 12s ▸`; open it like a tool call
  (click it, or `ctrl+o` for everything).
- A window that attaches in the middle of a tool call shows the tail of its
  output at once (the server keeps the last 4 KiB of each open call).

```toml
[tools]
live_lines = 3            # lines of live output under a running call (0 to 50)

[reasoning]
show = "fold"             # "fold" (default) | "full" | "hide"
```

`fold` shows the folded row, `full` shows the whole reasoning under it, and
`hide` shows nothing.

## In the plain commands

`h7 run`, `h7 attach` and `h7 send` never print live output. With
`--reasoning` they print the recorded reasoning, dimmed and behind `∴`:

```sh
h7 run --reasoning "why does the parser test fail?"
```

## What each backend streams

| | Claude Code | Codex |
|---|---|---|
| Tool output while it runs | no: Claude Code sends a tool's output only when it ends, so the row shows the elapsed time | command output, file-change output and MCP tool progress |
| Reasoning while it streams | the thinking blocks, as the CLI sends them | reasoning text and reasoning summaries |
| Recorded reasoning | each thinking block (redacted ones as `[redacted by the model provider]`) | each reasoning item: its text, else its summary |
| Partial answer text | live only | recorded as before (older clients stream from it) |

H7 runs Claude Code with `--include-partial-messages` to get these events.
The Codex mapping follows the app-server protocol and has not been checked
against a recording of every notification yet.

## For plugins and client authors

- Plugins see only the recorded events. `h7.on("reasoning", fn)` gets each
  whole reasoning block: `id`, `text`, `summary` (true when the backend sent
  a summary of its reasoning rather than the reasoning itself).
- Live events never reach plugin hooks: hundreds of chunks would not fit in
  100 ms hook budgets.
- A client with the capability `live_events` gets the notification
  `session.live { session_id, event }` for `tool_progress` (`id`, `chunk`,
  `stream`, `elapsed_ms`) and partial `reasoning` and `assistant_text`, and
  `session.subscribe` returns the current live tail as `live`. Other clients
  never get them.
