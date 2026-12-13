# Quick start

This assumes `h7` and the Claude Code CLI are installed and signed in
([Install](install.md)).

## Open the window

In a project directory:

```sh
h7
```

H7 starts its server if none is running and opens the full-screen window.
There is no session yet: type a message and press **Enter**. A session starts
in the current directory with that message as its first prompt.

```text
 ▌ what does this repository build?

 ● Read Cargo.toml                                              42 lines  ▸

 • It builds one binary, h7, from seven crates ...

──────────────────────────────────────────────────────────── 1/1 sessions ─
 › _
```

When the agent wants to edit a file or run a command, a card appears above
the input:

```text
 ╭ Permission needed ─────────────────────────────────────────────╮
 │  Allow Claude to write notes.txt?                              │
 │  y allow     n deny     v show full input                      │
 ╰────────────────────────────────────────────────────────────────╯
```

Press `y` to allow, `n` or Esc to deny, `v` to see the whole request. See
[Approvals](window.md#approvals).

## Leave and come back

Press **Ctrl+C** twice to quit the window.
The session keeps running on the server. Run `h7` again in the same directory
and you are back where you were. Sessions even survive `h7 server restart`:
see [Resume](resume.md).

## Use Codex instead

```sh
h7 --backend codex
```

New sessions in that window run on Codex. See [Backends](backends.md).

## Without the window

Every command talks to the same server, so scripts and the window share
sessions:

```sh
h7 run "summarise the open TODOs"     # prints the session id to stderr, then the turn
h7 ls                                  # id, backend, state, working directory
h7 send a1b2c3 "now list them by file"
h7 attach a1b2c3                       # replay, then follow live
h7 approve a1b2c3 a1                   # answer an approval from a script
h7 close a1b2c3
```

See the [CLI reference](cli.md) for every command.
