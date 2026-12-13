# Configuration

Everything H7 keeps lives in one directory, the **H7 home**: `$H7_HOME` if
set, otherwise `~/.h7` (on Windows, `.h7` in your user profile directory).

## The H7 home

```text
~/.h7/
  server.lock          lock taken while a server starts, so only one comes up
  h7.sock              the server's socket (Unix; Windows uses a named pipe)
  logs/server.log      the server's log
  sessions/<id>.jsonl  one file per session, one event per line
  plugins/             your plugins, one directory each (made by you, never by H7)
  plugins.json         disabled plugins and approved permission lists
  config.toml          plugin settings
  memory/              the memory store plugins use (global.json, project/, session/)
  plugin-data/<name>/  a plugin's own data directory ({data}), created on first use
  profile/             optional: when this folder exists, config.toml and plugins/ are read from it
```

- **`server.lock`**: a client holds it while it starts a server, until that
  server accepts connections; a server started by hand holds it while it
  binds. Concurrent starts end with exactly one server.
- **The socket**: `h7.sock` on Linux and macOS. On Windows the server listens
  on the named pipe `\\.\pipe\h7-<username>-<hash>`; when `H7_HOME` is set,
  a hash of the home's path is added, so every home gets its own pipe.
- **`logs/server.log`**: `h7 server logs [-f]` prints its end. It is not
  rotated yet.
- **`sessions/<id>.jsonl`**: each line is `{"seq": N, "event": {...}}`. The
  log is complete even when the window has dropped old items.
- **`plugins/`**: see [Plugins](plugins/index.md). A fresh home has none.
- **`plugins.json`**: written by `h7 plugin enable`, `disable`, `approve` and
  `deny`. Approvals are per machine.
