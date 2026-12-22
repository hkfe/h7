# status

## 0.5.0

- Ported to the plugin API v2 (schema 3): one Computed over the window's
  thread, with no event handlers.
- The model label comes from the thread's backend, so Codex and other
  backends show their own names.
- New: the 5-hour usage limit (`5h 82%`, `limited · resets 14:05`) and the
  queue (`▤ 2 queued`).
- The `/goal` part is gone until Sessions carries the goal.
- The `ctrl+b` and `ctrl+t` hints show the keys as `config.toml [keys]`
  binds them, and go when the action is unbound.
- Loads at start (`[load] eager = true`).

## 0.3.0 (unreleased build)

- The manifest moves to schema 2: `done_seconds` is declared, read from `[plugins.status]` (the old `[status]` still counts until 0.5), and editable with `/plugin settings status`.
