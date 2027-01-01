# notifications

## 0.8.1

- Matches `h7/threads_bad_position` with `h7:Is`, which follows renames. No change in behaviour.

## 0.8.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.7.0

- Lists the scopes its calls need: `notify` `send`. H7 0.6 grants a scope that is not basic only when the plugin lists it.

## 0.6.0

- Runs on H7 0.6: it hears the threads' log entries (`threads.appended`) and reads the ones that matter with `threads.transcript`.
- Removed: `when_looking`, and the check that skipped finished and failed turns of a thread a focused window shows. H7 0.6 does not tell plugins what a client shows, so those notes are always sent.
- A click on a note no longer opens the thread: `notify.send` on 0.6 takes no thread.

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
