# API reference

Every plugin sees one global table, `h7`. Calls that fail raise an error
table `{ code = ..., message = ... }`, where `code` is one of
`invalid_argument`, `permission_denied`, `not_found`, `timeout`, `limit`,
`exited` or `internal` (tasks and jobs add `cancelled` and `failed`). Catch
them with `pcall`.

The **Grant** column says what `plugin.toml` must allow (see
[plugin.toml and permissions](manifest.md)); "none" needs no grant.

## Registration

Only callable while `init.luau` runs.

| Function | Description |
|---|---|
| `h7.on(event_type, fn)` | Hook `fn(event, ctx)` for one event type, or `"*"`. Return `nil`, a table or `false`. At most 64 hooks. |
| `h7.command(name_or_spec, fn)` | Slash command; `fn(args, ctx)`. Spec: `{ name, description }`. Name: `a-z`, `0-9`, `_`, `-`, starting with a letter, at most 32. At most 32 commands. Cannot take `/help`, `/model` or `/mode`. |
| `h7.command(name, { description, args }, fn)` | The same with declared arguments (see below). |
| `h7.tool(spec, fn)` | Agent tool; `spec = { name, description, input_schema, timeout_ms? }`, `fn(input, ctx)` returns a string or a table. `timeout_ms` up to 600 000 (default 60 s). Name: `a-zA-Z0-9_-`, at most 64. Description at most 2 KiB, schema at most 64 KiB, input and result at most 1 MiB. At most 32 tools. |
| `h7.status(fn)` | Status segment; `fn(ctx)` returns a string (32 characters, first line) or `nil`. One per plugin. |
| `h7.key(key, command, args?)` | Binds a key such as `"ctrl+r"` in every window to one of the plugin's commands, with optional arguments. Not to `/help`, `/model` or `/permissions`; a key the window or your `[keys]` binds wins. At most 16. |
| `h7.setting(key, spec)` | Declares a setting stored in `config.toml` (see [Settings](#settings)). At most 32. |

### Declared arguments

```lua
h7.command("review", {
    description = "Review a file",
    args = { { name = "file", type = "path" }, { name = "focus", type = "rest" } },
}, function(args, ctx)
    -- args.file, args.focus
end)
```

Argument types are `string`, `enum` (with `values`), `path`, `session` and
`rest` (the rest of the line); `optional = true` makes one optional. An
argument may have `complete = fn(prefix, ctx)` returning completions for Tab
in the window (at most 100, within 100 ms). At most 8 arguments.

### Event types

`h7.on` accepts: `session_started`, `user_message`, `assistant_text`,
`tool_call`, `tool_result`, `approval_requested`, `approval_resolved`,
`usage`, `turn_completed`, `backend_error`, `session_exited`, `raw`, and
`"*"`; with a memory grant also `memory_changed`. Events H7 records itself
(`notice`, `context`, `relay`, and plugins' `custom` items) do not pass
through plugins.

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

Hooks, commands, tools and status functions each get a `ctx` table about
their session.

| Field | In | Description |
|---|---|---|
| `ctx.session` | all | The session's id. |
| `ctx.memory.*` | hooks, commands, tools | The memory store, as `h7.memory.*`. |
| `ctx.attach(text)` | hooks, commands, tools | Queue text for the session's next user message; it is recorded as a `context` line. |
| `ctx.approve(id, allowed)` | hooks | Answer an approval like a user would; the first answer wins. |
| `ctx.send(text)` | commands, tools | Send a user message to the session. |
| `ctx.notice(text, level?)` | commands, tools | Put a notice in the transcript; level `info` (default), `warn` or `error`. |
| `ctx.cwd`, `ctx.model`, `ctx.mode` | commands, tools | What the session runs on. |
| `ctx.backend` | commands, tools | `{ name, models, modes }`: the backend and what it can switch to. |
| `ctx.set_model(name)` | commands, tools | Switch the session's model; checked against `ctx.backend.models`. |
| `ctx.set_mode(name)` | commands, tools | Switch the session's permission mode; only to a mode in which the agent asks (see [What no grant allows](manifest.md#what-no-grant-allows)). |
| `ctx.state`, `ctx.cwd`, `ctx.model` | status | The session's state, directory and model. |
| `ctx.input_tokens`, `ctx.output_tokens`, `ctx.cost_usd` | status | Usage so far. |

A tool called from outside an agent has a `ctx` whose session actions raise
`invalid_argument`.

## Settings

| Function | Grant | Description |
|---|---|---|
| `h7.setting(key, { type, default, description, values? })` | none | Declare a setting while loading. `type` is `boolean`, `number`, `string` or `enum` (with `values`). |
| `h7.settings.get(key)` | none | The current value: the user's from `config.toml`, else the default. A stored value of the wrong type reads as the default. |

The user's values live in `<home>/config.toml` under `[plugins.<plugin>]`,
are read again whenever the file changes, and are managed with `h7 config`.
See [Configuration](../configuration.md#configtoml).

## Files and programs

| Function | Grant | Description |
|---|---|---|
| `h7.fs.read(path)` | `fs.read` | File contents as a string (at most 8 MiB). |
| `h7.fs.write(path, text)` | `fs.write` | Write a file. |
| `h7.fs.list(path)` | `fs.read` | Entries of a directory. |
| `h7.fs.exists(path)` | `fs.read` | Whether a path exists. |
| `h7.exec(program, args, { cwd?, timeout?, stdin? })` | `exec` | Run a program; returns `{ code, stdout, stderr, truncated, timed_out }`. `timeout` in milliseconds. At most 8 at once per plugin. |

```lua
local out = h7.exec("git", { "rev-parse", "--abbrev-ref", "HEAD" }, { cwd = ctx.cwd, timeout = 2000 })
if out.code == 0 then
    h7.log.info("branch " .. out.stdout)
end
```

## Memory

A durable key-value store under `<home>/memory/`, shared between plugins.
Every call takes a scope first; the plugin needs that scope in its `memory`
grant.

| Function | Description |
|---|---|
| `h7.memory.get(scope, key)` | A JSON value, or `nil`. |
| `h7.memory.set(scope, key, value)` | Write a value. |
| `h7.memory.update(scope, key, fn)` | Atomic read-modify-write: `fn(old)` returns the new value. |
| `h7.memory.delete(scope, key)` | Remove a key. |
| `h7.memory.list(scope, prefix)` | Keys starting with `prefix` (at most 1000). |
| `h7.on("memory_changed", fn)` | Told when an entry changes in a scope the plugin may use. |

Scopes: `global`; `project` (the nearest ancestor of the session's directory
that holds a `.git`, else the directory itself); `session` (deleted when the
session exits). A key is at most 256 bytes, a value at most 64 KiB of JSON; a
scope holds at most 4 MiB (`session`: 1 MiB). Scopes are shared, so prefix
keys with your plugin's name: `notes/...`.

## Sessions

| Function | Grant | Description |
|---|---|---|
| `h7.sessions.list()` | `read` | Every session on the server. |
| `h7.sessions.get(id)` | `read` | One session: backend, model, mode, cwd, state. |
| `h7.sessions.history(id, from_seq, limit)` | `read` | A session's events. |
| `h7.sessions.wait(id, { until = "idle" \| "exited", turn?, timeout? })` | `read` | Wait for a state or for a turn to end (default timeout 10 minutes). |
| `h7.sessions.create({ backend, cwd, prompt?, permission_mode? })` | `drive` | Start a session, in any folder (the `fs` grants do not limit `cwd`). Only in a mode in which the agent asks; Codex sessions need `permission_mode = "read-only"`. |
| `h7.sessions.send(id, text, { from? })` | `drive` | Send a message; returns the turn number. With `from`, a relay from another session, recorded in both logs. |
| `h7.sessions.interrupt(id)`, `h7.sessions.close(id)` | `drive` | Control a session. |

```lua
-- start a helper agent, relay a question, wait for its answer
local helper = h7.sessions.create({ backend = ctx.backend.name, cwd = ctx.cwd })
local turn = h7.sessions.send(helper, question, { from = ctx.session })
h7.sessions.wait(helper, { turn = turn })
h7.sessions.close(helper)
```

A relay chain stops after 4 hops; a user's message resets the count. A send
without `from` is limited to 120 per minute per plugin.

## Timers

| Function | Description |
|---|---|
| `h7.after(ms, fn)` | Run `fn` once after `ms`. Returns a handle with `:cancel()`. |
| `h7.every(ms, fn)` | Run `fn` every `ms` (at least 100). Returns a handle with `:cancel()`. |
| `h7.status_changed()` | Ask for the status segments to be computed again, for example after a timer refreshed a cache. |

Each timer run has a 10 s budget. At most 64 timers; all end with the
plugin.

## h7.log

Writes to the server log (`h7 server logs`), tagged with the plugin's name.
Values are joined by tabs as `print` would show them; a line is cut at
8 KiB.

| Function | |
|---|---|
| `h7.log.debug(...)`, `h7.log.info(...)`, `h7.log.warn(...)`, `h7.log.error(...)` | Log at that level. |

## h7.json

| Function | Description |
|---|---|
| `h7.json.encode(value)` | Value to JSON text. At most 4 MiB. |
| `h7.json.decode(text)` | JSON text to a value. `null` becomes `h7.null`. |
| `h7.json.array(t)` | Mark a table as a JSON array, so an empty table encodes as `[]`, not `{}`. |
| `h7.null` | The JSON `null` value. |

## Time

| Function | Description |
|---|---|
| `h7.now()` | Milliseconds since the Unix epoch. |
| `h7.sleep(ms)` | Wait without blocking other plugins. Counts against the caller's budget. |

## h7.plugin

Read-only facts about the running plugin.

| Field | Description |
|---|---|
| `h7.plugin.name` | The plugin's directory name. |
| `h7.plugin.dir` | Its directory. |
| `h7.plugin.version` | Its version, from `[plugin] version` in `plugin.toml`; empty when not given. |
| `h7.api`, `h7.api_version` | The plugin API version this H7 provides, `2`. |
| `h7.version` | The H7 version, such as `"0.9.0"`. |
| `h7.platform` | Frozen `{ os = "windows"\|"macos"\|"linux"\|"other", arch = "x86_64"\|"aarch64"\|"other", family = "windows"\|"unix" }`. |
| `h7.home` | The H7 home's absolute path. Reading or writing under it still needs `fs` grants (`{home}`). |
| `h7.has(feature)` | Whether this H7 has an optional feature, such as `"pick_text"` (free text in `h7.ui.pick`). |

## Cooperating sessions

Building blocks for plugins that make sessions work together. They run with
the plugin's own grants: anything that creates or steers sessions needs
`sessions = "drive"`, and mailboxes need the memory scope they use.

### Labels

| Function | Grant | Description |
|---|---|---|
| `h7.sessions.label(id, { key = value, other = false })` | `drive` | Set labels on a session; `false` removes one. |
| `h7.sessions.create({ ..., labels = { ... } })` | `drive` | Labels at creation. |

At most 16 labels per session; keys match `[a-z][a-z0-9_.-]*` (at most 32
characters), values are 1 to 64 characters. Labels live as long as the
session and come back from `h7.sessions.list` and `get`. They mean nothing to
H7 except `role`, which the session switcher shows.

### h7.task

Background work beyond a command's 10 s.

| Function | Description |
|---|---|
| `h7.task.spawn(fn, { timeout?, parent?, finally?, name? })` | Start `fn(task)` in the background. Returns a task with `join()`, `cancel()` and `status()`. `name` (default `task <id>`) is what `h7 plugin list` and the reload guard show. |
| `h7.task.any(tasks)` | Wait for the first of several tasks. |

A task's budget is 30 minutes by default and 4 hours at most, never later
than its parent's. `finally(outcome)` gets 10 s. At most 64 tasks run at
once. Cancelling is structural: a task's running children end first, then
its `finally` runs. Every task ends with the plugin.

### h7.job

Durable jobs: long workflows that outlive a reload and a server restart.
Each job runs as a task (budget 4 hours per run) with the plugin's grants;
its args, last checkpoint, progress and end are kept in
`<home>/plugin-data/<plugin>/jobs.json`, written by the server.

| Function | Description |
|---|---|
| `h7.job.define(name, fn)` | While loading: `fn(job, args)` runs each job of that name. `job` has `id`, `name`, `key`, `state` (the last checkpoint, nil at first), `resumed`, `job:checkpoint(state)` and `job:progress(text)`; both raise `cancelled` once a cancel was asked, so let that error through rather than catching it. What `fn` returns is the job's result. |
| `h7.job.start(name, args, { key? })` | Start a job; returns its id. At most one unfinished job per `key`. A plugin keeps at most 200 jobs: a start drops the oldest finished one to make room, and is refused (`limit`) when all 200 are unfinished. |
| `h7.job.list()` | `{ { id, name, key, status, progress, started_at, resumes } }`; `status` is `running`, `done`, `failed` or `cancelled`; `started_at` is Unix time in milliseconds. |
| `h7.job.get(id)` | One job, with its `result` or `error`; nil if unknown. |
| `h7.job.cancel(id)` | End it cancelled. |
| `h7.job.wait(id, { timeout? })` | Its result, or raises `failed`, `cancelled` or `timeout`; `timeout` is in milliseconds. |

After a reload or a server start, the definition made by `h7.job.define(name, fn)` resumes every
unfinished job of that name from its last checkpoint, with `job.resumed =
true`; a job whose name is not defined during the load fails with `job <name>
is no longer defined`. A job resumed 3 times without a new checkpoint fails
(its third resume does not run). A job does not hold up a reload (it shows in
`h7 plugin list` but is not counted as busy): the reload stops it and the new
instance resumes it. A plugin that is disabled or fails leaves its jobs
unfinished, with a warning in the sessions they sent to; they resume when it
loads again.

**Jobs run at least once, not exactly once.** A crash between a side effect
and the checkpoint after it replays that step. Checkpoint the intent before
each external side effect, with a marker you can find later, and on resume
look for the result of an earlier attempt before acting again. Args,
checkpoints and results are JSON, each at most 64 KiB.

`h7 plugin jobs [name]` lists the jobs (`/jobs` in the TUI); `h7 plugin jobs
cancel <id>` asks one to end cancelled (its plugin sees it within a second, or at its next
checkpoint or progress).

### h7.workflow

Named steps in order, or `parallel` branches that fail fast, run as one
task.

```lua
local wf = h7.workflow.run({
    name = "plan-and-review",
    timeout = 30 * 60 * 1000,             -- optional, at most 4 hours
    close_sessions = true,                -- optional: close every session it made
    steps = {
        { name = "plan", run = function(cx, input)
            local planner = cx.session({ backend = "claude", cwd = input.cwd, role = "planner" })
            return { plan = cx.ask(planner, input.task) }
        end },
        { name = "reviews", parallel = {
            { name = "risks", run = function(cx, state) ... end },
            { name = "tests", run = function(cx, state) ... end },
        } },
    },
    on_end = function(result) ... end,    -- result: { status, output, error, steps, sessions }
}, { task = "...", cwd = "..." })

wf:status()   -- also wf:wait(), wf:cancel()
```

Each step gets `cx` with:

| Field | Description |
|---|---|
| `cx.session(opts)` | Create a session (through `h7.sessions.create`, so only in a mode that asks), labelled `workflow = <id>` and, with `role`, `role = <role>`. |
| `cx.ask(session, text)` | Send a message and return the answer when the turn ends. |
| `cx.relay(from, to, text)` | Relay a message from one session to another and return the answer. |
| `cx.label(session, labels)` | Label a session. |

When a workflow ends other than `done`, its running sessions are
interrupted. `close_sessions = true` closes them all after `on_end` has run.
Relays between workflow sessions count hops like any other: at most 4 per
chain.

### h7.mailbox

Inboxes over the memory store.

| Function | Description |
|---|---|
| `h7.mailbox.open(name, { scope?, session? })` | A mailbox; `scope` is `global`, `project` (default) or `session`. |
| `box:post(to, body, { from? })` | Put a message in `to`'s inbox. |
| `box:take(to, n?)` | Take messages out: `{ id, from, body, at }`. |
| `box:peek(to)`, `box:count(to)` | Look without taking. |
| `box:wait(to, { timeout?, poll? })` | Wait until something arrives, then take it. |

Inboxes are memory values, so they follow the memory scopes and limits, and
the plugin needs that scope in its `memory` grant.

`h7.workflow` and `h7.mailbox` are H7's Luau standard library, embedded in
the binary and loaded into every plugin. They register nothing and are not
plugins. Workflows and tasks do not survive a plugin reload or a server
restart, but a reload never drops them silently: a file change waits for the
running tasks (at most 10 minutes), `h7 plugin reload` refuses without
`--force`, and a task that is cancelled anyway is named in a warning in every
session it sent to.

## h7.ui

Panels, overlays, toasts and custom transcript items. No grant needed. See
[Plugin UI](ui.md) for widgets, keys, an example and the limits.

| Function | Description |
|---|---|
| `h7.ui.panel{ id, region, title?, order?, width?, height?, session?, widget, on_select?, on_submit?, on_cancel? }` | Create or replace a `sidebar` or `bottom` panel. |
| `h7.ui.update(id, widget)` | Replace a panel's widget; sends nothing when nothing changed. |
| `h7.ui.remove(id)` | Remove a panel. |
| `h7.ui.notify(text, { level?, timeout_ms? })` | A toast in every window. |
| `h7.ui.formatter(name, fn)` | While loading: how to show the plugin's custom item `name`. |
| `ctx.overlay(spec)`, `ctx.notify(text, opts?)` | An overlay or a toast on the window that acted (commands and handlers). |
| `ctx.emit(name, data)` | Record a custom item in the session (commands and handlers). |
| `ctx.switch_session(id)` | Make the window that acted show another session (commands and handlers). |
