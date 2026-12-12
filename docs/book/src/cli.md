# CLI reference

```text
h7 [--idle-secs N] [--no-color] [--session ID] [--backend NAME]
h7 run [--backend NAME] [--cwd DIR] [--permission-mode MODE] <PROMPT>
h7 attach [SESSION_ID] [--no-follow]
h7 send <SESSION_ID> <TEXT>
h7 ls
h7 close <SESSION_ID>
h7 approve <SESSION_ID> <APPROVAL_ID> [--deny]
h7 server run | start | status | stop | restart
h7 server logs [-f]
h7 plugin list [--json] | reload [NAME] | enable <NAME> | disable <NAME>
h7 plugin approve <NAME> [--yes] | deny <NAME>
h7 config get [KEY] | set <KEY> <VALUE> | unset <KEY>
h7 screensaver [--print] [--rows N] [--aspect R] [--hour H] [--no-color]
```

Every command takes `-h`/`--help`. `h7 --version` (`-V`) prints the version.
The window, `h7 run`, `h7 plugin`, `h7 config` and `h7 server start` start the server if
none is running. `ls`, `close`, `approve`, `attach` and `send` work on
existing sessions and do not start one: with no server running they report
an error.

## h7

Opens the interactive window. See [Using the window](window.md).

| Flag | Default | Meaning |
|---|---|---|
| `--idle-secs N` | `300` | Seconds without input before the screensaver shows; `0` disables it. |
| `--no-color` | | No colours. Also when the `NO_COLOR` environment variable is set. |
| `--session ID` | | Attach to this session instead of the most recent one for the current directory. |
| `--backend NAME` | `claude` | Backend that new sessions in this window run on (`claude` or `codex`). |

Exits 2 when there is no terminal to draw on.

## h7 run

Creates a session, prints its events until the first turn completes, and
exits. Prints `session <id>` to stderr first.

```sh
h7 run "explain the build" --backend codex --permission-mode read-only
```

| Argument / flag | Default | Meaning |
|---|---|---|
| `<PROMPT>` | | The first message to send. |
| `--backend NAME` | `claude` | Backend to run the session on. |
| `--cwd DIR` | current directory | Working directory for the session. |
| `--permission-mode MODE` | the backend's default | Permission mode passed to the backend. See [Permissions and modes](permissions.md). |

Exit status: 0 when the turn completes, 1 when it ends in error, 130 when
stopped with Ctrl+C.

## h7 attach

Replays a session's events from the start, then follows it live until it
exits or Ctrl+C.

| Argument / flag | Meaning |
|---|---|
| `[SESSION_ID]` | Session to attach to. Default: the most recently created one. |
| `--no-follow` | Exit after the replay instead of following live events. |

## h7 send

Sends a follow-up message to a session and prints the reply.

| Argument | Meaning |
|---|---|
| `<SESSION_ID>` | Session to send to. |
| `<TEXT>` | The message. |

Messages queue: one sent while the session is mid-turn waits until the turns
ahead of it finish, and `send` prints only its own turn. Exit 1 if that turn
ends in error. Ctrl+C interrupts the turn once its message has been printed;
before that, Ctrl+C stops waiting without interrupting anything and the
message stays queued.

`run`, `attach` and `send` print what the agent says as it is when their
output goes to a file or a pipe. On a terminal they write control characters
as escapes (`\u{1b}`, `\r`), so an agent cannot send terminal escape
sequences. Their output lines:

| Line | Stream | Meaning |
|---|---|---|
| assistant text | stdout | What the agent says. |
| `[tool] ...` | stdout | A tool call. |
| `[approval <id>] <tool> <input JSON>` | stdout | A pending approval. Answer it with `h7 approve`. |
| `[approved <id>]`, `[denied <id>]` | stdout | How an approval was answered. |
| `[notice] ...` | stdout | An info notice from H7 or a plugin. |
| `[warning] ...`, `[error] ...` | stderr | A warn or error notice. |
| `⊕ context from <plugin>: ...` | stdout | Context a plugin attached to the next message (first line). |
| `⇄ <from> → <to> (hop N): ...` | stdout | A message relayed from one session to another (first line). |
| `[exited N]` | stdout | The session exited. |
| `[plugin/name] ...` | stdout | A plugin's own item (first line). |

If the server stops while one of them is following a session, it exits 1
with `server connection closed`.

