# notifications

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: StyLua formatting and typing; the specs set a window's focus and idle time through the typed FakeWindow. No change in behaviour.

## 0.5.0

- Ported to the plugin API v2 (schema 3), with its settings declared in
  `plugin.toml` so `/plugins` edits them.
- "Looking" comes from the window's focus and idle time (`Window.Focused`,
  `IdleMs`).
- An approval a window showed on screen while you still look at it gets
  no note (`Approvals.Pending[].Seen`).
- New: a note at 95% of the 5-hour or weekly usage limit, and when a
  limit resets (`limits`, on by default).
- A click on a note opens its thread where the OS supports it.
- A turn you stopped gets no "failed" note.
