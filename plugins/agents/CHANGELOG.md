# agents

## 0.5.0

- Ported to the plugin API v2 (schema 3).
- New: live subagent cards in the chat. Enter or a click opens the
  subagent's transcript.
- The threads list and the plan are Tables bound to live values: they
  follow every thread without redraw timers or the `*` event.
- Group headings come from the groups plugin's live `Groups`.
- Loads at start (`[load] eager = true`).
