# API reference

Every plugin sees one global table, `h7`. Calls that fail raise an error
table `{ code = ..., message = ... }`, where `code` is one of
`invalid_argument`, `permission_denied`, `not_found`, `timeout`, `limit`,
`exited` or `internal` (tasks and jobs add `cancelled` and `failed`;
AgentTunnel adds `refused` and `deadlock`). Catch
them with `pcall`.

The **Grant** column says what `plugin.toml` must allow (see
[plugin.toml and permissions](manifest.md)); "none" needs no grant.

## Registration

Only callable while `init.luau` runs.

| Function | Description |
|---|---|
| `h7.on(event_type, fn)` | Hook `fn(event, ctx)` for one event type, or `"*"`. Return `nil`, a table or `false`. At most 64 hooks. |
| `h7.command(name_or_spec, fn)` | Slash command; `fn(args, ctx)`. Spec: `{ name, description }`. Name: `a-z`, `0-9`, `_`, `-`, starting with a letter, at most 32. At most 32 commands. Cannot take the built-in `/help`, `/model`, `/permissions` or `/retry`. |
| `h7.command(name, { description, args }, fn)` | The same with declared arguments (see below). |
| `h7.tool(spec, fn)` | Agent tool; `spec = { name, description, input_schema, timeout_ms? }`, `fn(input, ctx)` returns a string or a table. `timeout_ms` up to 600 000 (default 60 s). Name: `a-zA-Z0-9_-`, at most 64. Description at most 2 KiB, schema at most 64 KiB, input and result at most 1 MiB. At most 32 tools. |
| `h7.status(fn)` | Status segment; `fn(ctx)` returns a string (32 characters, first line) or `nil`. One per plugin. |
| `h7.key(key, command, args?)` | Binds a key such as `"ctrl+r"` in every window to one of the plugin's commands, with optional arguments. Not to the built-in commands; a key the window or your `[keys]` binds wins. At most 16. |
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
`usage`, `turn_completed`, `backend_error`, `session_exited`, `raw`,
`reasoning`, and `"*"`; with a memory grant also `memory_changed`; with
`sessions = "read"` also `session_created`; and
`"<plugin>:<event>"` for another plugin's events (see
[Libraries, calls and events](peers.md)). Events H7 records itself
(`notice`, `context`, `relay`, `mode_changed`, plugins' `custom` items,
`tunnel`, `tunnel_status`, `session_suspended`, `session_resumed`) and live
events (`tool_progress`) do not pass through plugins.

