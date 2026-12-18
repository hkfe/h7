# h7-qa

A scripted QA client for `h7-server`. It runs TOML scenarios, each against
a fresh server on its own temp home, with fake-claude as `claude`. It is
never installed or released.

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

## Isolation

Every server gets a temp folder holding its home (`H7_HOME`), Claude's
folder (`CLAUDE_CONFIG_DIR`), its chat locks (`H7_LOCK_DIR`) and the work
folder `$WORK`. `config.toml` sets `claude` to fake-claude. A scenario may
not set `claude` or `discord` in its `config`, nor any of those variables
in its `env`. There is no way to point h7-qa at a real home.

## Scenarios

```toml
name = "open-send"
fake_claude = "text.jsonl"   # replayed in $WORK; qa/fixtures or h7-claude's fixtures
clients = ["a", "b"]         # default ["a"]; each connects and says hello first

[client.b]
no_hello = true              # the scenario sends its own hello
protocol = 6                 # the only protocol its hello speaks (default: this build's range)

[chats]                      # stored chats Claude has for $WORK
"00000000-0000-0000-0000-000000000000" = "stored-chat.jsonl"

[scripts]                    # plugin files for <home>/scripts
"hi.luau" = 'h7.command("hi", "Say hi", function(args, ctx) ctx.notify("hi") end)'

[config]                     # more of config.toml (not claude or discord)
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
connects again), `disconnect` or `reconnect`, and then checks:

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

Tap assertions (`expect_tap`) come with `h7 debug`.
