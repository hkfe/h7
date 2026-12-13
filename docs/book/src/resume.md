# Sessions that survive a restart

Sessions come back after the H7 server stops: after `h7 server restart`, an
upgrade, a crash or a reboot. H7 saves what each session needs and, when the
session is needed again, starts the agent CLI on the same conversation with
the CLI's own resume.

## What happens on stop

`h7 server stop` (and `restart`) **suspends** every live session instead of
closing it: pending approvals are cancelled, the session records that the
server stopped, its state is saved, and its agent process is shut down.

```sh
h7 server stop            # suspend every session
h7 server stop --close    # close every session for good, as before
```

A crash records nothing, but the last saved state stands, so those sessions
come back too.

Each session keeps a snapshot next to its log,
`<home>/sessions/<id>.snapshot.json`: the agent's own id for the
conversation, the model and mode, labels, queued messages, attached context
and its AgentTunnel state. The log stays the record of what happened; the
snapshot only adds what the log does not hold.

## Coming back

When a server starts, it lists every session whose snapshot is not closed and
whose backend still exists. `h7 ls` shows them as `suspended`; they have no
agent process yet. A suspended session respawns on the first thing that
needs it: a message from you, a plugin or another session, or a model or mode
switch.

`[sessions] resume` in `config.toml` decides what happens at start:

```toml
[sessions]
resume = "lazy"    # "lazy" (default) | "eager" | "off"
```

| Value | At start | Later |
|---|---|---|
| `lazy` | respawns only sessions with queued messages | the rest on first need |
| `eager` | respawns every session | |
| `off` | respawns nothing; queued messages stay queued | on a new message, or when you open it in a window |

Claude Code sessions resume with `claude --resume`. Codex sessions resume
with Codex's `thread/resume` (see below).

## A turn the stop cut short

A turn that was running when the server stopped is **never re-run on its
own**: it may have half-applied edits. When the session comes back, that
turn ends in error (`interrupted: the H7 server stopped`), approvals it was
waiting on are denied, and a warning says `turn N was interrupted when the
server stopped; /retry runs it again`.

`/retry` is a built-in command: it sends the text of the session's last turn
that ended in error again, as a new message.

## When the agent has lost the conversation

If the agent CLI can no longer pick the conversation up (it was deleted, the
session died before the agent reported its id, or the backend cannot
resume), H7 starts the agent fresh instead. The session warns `the agent's
own history was lost; H7's transcript is kept`, and the next message carries
a recap as context: the last 20 messages of the transcript (yours and the
agent's), at most 16 KiB. So every listed session can come back; only how
much the agent remembers differs.

## Codex threads

Codex threads are now **persistent**: Codex keeps each conversation in its
own home, as it does when you use it directly, and H7 resumes it with
`thread/resume`. To get the old behaviour (ephemeral threads, nothing kept
in the Codex home), set:

```toml
[backends.codex]
ephemeral = true
```

The server reads it at start. Sessions with ephemeral threads cannot resume
the agent's own history; they come back fresh with a recap. The Codex resume
path is built from the app-server protocol and has not been checked against
a recording of a real Codex yet.

## Listing closed sessions

```sh
h7 ls --all
```

also lists the sessions closed for good, from their files on disk.

## What the window shows

- The session switcher shows a suspended session as `⏸ suspended` (ASCII
  `=`), dimmed. `h7 ls` shows `suspended` in the state column.
- Opening a suspended session in the window starts its agent at once, so
  your first message does not wait for it.
- The transcript marks the stop with a dim `server stopped` rule, and the
  return with `resumed`, or, in the warning colour, `resumed without the
  agent's memory (recap attached)`.
- A window open during `h7 server restart` reconnects on its own: for up to
  10 s it retries (from 100 ms, doubling to 2 s), the status rule says
  `reconnecting`, and it picks every session up from its last event. If the
  server does not come back, it shows `server connection closed — press any
  key to quit`.

Logs written before resume existed (no snapshot) are not resumed.
