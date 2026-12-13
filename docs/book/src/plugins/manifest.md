# plugin.toml and permissions

A plugin that only watches events, adds commands, tools or status segments
needs no `plugin.toml` and loads as it is. A plugin that reads or writes
files, runs programs, reaches the network or the desktop, looks at or drives
other sessions, uses the memory store or calls other plugins must say so in a
`plugin.toml` next to its `init.luau`, and runs only after you approve that
list.

## The manifest

```toml
# <home>/plugins/git-branch/plugin.toml
[plugin]
description = "Shows the git branch in the status line"   # optional
api = 2                                                   # plugin API it needs; 1 when absent
version = "1.0.0"                                         # optional, MAJOR.MINOR.PATCH

[permissions]
fs = { read = ["{project}"], write = ["{data}"] }
exec = ["git"]
sessions = "read"
memory = ["project"]
net = ["api.github.com"]          # api = 2
notify = true                     # api = 2
clipboard = "write"               # api = 2
themes = true                     # api = 2
plugins = ["gitlib"]              # api = 2

[dependencies]                    # api = 2
gitlib = "^1.0"
```

`[plugin] api` is the plugin API version the plugin needs. This H7 has API
2; a plugin that needs a newer one is refused with a message saying to
update H7. `net`, `notify`, `clipboard`, `themes`, `plugins` and `[dependencies]` need
`api = 2`.

| Key | Value | Grants |
|---|---|---|
| `fs.read`, `fs.write` | path prefixes | `h7.fs.read`, `list`, `exists`, `watch` (read) and `h7.fs.write` (write) under these prefixes. |
| `exec` | program names (found on `PATH`) or absolute paths | `h7.exec` and `h7.process.spawn` for these programs only. |
| `sessions` | `"none"` (default), `"read"` or `"drive"` | `read`: `h7.sessions.list`, `get`, `history`, `wait`, `h7.on("session_created")`; reading session inboxes and watching tunnel traffic. `drive`: also `create`, `send`, `interrupt`, `close`, `label`, and sending to sessions through `h7.tunnel`. |
| `memory` | any of `"global"`, `"project"`, `"session"` | `h7.memory.*` and `ctx.memory.*` in these scopes, and `h7.on("memory_changed", ...)`. |
| `net` | host patterns: `api.example.com`, `*.example.com`, `127.0.0.1:11434` | `h7.http.request` to these hosts (see [h7.http](system.md#h7http)). The old `network = true` fails the load: list the hosts instead. |
| `notify` | `true` or `false` | `h7.os.notify`. |
| `clipboard` | `"none"` (default), `"read"`, `"write"` or `"read-write"` | `h7.os.clipboard.get` and `set`. |
| `themes` | `true` or `false` | `h7.ui.theme.preview` and `set` (see [Themes](ui.md#themes)). Listing and reading the theme need nothing. |
| `plugins` | plugin names | `h7.plugins.call` to them, hearing their events, and sending to their `plugin:` inbox (see [Libraries, calls and events](peers.md)). |
| `[dependencies]` | library name = version requirement | `require("@<library>")`; the library loads first (at most 16). |

Paths in `fs` may be absolute, start with `~/`, or start with a placeholder:

| Placeholder | Means |
|---|---|
| `{plugin}` | The plugin's own directory. |
| `{data}` | The plugin's data directory, `<home>/plugin-data/<name>/`, created on first use. |
| `{project}` | The session's project: the nearest ancestor of its directory that holds a `.git`, else the directory itself. |
| `{home}` | The H7 home (`h7.home`), such as `~/.h7`. |

The placeholders and `~/` start a path; `{project}` and `{home}` are
expanded when a call is checked.

Path grants are prefixes, not globs. Unknown keys fail the load, so a typo
never grants something by accident.

## Approving

A plugin with permissions does not run at all until you approve exactly the
list it asks for. `h7 plugin list` shows it as `needs_approval`.

- **In the window**, an approval bar shows the plugin's name and what it
  asks for, in plain lines such as `run git` or `read files in {project}`:
  `a` approves, `d` denies, `Esc` decides later. `/plugins` lists every
  plugin waiting for approval; `a` there shows the full list and asks `y/n`.
- **From a script**: `h7 plugin approve <name>` shows the list and asks
  `y/N` (`--yes` skips the question); `h7 plugin deny <name>` refuses it and
  keeps the plugin disabled.
- **Any change to the list asks again**, even a narrower one.
- Approvals are stored per machine in `<home>/plugins.json`.

A call outside the grant raises an error with code `permission_denied`.

## What no grant allows

Some rules hold whatever a plugin's `plugin.toml` says:

- **Permission modes.** A plugin can only put a session in a mode in which
  the agent asks before it edits a file or runs a command: Claude Code
  `default` or `plan`; Codex `read-only` or `plan`. Any other mode
  (`acceptEdits`, `auto`, `bypassPermissions`, `dontAsk`, `full-access`, ...)
  raises `permission_denied`, through `ctx.set_mode` or
  `h7.sessions.create`, unless you listed it in the plugin's `allow_modes`
  in `config.toml` (see [Configuration](../configuration.md#granting-a-plugin-a-mode-that-never-asks)).
  Only you pick those modes, with `/permissions` or `--permission-mode`.
- **Messages into sessions that do not ask** are held for your approval
  unless you can be taken to have accepted them (see
  [AgentTunnel](../tunnel.md#messages-into-sessions-that-do-not-ask)).
- **Hops.** Messages between sessions stop after 4 hops; a user's message
  resets the count. A plugin sends at most 60 messages a minute.
- **Tunnel approvals.** No hook can allow an agent's AgentTunnel tool call
  or a held message; only you can (or your `[tunnel] auto_approve`).
- **Programs** a plugin runs are killed with their whole process tree on
  timeout, when the calling job's budget ends or when the plugin stops. Each
  of stdout and stderr is capped at 1 MiB.
- Network access only to the hosts in `net`, made by the server; no native
  code, no bytecode.

Plugins are still trusted code: any plugin can answer approvals through
`ctx.approve` in a hook, with no grant. Install only plugins you trust.
