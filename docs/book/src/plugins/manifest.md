# plugin.toml and permissions

A plugin that only watches events, adds commands, tools or status segments
needs no `plugin.toml` and loads as it is. A plugin that reads or writes
files, runs programs, looks at or drives other sessions, or uses the memory
store must say so in a `plugin.toml` next to its `init.luau`, and runs only
after you approve that list.

## The manifest

```toml
# <home>/plugins/git-branch/plugin.toml
[plugin]
description = "Shows the git branch in the status line"   # optional

[permissions]
fs = { read = ["{project}"], write = ["{data}"] }
exec = ["git"]
sessions = "read"
memory = ["project"]
network = false
```

| Key | Value | Grants |
|---|---|---|
| `fs.read`, `fs.write` | path prefixes | `h7.fs.read`, `list`, `exists` (read) and `h7.fs.write` (write) under these prefixes. |
| `exec` | program names (found on `PATH`) or absolute paths | `h7.exec` for these programs only. |
| `sessions` | `"none"` (default), `"read"` or `"drive"` | `read`: `h7.sessions.list`, `get`, `history`, `wait`. `drive`: also `create`, `send`, `interrupt`, `close`. |
| `memory` | any of `"global"`, `"project"`, `"session"` | `h7.memory.*` and `ctx.memory.*` in these scopes, and `h7.on("memory_changed", ...)`. |
| `network` | `false` | Reserved. There is no network API; `true` fails the load. |

Paths in `fs` may be absolute, start with `~/`, or start with a placeholder:

| Placeholder | Means |
|---|---|
| `{plugin}` | The plugin's own directory. |
| `{data}` | The plugin's data directory, `<home>/plugin-data/<name>/`, created on first use. |
| `{project}` | The session's project: the nearest ancestor of its directory that holds a `.git`, else the directory itself. |
| `{home}` | The H7 home (`h7.home`), such as `~/.h7`. |

Path grants are prefixes, not globs. Unknown keys fail the load, so a typo
never grants something by accident.

## Approving

A plugin with permissions does not run at all until you approve exactly the
list it asks for. `h7 plugin list` shows it as `needs_approval`.

- **In the window**, an approval bar shows the plugin's name and what it
  asks for, in plain lines such as `run git` or `read files in {project}`:
  `a` approves, `d` denies, `Esc` decides later.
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
  (`acceptEdits`, `bypassPermissions`, `dontAsk`, `full-access`, ...) raises
  `permission_denied`, through `ctx.set_mode` or `h7.sessions.create`. Only
  you pick those, with `/mode` or `--permission-mode`. A plugin also cannot
  `send` into a session you put in such a mode.
- **Relays** between sessions stop after 4 hops; a user's message resets the
  count. A send without `from` is limited to 120 per minute per plugin.
- **Programs** a plugin runs are killed with their whole process tree on
  timeout, when the calling job's budget ends or when the plugin stops. Each
  of stdout and stderr is capped at 1 MiB.
- No network access, no native code, no bytecode.

Plugins are still trusted code: any plugin can answer approvals through
`ctx.approve` in a hook, with no grant. Install only plugins you trust.
