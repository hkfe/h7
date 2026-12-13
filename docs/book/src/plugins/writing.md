# Writing a plugin

## Where plugins live

```text
<home>/plugins/<name>/init.luau
```

`<home>` is `~/.h7` unless `H7_HOME` is set. The name is 1 to 32 characters
of `a-z`, `0-9`, `_` and `-`, starting with a letter or digit. A plugin can
split its code into modules next to `init.luau` and load them with
`require("./util")`; `require` never leaves the plugin's directory.

The server loads every enabled plugin when it starts, in name order. Each
registration (`h7.on`, `h7.command`, `h7.tool`, `h7.status`) happens while
`init.luau` runs; what a plugin registers is fixed until it is reloaded.

## A first plugin

Create `~/.h7/plugins/hello/init.luau`:

```lua
h7.command({ name = "hello", description = "Say hello in the transcript" }, function(args, ctx)
    ctx.notice("hello, " .. (args ~= "" and args or "world"))
end)
```

Load it into the running server:

```sh
h7 plugin reload        # picks up new directories
h7 plugin list
```

In the window, type `/hello H7`. A notice line appears: `· hello, H7`.

## The four calls

### `h7.on(event_type, fn)`

Calls `fn(event, ctx)` for every event of that type before it is recorded.
Use `"*"` for every type. What `fn` returns decides what happens:

| Return | Effect |
|---|---|
| `nil` | Pass the event on unchanged. |
| a table | Pass this changed event on instead. |
| `false` | Drop the event. |

Later plugins see what earlier ones produced. A hook cannot change an
event's `type`, `id` or `kind`, and cannot drop an approval request or an
answer: such a change is refused and logged, and the event goes on as the
plugin received it. A hook on `approval_resolved` may turn a user's allow
into a deny, never a deny into an allow. Interrupt, close and shutdown never
pass through plugins, and `notice` events have no hook.

```lua
h7.on("tool_call", function(event, ctx)
    h7.log.info(ctx.session .. " called " .. event.name .. " (" .. event.kind .. ")")
end)
```

### `h7.command(name, fn)`

Adds `/name`. Typing `/name some args` in the window calls `fn("some args",
ctx)`. Pass `{ name = ..., description = ... }` instead of a name to give
the command the line `/help` shows (at most 120 characters).

A plugin cannot register `/help` or any other built-in command, and a name
an earlier plugin holds is not available to a later one.

### `h7.tool(spec, fn)`

Adds a tool the agent can call. `spec` is `{ name, description,
input_schema }`, where `input_schema` is a JSON Schema. `fn(input)` returns a
string or a table (sent as JSON), or raises an error, which the agent sees as
the tool's error.

The agent sees the tool as `mcp__h7__<name>` (Claude Code) or `h7.<name>`
(Codex). Every call asks for approval first, with kind `plugin`. A session
started while no plugin tool existed has none: start a new session after
adding your first tool.

### `h7.status(fn)`

Adds one segment to the status line. `fn(ctx)` returns a short string (at
most 32 characters, first line only) or `nil` for no segment. It is called
when the session's state or usage changes.

## Permissions

The four calls above need no permission. To read or write files, run
programs, use the memory store or look at other sessions, add a
`plugin.toml` next to `init.luau`:

```toml
[permissions]
exec = ["git"]
```

The plugin then shows as `needs_approval` until you approve it (`a` in the
window's bar, or `h7 plugin approve <name>`). See
[plugin.toml and permissions](manifest.md).

## Budgets and faults

| Call | Budget |
|---|---|
| A hook, per event | 100 ms |
| A status function | 100 ms |
| A command | 10 s |
| A tool | 60 s |
| Loading `init.luau` | 2 s |

- A hook that raises or overruns passes the event on unchanged and counts a
  **fault**. After 5 faults the plugin is `failed` until `h7 plugin reload`.
- A plugin that raises while loading is not loaded; `h7 plugin list` shows
  why.
- A command's or tool's own error goes back to whoever asked and counts no
  fault.
- Whatever a plugin does, the server never waits for it longer than its
  budget.

## Managing plugins

```sh
h7 plugin list              # state, commands, tools; why a failed one failed
h7 plugin reload [name]     # start one (or all) again from their files
                            # (refused while it runs tasks or a command or tool
                            # call is in flight; --force cancels them)
h7 plugin jobs [name]       # durable jobs (h7.job): status, resumes, progress
h7 plugin jobs cancel <id>  # ask a job to end cancelled
h7 plugin disable <name>    # stop it and keep it off across restarts
h7 plugin enable <name>     # load it and keep it on
```

Disabled plugins are recorded in `<home>/plugins.json`.

In the window, `/plugins` does all of this without leaving it. The
**Installed** tab lists every plugin with its state, version, commands and an
available update: Enter shows the details, `a` approves (it shows the whole
permission list first and asks `y/n`), `e` and `d` enable and disable, `u`
updates and `r` removes after `y/n`. The **Browse** tab lists the plugins of
your registries' cached indexes, installed ones marked: `/` filters, `i`
installs, and a plugin that asks for permissions goes straight to the approval
question. `R` fetches the registries again (`h7 registry update`); what runs,
and any error, shows in the line under the list. `/plugins` is part of H7,
never a plugin: no plugin can open it or answer its questions.

If a plugin misbehaves badly, start the server without any plugin:

```sh
h7 server stop
H7_DISABLE_PLUGINS=1 h7 server start
```

## Logging and debugging

`h7.log.info(...)` (and `debug`, `warn`, `error`) writes to the server log.
Follow it while you work:

```sh
h7 server logs -f
```