| Event | Fields |
|---|---|
| `session_started` | `backend`, `model`, `backend_session_id` |
| `user_message` | `text`, `turn` |
| `assistant_text` | `text`, `partial` (true while streaming) |
| `reasoning` | `id`, `text`, `summary` (a summary the backend wrote, not the reasoning itself); see [Live tool output and reasoning](../live.md) |
| `tool_call` | `id`, `name` (the agent's own), `kind`, `input` |
| `tool_result` | `id`, `output`, `is_error` |
| `approval_requested` | `id`, `tool`, `kind`, `input` |
| `approval_resolved` | `id`, `approved` |
| `usage` | `input_tokens`, `output_tokens`, `cost_usd`, `context_tokens?` (how full the context is after the turn: the last model call's input, cached input and output), `context_window?` (the model's window). Claude and Codex both report the context. |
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
| `ctx.approve(id, allowed)` | hooks | Answer an approval like a user would; the first answer wins. Allowing a request of kind `tunnel` or a held message raises `permission_denied`: those are yours to allow. |
| `ctx.send(text)` | commands, tools | Send a user message to the session. |
| `ctx.notice(text, level?)` | commands, tools | Put a notice in the transcript; level `info` (default), `warn` or `error`. |
| `ctx.cwd`, `ctx.model`, `ctx.mode` | commands, tools | What the session runs on. |
| `ctx.backend` | commands, tools | `{ name, models, modes }`: the backend and what it can switch to. |
| `ctx.set_model(name)` | commands, tools | Switch the session's model; checked against `ctx.backend.models`. |
| `ctx.set_mode(name)` | commands, tools | Switch the session's permission mode; only to a mode in which the agent asks, unless you granted the plugin the mode (see [What no grant allows](manifest.md#what-no-grant-allows)). |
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
| `h7.fs.watch(path, opts?, fn)` | `fs.read` | Batches of changes under a path; see [Programs, files, network and desktop](system.md#h7fswatch). |
| `h7.exec(program, args, { cwd?, timeout?, stdin? })` | `exec` | Run a program; returns `{ code, stdout, stderr, truncated, timed_out }`. `timeout` in milliseconds. At most 8 at once per plugin. |
| `h7.process.spawn(spec)` | `exec` | A program kept running, its output streamed to callbacks; see [h7.process](system.md#h7process). |
| `h7.http.request(req)` | `net` | An HTTP request; see [h7.http](system.md#h7http). |
| `h7.os.notify(n)`, `h7.os.clipboard.get()`, `h7.os.clipboard.set(text)` | `notify`, `clipboard` | Desktop notifications and the clipboard; see [h7.os](system.md#h7os). |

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

`h7.on("session_created", fn(info))` (needs `sessions = "read"`) is told of
every new session once it is listed, before its prompt is sent: `info` is `{
session, backend, cwd, model?, permission_mode?, prompt?, creator = { by =
"user"|"plugin"|"session", name? } }`. It runs in the background, so it
cannot change the first message; attach context from a `user_message` hook for
that. A session that comes back after a restart is not new.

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
| `h7.sessions.create({ backend, cwd, prompt?, permission_mode?, model?, role?, labels? })` | `drive` | Start a session, in any folder (the `fs` grants do not limit `cwd`). Only in a mode in which the agent asks, unless you granted the plugin the mode; Codex sessions need `permission_mode = "read-only"`. `model` must be one of the backend's models (as in `/model`); Codex takes any name until a first session has told H7 its models. |
| `h7.sessions.send(id, text, { from? })` | `drive` | Send a message; returns the turn number. With `from`, a message from that session, sent through AgentTunnel and recorded in both logs. Never refused because of the target's mode: it may be held for your approval instead (see [AgentTunnel](../tunnel.md#messages-into-sessions-that-do-not-ask)). |
| `h7.sessions.interrupt(id)`, `h7.sessions.close(id)` | `drive` | Control a session. |

```lua
-- start a helper agent, pass it a question, wait for its answer
local helper = h7.sessions.create({ backend = ctx.backend.name, cwd = ctx.cwd })
local turn = h7.sessions.send(helper, question, { from = ctx.session })
h7.sessions.wait(helper, { turn = turn })
h7.sessions.close(helper)
```

A chain of messages between sessions stops after 4 hops; a user's message
resets the count. A plugin sends at most 60 messages a minute (sessions created count too), counted
together with `h7.tunnel`. For asks, replies and inboxes use
[`h7.tunnel`](tunnel.md).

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

## h7.text

| Function | Description |
|---|---|
| `h7.text.html_to_text(html, { width?, links? })` | A page as readable text: `{ text, title? }`. Headings, lists, quotes and code stay as light Markdown (`# Title`, `- item`, `> quote`, `` `code` ``, `**strong**`, ```` ``` ```` around `<pre>`), tables as aligned columns; scripts, styles, navigation, footers, asides, buttons and forms go. Links stay Markdown links with the URL as the page writes it (relative URLs stay relative), or keep their text only with `links = false`. `width` (20 to 10000) wraps lines; by default they are not wrapped. At most 8 MiB of HTML. |

Native and offline (no grant): the conversion runs off the plugin's thread.
Test for it with `h7.has("text")`.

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
| `h7.has(feature)` | Whether this H7 has an optional feature: `fs_watch`, `process`, `http`, `rich_completion`, `mention`, `on_submit`, `libraries`, `plugin_calls`, `plugin_events`, `os_notify`, `os_clipboard`, `pick_text`, `ui_diff`, `ui_actions`, `ui_focus`, `ui_theme`, `jobs`, `tunnel`, `reasoning`, `resume`, `text`. |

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

Durable jobs that checkpoint their state and resume after a reload or a
server restart: `h7.job.define`, `start`, `list`, `get`, `cancel`, `wait`.
See [Long work: tasks, reloads and jobs](jobs.md).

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
| `cx.relay(from, to, text)` | Send a message from one session to another (through AgentTunnel) and return the answer. |
| `cx.label(session, labels)` | Label a session. |

When a workflow ends other than `done`, its running sessions are
interrupted. `close_sessions = true` closes them all after `on_end` has run.
Relays between workflow sessions count hops like any other: at most 4 per
chain.

### h7.mailbox

Inboxes kept as AgentTunnel boxes (see [h7.mailbox](tunnel.md#h7mailbox)).

| Function | Description |
|---|---|
| `h7.mailbox.open(name, { scope?, session? })` | A mailbox; `scope` is `global`, `project` (default) or `session`. |
| `box:post(to, body, { from? })` | Put a message in `to`'s inbox. |
| `box:take(to, n?)` | Take messages out: `{ id, from, body, at }`. |
| `box:peek(to)`, `box:count(to)` | Look without taking. |
| `box:wait(to, { timeout?, poll? })` | Wait until something arrives, then take it. `poll` is accepted and ignored: nothing polls. |

An inbox holds at most 200 messages, and the plugin needs the mailbox's
scope in its `memory` grant.

`h7.workflow` and `h7.mailbox` are H7's Luau standard library, embedded in
the binary and loaded into every plugin. They register nothing and are not
plugins. Workflows and tasks do not survive a plugin reload or a server
restart, but a reload never drops them silently (see
[the reload guard](jobs.md#named-tasks-and-the-reload-guard)); use a
[durable job](jobs.md#durable-jobs) for work that must survive.

## h7.ui

Panels, overlays, toasts, bars, pickers and custom transcript items. No
grant needed. See
[Plugin UI](ui.md) for widgets, keys, an example and the limits.

| Function | Description |
|---|---|
| `h7.ui.panel{ id, region, title?, order?, width?, height?, session?, widget, on_select?, on_submit?, on_cancel? }` | Create or replace a `sidebar` or `bottom` panel. |
| `h7.ui.update(id, widget)` | Replace a panel's widget; sends nothing when nothing changed. |
| `h7.ui.remove(id)` | Remove a panel. |
| `h7.ui.notify(text, { level?, timeout_ms? })` | A toast in every window. |
| `h7.ui.formatter(name, fn)` | While loading: how to show the plugin's custom item `name`. |
| `h7.ui.header(segments, opts?)`, `h7.ui.statusline(segments, opts?)` | The plugin's part of the top bar or the status line. |
| `h7.ui.pick(spec)` | An inline picker above the input, optionally with free text. |
| `h7.ui.prompt(spec)` | An input line above the input. |
| `h7.ui.clear(region, id?)` | Removes the plugin's header, status line or picker. |
| `ctx.overlay(spec)`, `ctx.notify(text, opts?)` | An overlay or a toast on the window that acted (commands and handlers). |
| `ctx.emit(name, data)` | Record a custom item in the session (commands and handlers). |
| `ctx.switch_session(id)` | Make the window that acted show another session (commands and handlers). |
