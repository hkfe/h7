# Programs, files, network and desktop

Plugin API 2 adds four ways to reach outside the sandbox: long-running
programs (`h7.process`), file watching (`h7.fs.watch`), HTTP (`h7.http`) and
the desktop (`h7.os`). Each needs a grant in `plugin.toml` (see
[plugin.toml and permissions](manifest.md)), and `net`, `notify` and
`clipboard` also need `api = 2` under `[plugin]`.

Test for a power before you use it, so the plugin still loads on an older H7:

```lua
if h7.has("process") then
    -- h7.process.spawn is there
end
```

The feature names are listed in the [API reference](api.md#h7plugin).

## h7.process

`h7.process.spawn(spec)` starts a program and keeps it running. Its output
comes to your callbacks on the plugin thread as it is printed, and its stdin
stays open for writing. Use it for test runners, dev servers and anything
that prints over time. `h7.exec` is still the simple way to run a program and
get its whole output at the end.

Grant: the program must be in `exec` (a name found on `PATH`, or an absolute
path).

```lua
local p = h7.process.spawn({
    cmd = "cargo",
    args = { "test", "--workspace" },
    cwd = ctx.cwd,
    mode = "lines",                      -- or "raw"
    stdout = function(line, info) h7.ui.update("tests", { type = "text", lines = { line } }) end,
    stderr = function(line, info) end,
    exit = function(result) h7.log.info("exit", result.code, result.killed) end,
})
p:write("input\n")
p:close_stdin()
local result = p:wait()                  -- { code, killed }
```

| Field | Meaning |
|---|---|
| `cmd` | The program. Must be granted in `exec`. |
| `args` | An array of strings. |
| `cwd` | The working directory. |
| `env` | Extra variables, a table of strings. `PATH`, `LD_*` and `DYLD_*` are refused: they would change what the granted program runs. |
| `mode` | `"lines"` (default): one call per line, without the line break. `"raw"`: chunks as they arrive. |
| `stdout`, `stderr` | `fn(data, info)`. `info.stream` is `"stdout"` or `"stderr"`; `info.partial` is true when a line was longer than 64 KiB and was cut into pieces. |
| `exit` | `fn({ code, killed })`, once both streams have ended and the program has exited. |

The handle has `id`, `pid`, `:write(data)` (at most 1 MiB per call),
`:close_stdin()`, `:kill()`, `:wait()` and `:running()`.

- A callback has 1 s. A slow callback slows the reader, so the program
  blocks on its pipe rather than filling memory.
- At most 4 processes run at once per plugin.
- Not while `init.luau` runs: start processes from a command, a timer, a
  task or a hook.
- A process is a whole process tree. It is killed by `:kill()`, when the
  plugin stops or reloads, and when the server stops.

## h7.fs.watch

`h7.fs.watch(path, opts?, fn)` calls `fn(events, info)` with batches of
changes under a path. Grant: `fs.read` covering the path.

```lua
local w = h7.fs.watch(ctx.cwd, { ignore = { "*.log" }, debounce_ms = 300 }, function(events, info)
    for _, e in events do
        h7.log.info(e.kind, e.path, e.from)
    end
    if info.overflow then
        h7.log.warn("too many changes; rescan")
    end
end)
-- later: w:close()
```

| Option | Default | Meaning |
|---|---|---|
| `recursive` | `true` | Watch the whole tree, or one directory level. |
| `ignore` | none | Globs relative to the path, at most 32. |
| `ignore_defaults` | `true` | Also ignore `.git` and `target`. |
| `debounce_ms` | `200` | How long changes are collected into one batch, 50 to 5000. |

- An event is `{ kind, path, from? }`; `kind` is `created`, `modified`,
  `removed` or `renamed` (`from` is the old path).
- A batch holds at most 1000 paths. More in one window are dropped and
  `info.overflow` is true: read the tree again.
- A path that a symlink leads out of the granted roots is dropped.
- The callback has 1 s, and runs one batch at a time; changes meanwhile go
  into the next batch.
- At most 8 watches per plugin. A watch ends with `:close()`, with the plugin
  and with the server.

## h7.http

`h7.http.request(req)` makes an HTTP request. The server makes it, never the
plugin. Grant: the host in `net`.

```toml
[plugin]
api = 2

[permissions]
net = ["api.github.com", "*.example.com", "127.0.0.1:11434"]
```

```lua
local r = h7.http.request({
    method = "GET",
    url = "https://api.github.com/rate_limit",
    headers = { Authorization = "Bearer " .. token },
    timeout = 10000,
})
-- r.status, r.headers (lower-case names), r.body, r.url (after redirects)
```

- Only `https`. Plain `http` is allowed only to `localhost`, `127.0.0.1` or
  `[::1]`, when they are listed.
- A host without a port means port 443, or port 80 for local `http`.
- `*.example.com` covers subdomains, never `example.com` itself.
- At most 5 redirects, each checked against the list. A redirect never goes
  from `https` to `http`, and `Authorization` and cookies are dropped when a
  redirect goes to another host.
- Limits per plugin: 8 MiB per request and response body, 30 s timeout by
  default (120 s at most), 4 requests at once, 120 a minute, 64 headers. No
  cookie jar, no proxy.
- Not while `init.luau` runs.

**Tokens.** H7 has no secrets store. Keep a token in a file in the plugin's
data folder (`<home>/plugin-data/<name>/token`) and read it with
`h7.fs.read` (`fs.read = ["{data}"]`). That folder never leaves the machine.
A token in `config.toml` works too, but `config.toml` belongs to your profile
and `h7 profile push` commits it. H7 never logs header values or bodies.

## h7.os

Desktop notifications and the clipboard. Grants: `notify = true`, and
`clipboard = "read"`, `"write"` or `"read-write"`.

```toml
[plugin]
api = 2

[permissions]
notify = true
clipboard = "read-write"
```

```lua
local r = h7.os.notify({ title = "Build", body = "done" })   -- r.ok, r.reason
h7.os.clipboard.set("text")
local c = h7.os.clipboard.get()                             -- c.text when c.ok
```

Each call returns `{ ok, text?, reason? }` and never raises for an outcome:
`reason` is `unsupported`, `failed`, `rate_limited`, `no_window` or
`timeout`. A missing grant or a bad argument raises.

- A window that can do OS actions does them where you are. Until the
  terminal window does them itself, the server does: through the desktop of
  the machine the server runs on, when it has one (not over SSH, not
  headless). With no window, the clipboard is never read.
- Windows shows a toast from the notification area; macOS uses `osascript`,
  `pbcopy` and `pbpaste`; Linux uses `notify-send` (or `gdbus`) and
  `wl-copy`/`wl-paste` or `xclip`/`xsel`. Without them the answer is
  `unsupported`.
- Limits per plugin: 3 notifications per 10 s and 30 an hour, 10 clipboard
  reads and 30 writes a minute; a title of at most 100 characters, a body of
  at most 500, 1 MiB of clipboard text.
