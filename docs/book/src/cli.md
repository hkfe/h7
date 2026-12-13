# CLI reference

```text
h7 [--idle-secs N] [--no-color] [--ascii] [--theme dark|light] [--session ID] [--backend NAME] [--dev]
h7 run [--backend NAME] [--cwd DIR] [--permission-mode MODE] [--reasoning] <PROMPT>
h7 attach [SESSION_ID] [--no-follow] [--reasoning]
h7 send <SESSION_ID> <TEXT> [--reasoning]
h7 ls [--all]
h7 close <SESSION_ID>
h7 approve <SESSION_ID> <APPROVAL_ID> [--deny]
h7 server run | start | status | stop [--close] | restart
h7 server logs [-f]
h7 plugin list [--json] | reload [NAME] [--force] | enable <NAME> | disable <NAME>
h7 plugin approve <NAME> [--yes] | deny <NAME>
h7 plugin jobs [NAME] | jobs cancel <ID>
h7 plugin logs <NAME> [-n N] [--follow]
h7 plugin test <DIR> [--filter TEXT] [--yes] | dev <DIR> [--yes] | types <DIR> [--force]
h7 plugin search <QUERY> | install [REGISTRY/]NAME[@VERSION]
h7 plugin update [NAME[@VERSION]] [--force] | remove <NAME> | sync [--force]
h7 profile init | status | clone <URL> | pull | push [-m MESSAGE]
h7 registry add <NAME> <URL> [--path DIR] [--branch B] | remove <NAME> | list | update [NAME]
h7 registry entry <NAME> <SOURCE> <COMMIT> --version V [--path DIR]
h7 config get [KEY] | set <KEY> <VALUE> | unset <KEY>
h7 theme list | dump [NAME]
h7 screensaver [--print] [--rows N] [--hour H] [--no-color] [--braille] [--sessions N] [--seed N]
```

Every command takes `-h`/`--help`. `h7 --version` (`-V`) prints the version.
Every command that needs a server starts one if none is running: the window,
`h7 run`, `ls`, `send`, `attach`, `approve`, `close`, `h7 plugin`, `h7 config`
and `h7 server start`. Sessions suspended by `h7 server stop` come back on
their next message. Only `h7 server status` and `h7 server stop` never start
one.

## h7

Opens the interactive window. See [Using the window](window.md).

| Flag | Default | Meaning |
|---|---|---|
| `--idle-secs N` | `300` | Seconds without input before the screensaver shows; `0` disables it. |
| `--no-color` | | No colours. Also when the `NO_COLOR` environment variable is set. |
| `--session ID` | | Attach to this session instead of the most recent one for the current directory. |
| `--backend NAME` | `claude` | Backend that new sessions in this window run on (`claude` or `codex`). |
| `--ascii` | | ASCII glyphs only. Also when `H7_ASCII` is set. |
| `--theme dark\|light` | detected | The colour variant. Also `H7_THEME`. |
| `--dev` | | Restart the window when its binary is rebuilt, attached to the same session. Also `H7_DEV=1`. |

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
| `--reasoning` | | Also print the agent's reasoning, dimmed, behind `∴`. `attach` and `send` take it too. |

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
| `⇠ <from>: ...`, `⇢ <to>: ...` | stdout | An AgentTunnel message received or sent (first line). See [AgentTunnel](tunnel.md). |
| `⇄ <from> → <to> (hop N): ...` | stdout | A relayed message in a log written before AgentTunnel. |
| `∴ ...` | stdout | The agent's reasoning, with `--reasoning` only. |
| `[exited N]` | stdout | The session exited. |
| `[plugin/name] ...` | stdout | A plugin's own item (first line). |

If the server stops while one of them is following a session, it exits 1
with `server connection closed`.

## h7 ls

