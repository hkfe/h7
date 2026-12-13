# Troubleshooting

Start with the server's log:

```sh
h7 server status
h7 server logs          # the last 100 lines
h7 server logs -f       # follow it
```

## `claude` or `codex` not found

The server finds agent CLIs through the `PATH` of the client that started it,
and keeps that environment. Install the CLI, check it runs in your shell,
then:

```sh
h7 server restart
```

For Codex, `H7_CODEX_BIN` can name the executable directly.

## Codex is refused as too old

H7 needs Codex 0.162.0 or newer. With two versions installed, the first
`codex` on `PATH` wins: put the newer one first or set `H7_CODEX_BIN`, then
`h7 server restart`.

## The window says the UI needs a terminal

Bare `h7` needs an interactive terminal. In scripts and pipes, use
`h7 run <PROMPT>` and `h7 send`.

## `terminal too small`

The window needs at least 40 columns by 8 rows.

## A turn seems stuck

Usually it is waiting for an approval. In the window, look for the bar above
the input. From another terminal, `h7 attach <id>` shows
`[approval <id>] ...` lines; answer with `h7 approve <session> <id>` (or
`--deny`). Esc or Ctrl+C in the window interrupts the turn and denies
pending approvals.

An `h7 run` or `h7 send` from an older H7 build cannot show approvals and
waits until one is answered elsewhere.

## `an H7 server is already running`

Two servers were started for the same home at once; the second exits with
this message and the first keeps running. Nothing to fix.

## The server cannot be found after an upgrade

On Windows, the pipe name changed in an early milestone. Stop the old server
with the old build, then start the new one. In general, `h7 server stop`
before upgrading.

## `unknown command: /name`

Input whose first word is the full name of an H7 command runs that command;
anything else that starts with `/`, such as the agent's own `/compact`, goes
to the agent unchanged. Check the name with `/help` or Tab.

## A plugin misbehaves

```sh
h7 plugin list               # state and the reason a plugin failed
h7 plugin disable <name>
```

To start with no plugin at all:

```sh
h7 server stop
H7_DISABLE_PLUGINS=1 h7 server start
```

A plugin shows `needs_approval`: it asks for permissions in its `plugin.toml`
and runs only once you approve them (`a` in the window's bar, or
`h7 plugin approve <name>`). A change to that list asks again.

A call fails with `permission_denied`: the plugin used something its
`plugin.toml` does not grant, or asked for a permission mode that does not
ask (only you can choose those).

A plugin tool the agent cannot see: tools are given to a session when it
starts. Start a new session after adding your first tool.

## Sessions are gone after a restart

Sessions are not restored after `h7 server stop` or a reboot yet. Their logs
stay in `<home>/sessions/<id>.jsonl`.

## Start fresh

```sh
h7 server stop
H7_HOME=/tmp/h7-clean h7     # a separate, empty home
```
