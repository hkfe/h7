# H7 hot reload (2026-12-13)

Goal: iterate on how H7 looks and behaves without restarting it. Edit a
theme, a UI plugin or H7 itself, and every attached TUI shows the change
within about 200 ms, on the same sessions. This covers the three layers:
themes, plugins, and the core (client and server binaries). What is built
is marked **done**; the rest is the plan.

## Common piece: file watching (done)

`h7_server::file_watch`, used by the server and the TUI alike:

- `watch(targets, tx)`: the `notify` crate (ReadDirectoryChangesW on
  Windows, inotify on Linux, FSEvents on macOS). Every path an event names is
  sent on a channel; reads are dropped. Missing directories are created.
- `Debounce`: an editor save is several events and a `git checkout` is
  hundreds. A batch goes out once the files have been quiet for 100 ms, and
  at the latest 500 ms after its first event. It is pure (time is passed in),
  and `debounced` is the async loop around it, fed by any channel, so tests
  inject events under tokio's paused clock instead of touching the disk.

Measured on Windows 11: a theme save is on screen ~110 ms later.

## Themes (done)

- Files: `$H7_HOME/themes/<name>.toml`, picked by `theme = "<name>"` at the
  top of `config.toml`; `ember` (built in) by default. Any token by name
  (`fg.user = "#f4f6ff"`); `[dark]` / `[light]` tables for one background;
  `extends = "<theme>"` for what is left out (`ember` when unnamed). Tokens:
  see `tokens!` in `crates/h7/src/tui/theme.rs` (one line adds one).
- A file with any mistake (bad TOML, unknown token, bad colour, missing base,
  an `extends` loop) is refused whole: the last good theme stays, and the
  status rule says why (`theme: mine.toml: \`fg.usr\`: unknown token`).
- 24-bit colours fall back to the nearest of 256, or to the 16 ANSI colours
  by hue, from the existing capability detection plus `TERM`.
- `h7 theme list` (`*` marks the one in use, with each file's error) and
  `h7 theme dump [name]` (every token, as a file to start from).

**Who watches: each TUI, not the server.** Theme files are on the same
machine as every client, and turning a theme into colours is already the
client's job (dark or light background, colour depth, the hour's accent).
A server push would add a protocol notification and capability, a round
trip, and a second copy of the token table in the server, for no gain. Each
TUI runs one watcher on `themes/` and on the home directory (for
`config.toml`, which is replaced by rename, so the file itself cannot be
watched). When themes can be computed by Luau (the look doc's "later"),
that changes: the server will own the resolved theme and push it as
`theme.changed` behind a `themes` capability, and clients stop watching.

## Plugins (done)

- The server watches `$H7_HOME/plugins` recursively. A batch is mapped to
  plugin names: a plugin directory that appeared or went, or any `*.luau`
  or `plugin.toml` inside one. Other files (data a plugin writes next to
  its code, editor swap files) reload nothing, so a plugin cannot loop on
  its own writes.
- Each touched plugin goes through the existing `reload(name)`: commands,
  tools, keys, hooks and settings are rebuilt and `command.changed` is
  pushed; sessions are not touched (the chain swap is atomic for events in
  flight). A toast says `plugin <name> reloaded`.
- **A failed reload keeps the running version** (for every reload, `h7
  plugin reload` too): if the new `init.luau` does not compile, raises or
  runs out of budget, or `plugin.toml` does not parse, the old instance stays
  in the chain, its panels are put back exactly as they were (the new
  version may have drawn some before it failed), its info stays `loaded`
  with `reload failed, the running version stays: <error>` in `detail`, and
  a warning toast says the same. A plugin that was not running fails as
  before. A changed permission set still stops it until approved.
- On success the new version's panels replace the old ones; panels the old
  version had and the new one did not draw in `init.luau` are removed
  (unless something redrew them since).
- `h7 plugin reload [name]` already existed and keeps working.
- Off with `H7_NO_WATCH=1`. In-process test servers leave it off
  (`ServerConfig::watch_plugins`), so tests that place files and reload by
  hand stay deterministic.

Limits: plugin state in Lua memory is lost on reload (as with `h7 plugin
reload`); `h7.memory` survives. Nothing persists open overlays.

## Core: the client (done: `h7 --dev`)

The TUI is thin: all state is in the server, so replacing it costs a
reconnect and a replay of the session's events.

`h7 --dev` (or `H7_DEV=1`) starts a launcher that runs the UI as a child
from a copy of the binary. The child watches the real binary; when a build
changes it (300 ms quiet), it hands the id of the session on screen to the
launcher and exits; the launcher starts a fresh copy with `--session <id>`.
The copy is there because Windows refuses to replace a running .exe; for
the same reason the launcher renames its own executable aside on Windows
and puts a copy back, so `cargo build` succeeds while it runs. A loop is
then: `cargo watch -x build` in one terminal, `h7 --dev` in another.

Not reloaded this way: the server (below). A server auto-started by a dev
child runs from that child's copy, which is left in the temp directory
until the server stops.

## Core: the server (design)

The server owns sessions, and each session owns an agent CLI child process
(`claude`, `codex app-server`) speaking over its stdin/stdout. Replacing
the server binary means a new process must take over those sessions.

### Options

1. **Serialise and respawn with resume.** The old server writes each
   session's state (id, backend, cwd, mode, model, labels, turn counter,
   pending queue, the backend's own session id) next to the event log it
   already appends (`sessions/<id>.jsonl`), stops its children, and exits;
   the new server reads it and respawns each CLI with resume
   (`claude --resume <backend_session_id>`, Codex `thread/resume` on a
   non-ephemeral thread). Clients reconnect and resubscribe from their last
   seq. Portable, and the same code gives "sessions survive a crash or a
   reboot". Cost: a turn in flight is interrupted (it can be marked and
   offered for retry), pending approvals are re-asked, the CLI's warm
   context and prompt cache are rebuilt by the CLI from its own transcript.
