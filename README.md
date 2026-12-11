# H7

H7 is a coding-agent CLI written in Rust. It does not talk to model APIs
itself: it wraps existing agent CLIs (Claude Code first) and puts one server
and a common client protocol on top of them. A plugin host is planned on top
of those; it does not exist yet.

One H7 server runs per machine (per H7 home). It owns the sessions and the
backend processes; `h7` commands are thin clients that talk to it over a local
socket (a Unix socket, or a named pipe on Windows) with newline-delimited
JSON-RPC 2.0. A session therefore outlives the terminal that started it, and
any number of clients can watch the same session at once.

## Build and install

Requires a recent stable Rust (edition 2024; developed with 1.95).

```
cargo build                    # debug build: target/debug/h7
cargo install --path crates/h7 # installs `h7` into ~/.cargo/bin
```

The `claude` backend needs the Claude Code CLI (`claude`) on `PATH`.

## Commands

```
h7 run [--backend claude] [--cwd DIR] [--permission-mode MODE] <PROMPT>
h7 attach [SESSION_ID] [--no-follow]
h7 send <SESSION_ID> <TEXT>
h7 ls
h7 close <SESSION_ID>
h7 approve <SESSION_ID> <APPROVAL_ID> [--deny]
h7 server run|start|status|stop|restart
h7 screensaver [--print] [--rows N] [--aspect R] [--hour H] [--no-color]
```

- `h7 run` creates a session, prints its events until the turn completes and
  exits 0 (1 if the turn ended in error). It prints `session <id>` to stderr
  first. It starts the server if none is running.
- `h7 attach` replays a session from the start, then follows it live until it
  exits or Ctrl+C. Without an id it picks the most recently created session.
  `--no-follow` exits after the replay.
- `h7 send` sends a follow-up message to a session and prints the reply.
  Sends queue: a message sent while the session is mid-turn waits on the
  server until the turns ahead of it finish, and `send` prints only its own
  turn (exit 1 if that turn ends in error). Ctrl+C interrupts the turn once its
  message has been printed; before that, Ctrl+C stops waiting without
  interrupting anything, and the message stays queued (or its turn runs).
- `h7 ls` lists sessions: id, backend, state, working directory.
- `h7 close` shuts a session's backend down.
- `h7 approve` answers a pending approval (see below): it approves, or denies
  with `--deny`. Exit 0 once the answer is recorded; 1 if the approval is not
  pending (unknown, or already answered) or the session does not exist.
- `h7 server run` runs the server in the foreground (this is what auto-start
  spawns); `start` starts it in the background if needed, `status` reports on
  it, `stop` shuts it down (closing every session), `restart` does both.

  A server started automatically (by `run`, `start` or any command that
  needs one) inherits the environment of the client that started it,
  including the `PATH` it uses to find `claude`. Later clients do not change
  it: after changing `PATH` or other settings, `h7 server restart`. Its working
  directory is the H7 home.
- `h7 screensaver` runs the animated H7 logo full-screen; any key exits.
  `--print` prints a single frame.

### Approvals

A backend can ask permission before it acts. The request reaches every client
attached to the session; `run`, `attach` and `send` print it as
`[approval <id>] <tool> <input as JSON>`, for example
`[approval a1] shell {"command":"echo hi"}`. Any client can answer it with
`h7 approve <session> <id> [--deny]`. The first answer wins: the server
records it as `[approved <id>]` or `[denied <id>]`, which every client sees
exactly once, passes it to the backend, and refuses later answers. Interrupting
the turn, or the session exiting, denies every approval still pending. `ls`
does not show pending approvals yet; `session.list` reports how many each
session has (`pending_approvals`).

With the Claude Code backend, every permission prompt the CLI would show in a
terminal becomes an approval, for example
`[approval <id>] Write {"content":"hi","file_path":"...\\probe.txt"}`: by
default (no `--permission-mode`) Claude Code asks before editing files or
running commands, and reads in the working directory need no answer. The turn
waits until someone answers; a denial is passed to Claude as "denied by user".
`--permission-mode` changes what Claude Code asks about (`acceptEdits`,
`plan`, ...); `bypassPermissions` and `dontAsk` never ask, so no approval
appears in those modes.

If the server stops while `run`, `attach` or `send` is following a session,
the command exits with status 1 and reports `server connection closed`.

## Files

Everything lives in the H7 home: `$H7_HOME` if set, otherwise `~/.h7`.

- `server.lock`: taken by clients while they start the server, so that
  concurrent commands start exactly one.
- `h7.sock` (Unix): the server's socket. On Windows the server listens on the
  named pipe `\\.\pipe\h7-<username>-<hash of the user name>` instead (with
  a hash of the home's path appended when `H7_HOME` is set, so every home gets
  its own pipe).
- `logs/server.log`: the server's log.
- `sessions/<id>.jsonl`: one file per session, one `{"seq": N, "event": ...}`
  line per event.

Setting `H7_HOME` to another directory gives a completely separate server.

## Tests

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests never touch `~/.h7` or a running server: each one uses its own
temporary `H7_HOME`. They use an in-process scripted backend, `fake`, which the
server registers only when it runs with `H7_ENABLE_FAKE_BACKEND=1`; no test
starts the real `claude` CLI. CI runs the same three commands on Windows,
Linux and macOS.

## Current limits

This is milestone 1, the core slice:

- One real backend: Claude Code.
- No interactive UI yet: commands print plain text.
- No plugins yet.
- Every session keeps its backend process running until `h7 close <id>` or
  `h7 server stop`; nothing reaps idle sessions yet.
- Sessions are not restored after a server restart: the `.jsonl` logs are
  only written, never read back, for now.
