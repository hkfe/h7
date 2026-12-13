# AgentTunnel for plugins

AgentTunnel is how messages move between sessions, plugins and you inside
H7. [AgentTunnel](../tunnel.md) describes it from the user's side: addresses,
delivery, asks and limits. This page is the plugin API, `h7.tunnel.*`. Test
for it with `h7.has("tunnel")`.

A plugin sends as `plugin:<name>`. Calls run on the plugin thread like every
host call, and nothing polls: `ask`, `recv` and `on` wait on the server.

```lua
-- Send. Returns the envelope id.
local id = h7.tunnel.send("@reviewer", "Please review PR #52", { subject = "review request" })

-- Ask and wait (yields this task, not the plugin): returns the reply envelope.
local reply = h7.tunnel.ask("session:3f2a", diff_text, { subject = "review", timeout = 600000 })
if reply.data and reply.data.verdict == "approve" then
    -- ...
end

-- Messages to plugin:<this plugin>: one call per envelope, in order.
h7.tunnel.on(function(msg)
    h7.tunnel.reply(msg.id, "noted", { data = { ok = true } })
end)

-- Or wait for one: the first unread envelope to this plugin that matches.
local msg = h7.tunnel.recv({ timeout = 60000, from = "session:3f2a", kind = "reply" })
```

## Functions

| Function | Grant | Description |
|---|---|---|
| `h7.tunnel.send(to, body, opts?)` | see below | Sends a message; returns its id. `opts`: `subject`, `data`, `reply_to`, `deliver` (`"turn"` or `"inbox"`), `on_done` (`"inbox"`, `"wake"` or `"none"`), `from` (a session id: send on its behalf; needs `sessions = "drive"`). |
| `h7.tunnel.ask(to, body, opts?)` | see below | Sends an ask and waits for the reply envelope. `opts`: `subject`, `data`, `timeout` (milliseconds; default 10 minutes, at most 30). Raises `timeout`, `refused`, `deadlock` or `exited`. |
| `h7.tunnel.reply(id, body, opts?)` | none | Answers envelope `id`; `opts.data`. Returns the reply's id. |
| `h7.tunnel.on(fn)` | none | `fn(msg)` for every envelope to `plugin:<this plugin>`, one at a time, in order. Each call has 30 s. |
| `h7.tunnel.recv(opts?)` | none | Waits for the first unread envelope to this plugin (or to `opts.address`, a box) that matches `from`, `correlation` and `kind`. `timeout` in milliseconds: default 60 s, at most 4 hours. |
| `h7.tunnel.inbox(opts?)` | see below | An inbox, oldest first: this plugin's by default, or `opts.address`. Each message is an envelope plus `read` and `answered`. `unread = true` returns only unread ones; read messages are marked read unless `mark_read = false`; `limit` 1 to 200. |
| `h7.tunnel.thread(correlation)` | `sessions = "read"` | The recent envelopes of one conversation thread. |
| `h7.tunnel.watch(fn)` | `sessions = "read"` | `fn(activity)` for every movement in the tunnel: `{ id, from, to, kind, subject, via, status }`. |
| `h7.tunnel.policy(session, accept?)` | `read` to look, `drive` to set | A session's accept policy (`open`, `ask`, `closed`). A plugin may only tighten it, never loosen it. |

Who a plugin may send to:

| Address | Needs |
|---|---|
| `session:<id>`, `@<role>` | `sessions = "drive"` |
| `plugin:<itself>` | nothing |
| `plugin:<other>` | `plugins = ["<other>"]` |
| `box:<scope>/<mailbox>/<to>` | the memory grant of the box's scope |
| `user` | nothing |

Reading a session's inbox needs `sessions = "read"`; `recv` never takes a
session's messages, which are its agent's to read.

Envelopes reach Luau as frozen tables: `id`, `from`, `to`, `kind` (`tell`,
`ask`, `reply`, `system`), `reply_to`, `correlation`, `hop`, `subject`,
`body`, `data`, `auto` (true for a reply H7 made itself) and `sent_at_ms`.
Errors use the usual codes plus `refused` and `deadlock`.

## Hops and rate

A plugin's message carries hop 0, except while it handles an envelope (in an
`on` handler, or after `recv` returned it on that thread): then it carries
that envelope's hop plus one, so a plugin that answers agents counts in their
chain. A delivery that would start a turn past hop 4 is refused. A plugin may
send 60 messages a minute, counted together with `h7.sessions.send` and `create`.

## Across reloads

Messages to a plugin that arrive while no `on` handler is registered wait in
its inbox, kept in `<home>/tunnel/inboxes.json`, and go to the next handler
(or `recv`), oldest first. So a plugin's inbox outlives a reload and a server
restart. An `ask` that was waiting when the server stopped is expired; a
[durable job](jobs.md) asks again from its checkpoint.

## Messages into sessions that do not ask

`h7.tunnel.send` and `h7.sessions.send` never fail because of the target's
permission mode. When the target runs in a mode that does not ask, the
message may be held for your approval; if you deny it, the turn it would
have started ends in error, which `h7.sessions.wait` and `h7.tunnel.ask`
report. See [Messages into sessions that do not ask](../tunnel.md#messages-into-sessions-that-do-not-ask).

## h7.sessions.send

`h7.sessions.send(id, text, { from })` now goes through the tunnel: a `tell`
from session `from`, recorded as a tunnel message in both logs, queued as a
turn of its own (so it returns the turn number), one hop past `from`'s turn.
Without `from` it is a message from the plugin.

## h7.mailbox

`h7.mailbox` keeps its API (`open(name, opts)`, `post`, `take`, `peek`,
`count`, `wait`) and now stores each inbox as the tunnel box
`box:<scope>/<name>/<to>`. `wait` waits on the box without polling (`poll` is
accepted and ignored), and an inbox holds at most 200 messages. Messages left
under the old memory key `h7/mailbox/<name>/<to>` move into the box the first
time the inbox is used. The grants are unchanged: the memory scope of the
mailbox.
