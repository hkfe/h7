# status

## 0.5.2

- No longer a default: on H7 0.6 the TUI draws the status line itself. It stays in the registry for H7 0.5.
- Specs: only the pure cases are kept; the 0.5 harness cases cannot run on the 0.6 harness.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: every path of the agents part returns its fade too, as its type says. No change in behaviour.

## 0.5.0

- Ported to the plugin API v2 (schema 3): one Computed over the window's
  thread, with no event handlers.
- The model label comes from the thread's backend, so Codex and other
  backends show their own names.
- New: the 5-hour usage limit (`5h 82%`, `limited · resets 14:05`) and the
  queue (`▤ 2 queued`).
- The `/goal` part (`◎ goal`, then `✓ goal met`) reads the thread's
  `Session.Goal`.
- `✓ N done` and the bar before it stay plain for done_seconds and fade
  out only at the end.
- The `ctrl+b` and `ctrl+t` hints show the keys as `config.toml [keys]`
  binds them, and go when the action is unbound.

## 0.3.0 (unreleased build)

- The manifest moves to schema 2: `done_seconds` is declared, read from `[plugins.status]` (the old `[status]` still counts until 0.5), and editable with `/plugin settings status`.
