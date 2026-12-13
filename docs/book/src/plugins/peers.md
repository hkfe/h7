# Libraries, calls and events between plugins

Plugins can build on each other in three ways, all with plugin API 2
(`api = 2` under `[plugin]`):

- a **library** is a plugin whose `lib/` modules other plugins `require`;
- a plugin can **export** functions that other plugins **call**;
- a plugin can **emit** events that other plugins **hear**.

Nothing crosses between two plugins' Luau states but JSON. Test for these
with `h7.has("libraries")`, `h7.has("plugin_calls")` and
`h7.has("plugin_events")`.

## Libraries and `[dependencies]`

```toml
# <home>/plugins/review/plugin.toml
[plugin]
api = 2
version = "0.2.0"

[dependencies]
gitlib = "^1.2"
```

```lua
local git = require("@gitlib")          -- <gitlib>/lib/init.luau
local diff = require("@gitlib/diff")    -- <gitlib>/lib/diff.luau
```

- A requirement is `^1.2`, `~1.2.3`, `=1.2.3`, `>=1.0.0`, `*`, or a bare
  version (meaning `^`). Versions are `MAJOR.MINOR.PATCH` from the library's
  `[plugin] version`, with no pre-release suffix. At most 16 dependencies.
- Libraries load before the plugins that depend on them. A plugin whose
  dependency is missing, at the wrong version or not running is `blocked`
  (shown by `h7 plugin list`); a dependency cycle fails every plugin in it.
- `require("@lib")` resolves only inside a declared library's `lib/` folder.
  A library module runs in the caller's state, with the caller's grants:
  nothing is shared with the library plugin itself.
- A plugin that holds grants and depends on a library is approved together
  with the library's version: when the library changes version, you are
  asked to approve the plugin again.

## Calls

```lua
-- in plugin "gitlib"
h7.export("branch", function(args, ctx)
    -- ctx.caller is the calling plugin, ctx.depth how deep the call chain is
    return { name = current_branch(args.cwd) }
end)

-- in another plugin, with plugins = ["gitlib"] in plugin.toml
local b = h7.plugins.call("gitlib", "branch", { cwd = ctx.cwd }, { timeout = 2000 })
```

- `h7.export(name, fn)` only while loading; at most 32 exports; a name is
  letters, digits, `_` and `-`, at most 64.
- `h7.plugins.call(plugin, name, args?, opts?)` needs `plugins = ["<plugin>"]`
  in `plugin.toml`. It waits for the answer: 5 s by default, `opts.timeout`
  up to 60 000 ms. Arguments and results are JSON, at most 1 MiB each. Calls
  nest at most 4 deep.
- Errors: `not_found` (no such plugin or export), `failed` (the export
  raised), `timeout`, `limit` (the callee is busy), `exited` (it stopped).

## Events

```lua
-- in plugin "tests"
h7.emit("tests:finished", { passed = 214, failed = 0 })

-- in another plugin, with plugins = ["tests"]
h7.on("tests:finished", function(data, meta)
    -- meta.plugin == "tests", meta.name == "finished"
end)
```

- A plugin emits only under its own name: `<plugin>:<event>`, the event in
  `a-z`, `0-9`, `_`, `.` and `-`. Data is JSON, at most 64 KiB; at most 100
  events a second.
- Hearing another plugin's events needs `plugins = ["<plugin>"]`; a plugin
  hears its own freely. A handler has 100 ms, like an event hook.
- `h7.emit(name, data, { session = id })` also records the event in that
  session as a custom item (see [Custom transcript items](ui.md#custom-transcript-items)).
  That needs `sessions = "read"`, and the event name must be a valid custom
  item name.
