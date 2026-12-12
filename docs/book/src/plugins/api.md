# API reference

Every plugin sees one global table, `h7`. Calls that fail raise an error
table `{ code = ..., message = ... }`, where `code` is one of
`invalid_argument`, `permission_denied`, `not_found`, `timeout`, `limit`,
`exited` or `internal`. Catch them with `pcall`.

**Status** marks what works now and what is **coming in v0** (designed, not
merged yet: names may still change).

## Registration

Only callable while `init.luau` runs.

| Function | Status | Description |
|---|---|---|
| `h7.on(event_type, fn)` | Available | Hook `fn(event, ctx)` for one event type, or `"*"`. Return `nil`, a table or `false`. At most 64 hooks. |
| `h7.command(name_or_spec, fn)` | Available | Slash command; `fn(args, ctx)`. Spec: `{ name, description }`. Name: `a-z`, `0-9`, `_`, `-`, starting with a letter, at most 32. At most 32 commands. |
| `h7.tool(spec, fn)` | Available | Agent tool; `spec = { name, description, input_schema }`, `fn(input)` returns a string or a table. Name: `a-zA-Z0-9_-`, at most 64. Description at most 2 KiB, schema at most 64 KiB, input and result at most 1 MiB. At most 32 tools. |
| `h7.status(fn)` | Available | Status segment; `fn(ctx)` returns a string (32 characters, first line) or `nil`. One per plugin. |
| `h7.command(name, { args = {...} }, fn)` | Coming in v0 | Declared arguments (`string`, `enum`, `session`, `path`, `rest`) with completion in the window. |
| `h7.key(key, command)` | Coming in v0 | Bind a key such as `"ctrl+r"` to a command. |
| `h7.setting(key, { type, default, description })` | Coming in v0 | Declare a setting stored in `config.toml`. |

### Event types

`h7.on` accepts: `session_started`, `user_message`, `assistant_text`,
`tool_call`, `tool_result`, `approval_requested`, `approval_resolved`,
`usage`, `turn_completed`, `backend_error`, `session_exited`, `raw`, and
`"*"`. (`notice` events do not pass through plugins.)

