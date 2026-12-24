# h7-qa

A scripted QA client for `h7-server`. Run TOML scenarios or drive the
server from stdin with [`repl`](#repl). It is never installed or released.

```
cargo build --locked -p h7-server -p fake-claude -p h7-qa -j 2
target/debug/h7-qa run protocol/conformance qa/scenarios/smoke
target/debug/h7-qa run qa/scenarios/smoke/open-send.toml --keep --json
```

- `--server BIN`: the `h7-server` to run (default: the one next to
  `h7-qa`). fake-claude is found next to it, or through `H7_FAKE_CLAUDE`.
- `--filter TEXT`: only scenario files whose path contains `TEXT`.
- `--json`: one JSON line per scenario: `name`, `passed`, `ms`, and on a
  failure `failure.step`, `why`, `expected`, `got_last` (the client's last
  five messages) and `log_last` (the end of `server.log`).
- `--keep`: keep a failed scenario's temp folder and print its path.

It exits 0 when every scenario passed, 1 when one failed, 2 on bad usage.

## REPL

`h7-qa repl [--home DIR] [--client NAME]... [--server BIN]` reads one
request or directive per line. Quote the heredoc delimiter so the shell
leaves `$WORK` and saved values alone.

```sh
target/debug/h7-qa repl --client a --client b <<'EOF'
# Open a thread from a, then attach b to the same thread.
{"type":"session.open","cwd":"$WORK"}
#wait {"type":"ok","result":{"session":{"session_id":"*"}}} 5000
#save sid result.session.session_id
#client b
{"type":"session.open","session_id":"${sid}","cwd":""}
#wait ok 5000
{"type":"session.send","session_id":"${sid}","text":"ping"}
#wait {"type":"event","event":{"kind":"text","text":"pong"}} 5000
EOF
```

Each client connects and says hello. The first is current, or `a` if
you gave no names. Every server message, including `hello_ok`, goes to
stdout as one JSON line. With multiple clients each line starts with
the client name and a tab.

- A JSON object sends a request. The REPL adds an `id` if missing.
  Use `$WORK` for the temporary chat folder, where fake-claude replays
  the same `text.jsonl` fixture as `run`.
- `#client NAME` switches to another client opened with `--client`.
- `#wait ok 5000` and `#wait {"type":"ok"} 5000` both wait up to five
  seconds for an `ok`. A wait uses the scenario subset matcher and
  consumes messages through the match on this client only. Messages
  already printed since its last match count too.
- `#save NAME PATH` takes a dotted path from the last match. Use
  `"${NAME}"` in later requests or waits, across clients. A whole value
  keeps its JSON type. Inside a longer string it becomes text.
- `#sleep MS` pauses input while messages keep printing. Blank lines
  and lines starting with `# ` are ignored.

EOF closes the clients, stops any server the REPL started and exits 0.
A failed wait reports the last messages on stderr and exits 1. Bad JSON,
unknown directives and invalid arguments exit 2. On failure the REPL
keeps its server's temp folder and prints the path on stderr.

## Record

```
h7 debug --conn 3 --out trace.jsonl          while the bug happens
h7-qa record trace.jsonl --conn 3 --name my-bug
```

`record` turns what one client did in a recording into a scenario: each
request it sent is a `send` step, in order (not its `hello`, which h7-qa
says itself, nor `debug.*`). The folder of its first `session.open`
becomes `$WORK`; the thread ids replies gave are saved as `$s1`, `$s2`
and used where later requests named them; a request that failed expects
the same `error` code; and after a request whose thread's turn ended, a
step waits for that `turn_ended`. `--conn` may be left out when one
connection sent requests.

It refuses a recording that lost records, a `--redact`ed one, a request
with no reply, a request in another folder than the first chat's, and
text a scenario would read as a saved value (`${...}`). The scenario must
load before it is written.

What a person typed is in it, so it goes to `qa/private/<name>.toml`,
which git ignores, until someone has read it: `--reviewed --out FILE`
writes it elsewhere. Not recorded yet: ids that came in events
(approvals, questions) and Claude's replies (the scenario uses the
default fixture, which replays one turn). It also refuses images (the
tap keeps only their size) and nulls (TOML has none).

## Golden

`h7-qa golden [DIR] [--check [--out DIR]] [--repeat N] [--server BIN] [--filter TEXT]`
runs the scenarios in `DIR/scenarios` (default `qa/golden`) and writes
what every client got to `DIR/v1/<area>/<name>.jsonl`, step by step, with
paths, ids and clock readings made stable, and a text render to `.txt`.
Each runs with `motion.reduced` on unless its config says. Before each
step that sends, and after the last, it reads until no client has had a
message for one 300 ms window they all share; a capture still busy after
10 s, or whose connection fails, fails. `--check` writes nothing to
`v1/` and exits 1 when a capture differs from the file, or a capture has
no scenario; `--out DIR` keeps what the check captured there.
`--repeat N` captures each N times and fails when they differ; without
`--check` it then writes nothing. A step with `together = true` is sent
right after the step before, with no wait between them (a window that
sends two requests at once), and what comes after belongs to that step.
A scenario is `scenarios/<area>/<name>.toml`, one folder deep. See
`qa/golden/README.md`.

## Isolation

