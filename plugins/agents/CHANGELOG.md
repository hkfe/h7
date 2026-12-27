# agents

## 0.6.0

- The threads list says which agent a thread runs on (`Codex CLI · idle`) when
  it is not Claude Code.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: the threads list and its spec typed as `h7 plugin check` wants them (no change in behaviour); the order check no longer skips a thread it cannot find.

## 0.5.0

- Ported to the plugin API v2 (schema 3).
- New: live subagent cards in the chat. Enter or a click opens the
  subagent's transcript.
- The threads list and the plan are Tables bound to live values: they
  follow every thread without redraw timers or the `*` event.
- Group headings come from the groups plugin's live `Groups`.