- **`memory/`**: see [Memory](plugins/api.md#memory). Session entries are
  deleted when their session exits.
- **`profile/`**: the shareable files, see below.

### The profile folder

`config.toml` and `plugins/` are the **shareable** files: the ones you may
want on every machine. When a directory named `profile` exists in the home,
H7 reads them from there, so `<home>/profile/config.toml` and
`<home>/profile/plugins/`; without one, from the home itself. It is one or
the other, never a mix: once `profile/` exists, a `config.toml` or `plugins/`
directly in the home is ignored. `h7 config set` and `unset` write to the
same place H7 reads from.

Everything else stays in the home and is machine-only: sessions, logs, the
memory store, plugin data and `plugins.json`, so plugin approvals are never
shared. The server decides where to read once, when it starts; after
creating or removing `profile/`, run `h7 server restart`.

You can keep `profile/` in a git repository yourself. Commands that manage it
for you are planned; see [Profiles and registry](profiles.md).

On Unix the home is made `0700` and the socket `0600`. On Windows the pipe
is owned by your user with an access list that names nobody else. See the
[Security model](security.md).

## Several homes

`H7_HOME` set to another directory gives a completely separate server, with
its own sessions and plugins:

```sh
H7_HOME=/tmp/h7-scratch h7          # a throwaway server
H7_HOME=/tmp/h7-scratch h7 server stop
```

## H7 settings

H7's own settings are flags and environment variables:

| Setting | How |
|---|---|
| Home directory | `H7_HOME` |
| Backend for new sessions | `h7 --backend`, `h7 run --backend` |
| Permission mode | `h7 run --permission-mode` |
| Colours | `--no-color`, `NO_COLOR` |
| Screensaver delay | `h7 --idle-secs` |
| Codex executable | `H7_CODEX_BIN` |
| Start without plugins | `H7_DISABLE_PLUGINS=1` in the server's environment |

The server reads its environment once, when it starts. After changing one of
these variables, run `h7 server restart`.

## config.toml

`<home>/config.toml` (or `<home>/profile/config.toml`, see
[The profile folder](#the-profile-folder)) holds the values of plugin settings, one table per
plugin. A plugin declares its settings (name, type, default, description)
while it loads; you change the values.

```toml
# <home>/config.toml

[plugins.notes]
limit = 20
style = "short"
```

```sh
h7 config get                            # every setting of the loaded plugins
h7 config get plugins.notes.limit
h7 config set plugins.notes.limit 20
h7 config unset plugins.notes.limit      # back to the default
```

- The server reads the file again whenever it changes, so a hand edit or
  `h7 config set` takes effect without a restart.
- `h7 config set` rewrites the whole file and does not keep comments.
- A `config.toml` that does not parse is never overwritten: the defaults
  apply, and `h7 config set` refuses until the file is fixed or removed.
- A stored value of the wrong type reads as the default.

H7 itself reads a few more tables from the same file:

| Key | Default | Meaning |
|---|---|---|
| `theme` | `"ember"` | The window's theme (see [Themes and glyphs](window.md#themes-and-glyphs)). |
| `[tools] close`, `fold_batches`, `keep_failures_open`, `keep_edits_open` | `"next"`, `true`, `true`, `false` | How the window folds tool calls (see [Tool calls](window.md#tool-calls)). |
| `[tools] live_lines` | `3` | Lines of live output under a running call, 0 to 50 (see [Live tool output](live.md)). |
| `[reasoning] show` | `"fold"` | The agent's reasoning: `"fold"`, `"full"` or `"hide"`. |
| `[keys]` | | Key bindings (below). |
| `[sessions] resume` | `"lazy"` | Which suspended sessions respawn when the server starts: `"lazy"`, `"eager"` or `"off"` (see [Resume](resume.md)). |
| `[backends.codex] ephemeral` | `false` | Codex threads Codex does not keep; such sessions cannot resume the agent's own history. Read at server start. |
| `[tunnel] auto_approve` | `[]` | AgentTunnel tool classes H7 approves itself: `"read"`, `"send"` (see [AgentTunnel](tunnel.md#approvals)). |
| `[tunnel] trust_unasked` | `false` | Let sessions start each other's turns in modes that do not ask (see [AgentTunnel](tunnel.md#messages-into-sessions-that-do-not-ask)). |
| `[plugins.<name>] allow_modes` | | Modes that never ask that one plugin may use (below). |

`[tunnel]`, `allow_modes` and the other keys outside a plugin's own settings
are yours: no plugin can write them, and `h7 config set` only changes plugin
settings.

### Keys

`[keys]` binds keys of the window to actions, and `"none"` frees a default
(F1 or Ctrl+O; Enter, Esc, Ctrl+C, Tab, Shift+Tab, the arrows, PageUp and
PageDown are fixed). `emacs = true` binds the text-editing keys at once
(ctrl+a, ctrl+e, ctrl+u, ctrl+k, alt+b, alt+f, ctrl+left, ctrl+right,
alt+backspace). Changes apply at once in every open window; F1 lists the keys
in use.

```toml
[keys]
emacs = true
"ctrl+n" = "new_session"
"ctrl+s" = "sessions"
"alt+up" = "prev_session"
"f1" = "none"
```

The actions: `help`, `expand_all`, `new_session`, `sessions`,
`close_session`, `prev_session`, `next_session`, `quit`, `newline`,
`history_search`, `line_start`, `line_end`, `kill_to_start`, `kill_to_end`,
`kill_word_back`, `word_left`, `word_right`, `bottom`, `browse`,
`prev_prompt`, `next_prompt` and `focus_panels`.

### Granting a plugin a mode that never asks

`allow_modes` in a plugin's table lets that plugin, and no other, start
sessions in the listed modes or switch sessions to them, and have its
messages run in sessions in those modes without being held for your approval
(`bypassPermissions` and Codex's `full-access` grant each other). Only you
can write it, by hand: no plugin can declare it as a setting, and `h7 config
set` refuses it. Each session started this way says so in its transcript.

```toml
[plugins.review]
allow_modes = ["bypassPermissions"]
```

> **Warning.** In these modes the agent edits files and runs commands
> without asking anyone. Grant it only to a plugin whose code you have read
> and trust as much as yourself.
