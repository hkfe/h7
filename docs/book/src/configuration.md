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

`<home>/config.toml` holds the values of plugin settings, one table per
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

H7's own settings are still flags and environment variables (above); the
file holds plugin settings only.