Each scenario and the default REPL get a temp folder holding the server's
home (`H7_HOME`), Claude's folder (`CLAUDE_CONFIG_DIR`), Codex's home
(`CODEX_HOME`), its chat locks (`H7_LOCK_DIR`) and the work folder
`$WORK`. `config.toml` sets `claude`, and `backends.codex.program`, to
fake-claude (Codex runs its `app-server` mode). A scenario may not set
`claude` or `discord` in its `config`, nor a `program` or `command` of
any `[backends.<id>]`, nor enable a backend other than `claude` and
`codex` (none has a fake), nor any of those variables in its `env`.
`[backends.codex] enabled = true` with `default_backend = "codex"` runs
a scenario's threads on Codex. An `env` that sets a testkit variable
(`H7_TEST_CLOCK`, `H7_TEST_SEED`, `H7_CHAOS`) needs a server built with
`--features testkit`; h7-qa refuses any other. Names of scripts,
repositories and chats that differ only in case are refused (one file on
Windows and macOS), and so is a path with `\` or `:`. The REPL ignores
inherited `H7_HOME`.

`repl --home DIR` attaches to the server already listening for that
home and leaves it running. It never starts one there, refuses `~/.h7`,
and refuses a home whose `config.toml` does not set `claude` to
fake-claude, enables Codex without `program` set to fake-claude, or
enables any other backend. `$WORK` is then `DIR/qa-work`, kept with the home. The
`hello_ok` line it prints has the reply's protocol, server version and
epoch (not its id or proof).

## Scenarios

```toml
name = "open-send"
fake_claude = "text.jsonl"   # replayed in $WORK; qa/fixtures or h7-claude's fixtures
trust_work = true            # $WORK trusted before the server starts (Codex and ACP need it)
clients = ["a", "b", "w"]    # default ["a"]; each connects and says hello first

[client.b]
no_hello = true              # the scenario sends its own hello
protocol = 6                 # the only protocol its hello speaks (default: this build's range)

[client.w]
kind = "tui"                 # the kind its hello says (default qa); tui, web, desktop, mobile are windows
                             # (not with no_hello or protocol: it says this build's hello)

[chats]                      # stored chats Claude has for $WORK
"00000000-0000-0000-0000-000000000000" = "stored-chat.jsonl"

[repos.alpha]                # a git repository at ${WORK}/alpha, with no commits
branch = "main"
fake_claude = "tool.jsonl"   # replayed there (default: the scenario's)

[scripts]                    # plugin files for <home>/scripts (name.luau, name/file in a plugin folder, or name/src/file)
"hi.luau" = 'h7.command("hi", "Say hi", function(args, ctx) ctx.notify("hi") end)'

[config]                     # more of config.toml (not claude, discord or a backend's program)
[env]                        # more environment for the server
H7_PLUGIN_BUDGET_MS = "2000"

[[step]]
client = "a"                 # default: the first client
send = { type = "session.open", cwd = "$WORK" }  # `id` is added
expect = { type = "ok", result = { session = { session_id = "*" } } }
expect_absent = ["result.more"]
save = { sid = "result.session.session_id" }
within_ms = 5000             # default 10000

[[step]]
expect = { type = "event", event = { kind = "turn_ended" } }

[assert]
never = [{ type = "error" }] # no client ever got a message like this
```

A step does one of `send`, `send_raw` (a line sent as it is),
`sleep_ms`, `restart_server` (`server.stop`, start again, every client
connects again), `disconnect`, `reconnect` or `await` (below), and then
checks:

- `expect` after a `send`, when it is reply-shaped (`ok`, `error`,
  `hello_ok`, or no `type`), is matched against that request's reply
  only. A `send` with no `expect` fails on an `error` reply.
- Any other `expect` is the next message of the client that matches,
  after what earlier steps matched; messages in between are skipped.
- `expect_closed`: the server closes the client's connection.
- `expect_absent`: dotted paths that must not be in the matched message.
- `save`: values from the matched message, for `$name` later.

Matching is by JSON subset: objects need the keys given; arrays match by
prefix, or `{ "$all" = [...] }` for elements anywhere; `"*"` is anything
present; `"~text"` is a string containing `text` (`~^text` starts with it,
`~text$` ends with it). `"$name"` is a saved value whole; `"${name}"` puts
its text inside a string. `$WORK` and `$HOME7` are always there.

**Requests in flight.** `send` with `as = "name"` sends the request and
goes on at once. A later step with `await = "name"` (same client) takes
its reply, even if it came during the steps in between: a reply-shaped
`expect`, `save` and `expect_absent` apply to it, and an `error` fails
unless expected. `before = "other"` on an await step checks that this
reply came before the reply to `other`. Ids are given by h7-qa, so
scenarios need no hard-coded ones.

```toml
[[step]]
send = { type = "command.run", cwd = "", name = "slow", args = "" }
as = "slow"

[[step]]
send = { type = "sessions.list" }
as = "list"

[[step]]
await = "list"
before = "slow"        # with lanes, the read finished first
expect = { type = "ok", result = { sessions = [] } }

[[step]]
await = "slow"
```

**Tap assertions.** A client sends `debug.tap` (QA clients declare the
`debug` capability), then `expect_tap = { ... }` is the next `tap` message
whose record matches: `kind` (`wire_in`, `wire_out`, `life`, `log`),
`conn`, `client_kind`, `session` and `body`. It is short for `expect = {
type = "tap", record = { ... } }`, and goes alone in its step.
`protocol/conformance/debug-tap.toml` is an example: one client watches
another's requests and its leaving.

## Perf

```
cargo build --locked --release -p h7-qa -j 2
target/release/h7-qa perf [--rounds N] [--plugins N] [--json]
```

`perf` times the plugin startup budget (design spec 7.1): making a VM
must take at most 2 ms at p95, and loading the 20 defaults eagerly
(their VMs on the worker pool, then their `init.luau`) at most 60 ms at
p95. H7 ships no plugins, so every default is the same stand-in plugin.
One warm-up round runs first and is not counted; then `--rounds`
(default 30). It exits 1 when either p95 is over its budget. Time a
release build: a debug build is several times slower. CI's `perf` job
runs it whenever the `qa` job runs.