## h7 ls

Lists sessions: id, backend, state, working directory. The server keeps at
most 20 exited sessions in this list; older ones are forgotten (their logs
stay on disk).

## h7 close

Shuts a session's backend down.

| Argument | Meaning |
|---|---|
| `<SESSION_ID>` | Session to close. |

## h7 approve

Answers a session's pending approval.

| Argument / flag | Meaning |
|---|---|
| `<SESSION_ID>` | Session that asked for approval. |
| `<APPROVAL_ID>` | The approval's id, as printed in `[approval <id>] ...`. |
| `--deny` | Deny instead of approving. |

Exit 0 once the answer is recorded; 1 if the approval is not pending
(unknown, or already answered) or the session does not exist. The first
answer from any client wins.

## h7 server

| Subcommand | What it does |
|---|---|
| `run` | Run the server in the foreground (what auto-start spawns). |
| `start` | Start the server in the background if it is not running. |
| `status` | Show whether the server is running. |
| `stop` | Stop the server, closing every session. |
| `restart` | Stop the server, then start it again. |
| `logs [-f, --follow]` | Print the last 100 lines of the server's log; with `-f`, keep printing until Ctrl+C. |

A server started automatically inherits the environment of the client that
started it, including `PATH`. Later clients do not change it: after changing
`PATH` or other settings, run `h7 server restart`. Its working directory is
the H7 home.

Two servers started at the same moment for the same home end as one: the
second exits 1 with `an H7 server is already running`.

`h7 server logs` reads the log file, so it works whether or not a server is
running; it exits 1 if no server has ever run for the home.

## h7 plugin

| Subcommand | What it does |
|---|---|
| `list [--json]` | List plugins with their state (`loaded`, `needs_approval`, `failed`, `disabled`), commands and tools, and why a failed one failed. `--json` prints the server's answer as JSON. |
| `reload [NAME]` | Reload one plugin from its files, or every plugin when no name is given (picking up new and removed directories). |
| `enable <NAME>` | Load a plugin and keep it on across restarts. |
| `disable <NAME>` | Stop a plugin and keep it off across restarts. |
| `approve <NAME> [--yes]` | Approve the permissions a plugin asks for in its `plugin.toml`. Shows the list and asks `y/N`; `--yes` does not ask. |
| `deny <NAME>` | Refuse a plugin's permissions; it stays disabled. |

See [Plugins](plugins/index.md) and [plugin.toml and permissions](plugins/manifest.md).

> **Coming in v0:** `h7 plugin search | install | update | remove | sync`,
> `h7 profile` and `h7 registry`. See [Profiles and registry](profiles.md).

## h7 config

Reads and changes plugin settings in `<home>/config.toml`.

| Subcommand | What it does |
|---|---|
| `get [KEY]` | Show one setting, or every setting the loaded plugins declare. |
| `set <KEY> <VALUE>` | Set a setting, for example `h7 config set plugins.notes.limit 20`. |
| `unset <KEY>` | Remove a setting, so it returns to its default. |

`set` rewrites the whole file and does not keep comments. A `config.toml`
that does not parse is never overwritten: the defaults apply, and `set`
refuses until the file is fixed or removed. See [Configuration](configuration.md#configtoml).

## h7 screensaver

Runs the animated H7 logo full-screen; any key exits.

| Flag | Default | Meaning |
|---|---|---|
| `--print` | | Write a single frame to stdout instead of taking over the screen. |
| `--rows N` | `40` | Height of the printed frame in lines (at least 8). |
| `--aspect R` | detected | Height of a character cell divided by its width. Raise it if the circle looks tall, lower it if it looks wide. |
| `--hour H` | current time | Use the colours for hour H (0 to 24). |
| `--no-color` | | Plain ASCII, no ANSI colour. |

## Environment variables

| Variable | Effect |
|---|---|
| `H7_HOME` | The H7 home directory (default `~/.h7`). Another value gives a completely separate server. |
| `NO_COLOR` | No colours in the window. |
| `H7_CODEX_BIN` | The Codex executable to run instead of `codex` on `PATH`. |
| `H7_DISABLE_PLUGINS=1` | Set in the server's environment: start without loading any plugin. |

`h7 mcp-bridge` is an internal command: the agent CLI starts it to reach
plugin tools. You never run it yourself.