| Event | Fields |
|---|---|
| `session_started` | `backend`, `model`, `backend_session_id` |
| `user_message` | `text`, `turn` |
| `assistant_text` | `text`, `partial` (true while streaming) |
| `tool_call` | `id`, `name` (the agent's own), `kind`, `input` |
| `tool_result` | `id`, `output`, `is_error` |
| `approval_requested` | `id`, `tool`, `kind`, `input` |
| `approval_resolved` | `id`, `approved` |
| `usage` | `input_tokens`, `output_tokens`, `cost_usd` |
| `turn_completed` | `is_error`, `result`, `turn` |
| `backend_error` | `message` |
| `session_exited` | `code` |
| `raw` | `backend`, `data` |

`kind` is one of `read`, `edit`, `shell`, `search`, `web`, `plugin`,
`other`, the same for every backend.

## ctx

| Field | In | Status | Description |
|---|---|---|---|
| `ctx.session` | hooks, commands, status | Available | The session's id. |
| `ctx.approve(id, allowed)` | hooks | Available | Answer an approval like a user would; the first answer wins. |
| `ctx.send(text)` | commands | Available | Send a user message to the session. |
| `ctx.notice(text)` | commands | Available | Put a notice in the session's transcript. |
| `ctx.state`, `ctx.model` | status | Available | The session's state and model. |
| `ctx.input_tokens`, `ctx.output_tokens`, `ctx.cost_usd` | status | Available | Usage so far. |
| `ctx.attach(text)` | hooks, commands | Coming in v0 | Add context to the next user message, recorded as its own event. |
| `ctx.set_model(name)`, `ctx.set_mode(name)` | commands | Coming in v0 | Switch the session's model or permission mode. |

## h7.log

Available. Writes to the server log (`h7 server logs`), tagged with the
plugin's name. Values are joined by tabs as `print` would show them; a line
is cut at 8 KiB.

| Function | |
|---|---|
| `h7.log.debug(...)`, `h7.log.info(...)`, `h7.log.warn(...)`, `h7.log.error(...)` | Log at that level. |

## h7.json

Available.

| Function | Description |
|---|---|
| `h7.json.encode(value)` | Value to JSON text. At most 4 MiB. |
| `h7.json.decode(text)` | JSON text to a value. `null` becomes `h7.null`. |
| `h7.json.array(t)` | Mark a table as a JSON array, so an empty table encodes as `[]`, not `{}`. |
| `h7.null` | The JSON `null` value. |

## Time

| Function | Status | Description |
|---|---|---|
| `h7.now()` | Available | Milliseconds since the Unix epoch. |
| `h7.sleep(ms)` | Available | Wait without blocking other plugins. Counts against the caller's budget. |
| `h7.after(ms, fn)` | Coming in v0 | Run `fn` once after `ms`. Returns a handle with `:cancel()`. |
| `h7.every(ms, fn)` | Coming in v0 | Run `fn` every `ms`. Cancelled when the plugin stops. |

## h7.plugin

Available. Read-only facts about the running plugin.

| Field | Description |
|---|---|
| `h7.plugin.name` | The plugin's directory name. |
| `h7.plugin.dir` | Its directory. |
| `h7.plugin.version` | Its version (empty until `plugin.toml` exists). |
| `h7.api` | The API version, `1`. |

## h7.memory

**Coming in v0.** A durable key-value store under the H7 home, shared
between plugins. Needs the `memory` permission for each scope.

| Function | Description |
|---|---|
| `h7.memory.get(scope, key)` | Read a JSON value. |
| `h7.memory.set(scope, key, value)` | Write a value. |
| `h7.memory.update(scope, key, fn)` | Atomic read-modify-write. |
| `h7.memory.delete(scope, key)` | Remove a key. |
| `h7.memory.list(scope, prefix)` | List keys. |

Scopes: `global`, `project` (keyed by the session's project root) and
`session`. Each scope has a size limit. Changes appear as a
`memory_changed` event.

## h7.sessions

**Coming in v0.** Needs `sessions = "read"` or `"drive"`.

| Function | Needs | Description |
|---|---|---|
| `h7.sessions.list()`, `h7.sessions.get(id)` | read | Sessions and their state. |
| `h7.sessions.history(id, from_seq)` | read | A session's events. |
| `h7.sessions.wait(id, { until = "idle" })` | read | Wait for a state. |
| `h7.sessions.create(opts)` | drive | Start a session. |
| `h7.sessions.send(id, text, { from = id })` | drive | Send a message; with `from`, a relay from another session, recorded in both logs. Refused past 4 hops. |
| `h7.sessions.interrupt(id)`, `h7.sessions.close(id)` | drive | Control a session. |
| `h7.sessions.label(id, label)` | drive | Roles and labels for cooperating sessions. |

## h7.fs and h7.exec

**Coming in v0.** Only within the paths and programs `plugin.toml` grants.

| Function | Description |
|---|---|
| `h7.fs.read(path)`, `h7.fs.write(path, text)` | Read or write a file. |
| `h7.fs.list(path)`, `h7.fs.exists(path)` | Inspect a directory or path. |
| `h7.exec(program, args, { cwd, timeout, stdin })` | Run a program. Killed with its process tree on timeout or plugin stop; output capped. |

## h7.workflow

**Coming in v0.** Part of the Luau standard library: run steps in order or
in parallel over the sessions API, with cancellation, plus a mailbox helper
over the memory store.

## h7.ui

**Coming in v0.** Declarative UI for plugins: panels in named regions
(`sidebar`, `bottom`, `overlay`), core widgets (text, list, picker, table,
progress), notifications, and formatters for a plugin's own event types. The
built-in screens stay part of H7.
