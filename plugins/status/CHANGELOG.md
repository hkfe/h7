# status

## 0.7.0

- Reads at a glance: `context 21%  $1.84`, each number with its label, and no meter. The context warns from 80% full.
- The 5-hour and weekly usage windows show only once one is 75% used (`week limit 83%`), in warn from 90%. `limit reached, resets 14:05` while limited, `on extra usage` while turns go on with it.

## 0.6.1

- Drops the usage limits when the thread moves to another backend or account, and a limit once its reset passed. Says `paid extra usage` while turns go on with it.

## 0.6.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`). A default again: on H7 0.6 the TUI no longer draws the thread's context, cost and usage limits; this plugin does.
- Drawn from typed thread events (`Threads.Events`: `turn_ended` and `limits`) in the `status` slot, one segment per thread. A thread's log is read back the first time the plugin hears of it.
- Shows the context, the cost and the usage windows (`5h 42%  week 18%`, or `limited · resets 14:05`). The model, todos, goal, queue and subagents are gone: H7 0.6 has no service for them, and the TUI draws the model.
- The `done_seconds` setting is gone with the subagents part.
- The 0.5 screenshot is gone: it showed the model, tasks, queue and subagents.
- Threads listed as closed are not read back at start, and when 48 threads have a segment, the one drawn least recently makes room for a new one.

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