Lists sessions: id, backend, state, working directory. A session the last
server stop suspended shows `suspended`: it comes back on its next message
(see [Resume](resume.md)). `--all` also lists the sessions closed for good,
from their files on disk. The server keeps at most 20 exited sessions in
memory; older ones are listed only with `--all`.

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
| `stop [--close]` | Stop the server. Sessions are suspended and come back with the next server; `--close` closes them for good. |
| `restart` | Stop the server, then start it again; sessions come back suspended. |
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
| `reload [NAME] [--force]` | Reload one plugin from its files, or every plugin when no name is given (picking up new and removed directories). A plugin with running tasks is not reloaded: the command lists them and exits 1, unless `--force`, which cancels them. See [the reload guard](plugins/jobs.md#named-tasks-and-the-reload-guard). |
| `enable <NAME>` | Load a plugin and keep it on across restarts. |
| `disable <NAME>` | Stop a plugin and keep it off across restarts. |
| `approve <NAME> [--yes]` | Approve the permissions a plugin asks for in its `plugin.toml`. Shows the list and asks `y/N`; `--yes` does not ask. |
| `deny <NAME>` | Refuse a plugin's permissions; it stays disabled. |
| `jobs [NAME]` | List the plugins' durable jobs, or one plugin's. `jobs cancel <ID>` asks a job to end cancelled. See [Durable jobs](plugins/jobs.md#durable-jobs). |
| `logs <NAME> [-n N] [--follow]` | A plugin's recent log lines; `--follow` keeps printing until Ctrl+C. |
| `test <DIR> [--filter TEXT] [--yes]` | Run a plugin folder's `tests/*.luau` against a throwaway server with the fake backend. |
| `dev <DIR> [--yes]` | Load a plugin from a folder until Ctrl+C, reloading it on every save; prints its log. |
| `types <DIR> [--force]` | Write `h7.d.luau`, Luau definitions of the plugin API, into a plugin folder. |
| `search <QUERY>` | Search the cached registry indexes by name and description. |
| `install [REGISTRY/]NAME[@VERSION]` | Install a plugin from a registry, pinned to a commit and verified by checksum. |
| `update [NAME[@VERSION]] [--force]` | Update installed plugins from the cached indexes; `--force` replaces a folder edited by hand. |
| `remove <NAME>` | Remove a plugin installed from a registry (its data in `plugin-data/` stays). |
| `sync [--force]` | Make `plugins/` match `plugins.lock`. |

See [Plugins](plugins/index.md), [Developing and testing](plugins/dev.md)
and [Profiles and registry](profiles.md).

## h7 profile and h7 registry

| Command | What it does |
|---|---|
| `h7 profile init` | Make `<home>/profile` a git repository holding `config.toml`, `plugins/` and `plugins.lock`. |
| `h7 profile status` | Where H7 reads its shareable files, and the profile's git state. |
| `h7 profile clone <URL>` | Clone a profile on a new machine. |
| `h7 profile pull` | Fetch and fast-forward; reports `plugins.lock` changes. |
| `h7 profile push [-m MESSAGE]` | Commit every change in the profile and push it. |
| `h7 registry add <NAME> <URL> [--path DIR] [--branch B]` | Add a registry and fetch its index. |
| `h7 registry remove <NAME>` | Remove a registry and its cached index. |
| `h7 registry list` | Registries and when each index was fetched. |
| `h7 registry update [NAME]` | Fetch the index of one registry, or of every one. |
| `h7 registry entry <NAME> <SOURCE> <COMMIT> --version V [--path DIR]` | Print an index entry for a plugin at a commit (for registry maintainers). |

See [Profiles and registry](profiles.md).

## h7 theme

`h7 theme list` lists the built-in themes and the theme files (`*` marks the
one in use); `h7 theme dump [NAME]` prints every token of a theme as a theme
file to start from.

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

Runs Conway's Game of Life full-screen; any key exits.

| Flag | Default | Meaning |
|---|---|---|
| `--print` | | Write a single frame to stdout instead of taking over the screen. |
| `--rows N` | `40` | Height of the printed frame in lines. |
| `--hour H` | current time | Use the colours for hour H (0 to 24). |
| `--no-color` | | Plain ASCII, no ANSI colour. |
| `--braille` | | Draw in braille dots, as the window's screensaver does, instead of `#`. |
| `--sessions N` | | Number of sessions to name in the caption. |
| `--seed N` | random | Seed of the random start, to get the same board again. |

## Environment variables

| Variable | Effect |
|---|---|
| `H7_HOME` | The H7 home directory (default `~/.h7`). Another value gives a completely separate server. |
| `NO_COLOR` | No colours in the window. |
| `H7_ASCII=1` | ASCII glyphs only. |
| `H7_THEME=dark\|light` | The colour variant. |
| `H7_CODEX_BIN` | The Codex executable to run instead of `codex` on `PATH`. |
| `H7_DISABLE_PLUGINS=1` | Set in the server's environment: start without loading any plugin. |

`h7 mcp-bridge` is an internal command: the agent CLI starts it to reach
AgentTunnel's tools and plugin tools. You never run it yourself.
