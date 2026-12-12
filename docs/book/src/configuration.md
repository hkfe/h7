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
  plugins.json         which plugins are disabled (written by h7 plugin enable/disable)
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

## Settings today

H7 has no configuration file yet. Settings are flags and environment
variables:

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

> **Coming in v0.** This section describes the planned design.

`<home>/config.toml` will hold H7's settings and the settings plugins
declare, one table per plugin:

```toml
# <home>/config.toml

[plugins.example]
greeting = "hello"
```

- `h7 config get` lists every setting the loaded plugins declare;
  `h7 config set <key> <value>` and `h7 config unset <key>` change one.
- A plugin declares a setting with `h7.setting(key, { type, default,
  description })` and reads its value.
- With a [profile](profiles.md), `config.toml` moves into `<home>/profile/`
  and travels with it; machine-only state never does.
- Window settings from the redesign: `theme` (`dark` or `light`),
  `accent = "fixed:#RRGGBB"` to pin the accent colour, `reduced_motion` and
  `bell`.