2. **Hand the handles over.** The old server passes the children's pipes
   (and the listening socket) to the new one: `SCM_RIGHTS` on Unix,
   `DuplicateHandle` into the new process on Windows, plus a serialised
   snapshot of everything in memory. Nothing is interrupted, but every
   in-memory structure (turn state, approval maps, the conform stage, the
   MCP bridge connections, job objects and process groups) must be
   serialisable and re-adoptable, and it is two platform-specific paths to
   get right. High risk for the gain.
3. **A long-lived backend host.** Split the process: a small `h7 host`
   that only owns the agent CLI processes and their raw byte streams (no
   logic, rarely changes), and the server proper, which connects to it and
   can be replaced at will. The host buffers output while no server is
   attached. Clean in the end, but it moves a process boundary through the
   middle of the session code and adds a second IPC protocol to version.

### Recommendation: option 1

It is the only one that also buys crash and reboot survival, which H7
needs anyway; it reuses the event log the server already writes; and it is
the same on every platform. The interrupted turn is acceptable for a
deliberate upgrade (the server waits for idle sessions by default, with a
`--now` to cut turns). Option 3 stays open if interruption-free upgrades
ever matter; option 1's session snapshot is a prerequisite for it anyway.

### Work for option 1

1. Session snapshot: a `SessionSnapshot` (serde) written atomically at each
   state change, with the backend's resume token (`backend_session_id` for
   Claude; Codex threads made non-ephemeral when a snapshot is wanted).
2. `Backend::resume(snapshot)` per backend, beside `spawn`, with
   conformance tests against the recorded fixtures (never the real CLIs).
3. Server start: load snapshots, respawn sessions lazily (on the first
   subscribe or send) or eagerly behind a setting; replay the event log
   into memory; mark turns that were in flight as interrupted.
4. `server.upgrade` request (and `h7 server upgrade`): wait for idle (or
   `--now`), write snapshots, stop children, then exec the new binary on
   Unix / spawn it and exit on Windows; the start lock already serialises
   the two servers on the socket.
5. Clients: on disconnect, retry the connection for a few seconds and
   resubscribe from the last seq instead of showing "disconnected"
   (capability `reconnect`, so older servers keep today's behaviour).
6. `--dev` for the server: watch the binary as the client does and run
   step 4 on change.
