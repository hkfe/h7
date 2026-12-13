# AgentTunnel: sessions talking to each other

AgentTunnel is the one way messages move between sessions, plugins and you
inside H7. An agent can ask another session a question and get the answer
back as a tool result; a reviewer's verdict always reaches the session that
asked for it; a plugin can hand work to a session and hear when it is done.
It is part of the core: it works with no plugin installed, the same for
Claude Code and Codex.

Agents use it through six built-in tools, plugins through `h7.tunnel` (see
[AgentTunnel for plugins](plugins/tunnel.md)), and you through `/tell`,
`/inbox` and `/tunnel` in the window.

## Addresses

| Address | Means |
|---|---|
| `session:<id>` | A session. The agent tools also take a bare `<id>`. |
| `@<role>` | The one live session in the sender's project whose `role` label is `<role>`, resolved when the message is sent. If there is none, or several, the send fails and names them. |
| `plugin:<name>` | A plugin's own inbox. |
| `box:<scope>/<mailbox>/<to>` | A mailbox inbox (`h7.mailbox`). |
| `user` | You. |

## The agent tools

Every session whose backend takes extra tools (Claude Code, Codex) gets these
tools through H7's MCP bridge, whether or not any plugin is loaded. The names
`h7_*` are reserved: no plugin tool may use one.

| Tool | Input | Result |
|---|---|---|
| `h7_sessions` | `all_projects?` | The sessions of the caller's project (all with `all_projects`): id, role, labels, backend, model, state, directory, title, queued messages, whom it waits on, and which one is the caller. |
| `h7_send` | `to`, `body`, `subject?`, `reply_to?`, `deliver?` (`turn` or `inbox`), `on_done?` (`inbox`, `wake` or `none`), `data?` | `{ id, correlation, via }` |
| `h7_ask` | `to`, `body`, `subject?`, `timeout_s?` (10 to 1800, default 600) | The reply: `{ id, reply: { id, from, body, data, auto } }`. Errors: `timeout`, `refused`, `deadlock`, `exited`. |
| `h7_reply` | `id`, `body`, `data?` | Answers message `id`. |
| `h7_wait` | `session`, `until?` (`idle` or `exited`), `timeout_s?` (1 to 1800, default 300) | The session's state and its last turn's result. |
| `h7_inbox` | `peek?`, `limit?` (1 to 50, default 20) | Stored messages, oldest first; marks them read unless `peek`. |

Each session starts with a short instruction that tells the agent its
session id (and role, when it has one) and how to use these tools. The role
part changes at the session's next start.

Claude Code calls them `mcp__h7__h7_send` and so on. An ask can keep a tool
call open for up to 30 minutes, so H7 gives the agent CLIs a tool timeout
long enough for it.

## Delivery

A message is a **turn** message (the target should act on it) or an **inbox**
message (the target reads it when it wants). `h7_send` and `h7_ask` send
turn messages unless told otherwise.

Into a session, a turn message:

- **starts a turn at once** when the session is idle;
- **waits** when the session is busy. At the end of the turn in flight, if
  you have a message queued, yours runs first and the waiting messages are
  attached to it as context: you keep priority and the agent still sees the
  news. Otherwise all waiting messages run together as **one batched turn**.

The agent reads each message as:

```text
[h7 message msg_9f2c4e1a7b3d5e60 · ask · from session 3f2a (role reviewer) · re: review verdict]
APPROVE. The fix is correct; one nit in tests/foo.rs:12 (unused import).
[answer with h7_reply id=msg_9f2c4e1a7b3d5e60]
```

The last line is there for asks only.

An **inbox** message never starts a turn. The target gets a notice (`✉
message from 3f2a: review verdict`) and, at its next turn, one line of
context saying how many unread messages it has. Plugins, mailboxes and you
only ever receive inbox messages.

**`on_done`.** When the turn that delivered an `h7_send` message ends, the
sender hears about it: a `system` message with the target's final text (cut
to 4 KiB). `inbox` (the default) stores it in the sender's inbox, `wake`
delivers it as a turn message, `none` sends nothing. A target that exits
first sends an `exited` notice the same way.

Messages from one sender to one target arrive in the order they were sent.

## Asks and replies

`h7_ask` delivers an ask and keeps the tool call open until the answer
arrives, then returns it. Every ask is answered exactly once:

- by the target's agent, with `h7_reply`;
- by H7, at the end of the turn that delivered the ask, when the agent never
  called `h7_reply`: the reply is the turn's final text (`auto: true`), or its
  error. This is what makes sure a review verdict reaches the session that
  asked for it;
- by expiry: the asker's timeout, an interrupt of the asker's turn, or its
  exit. A reply that comes later goes to the asker's inbox.

**Deadlocks.** H7 keeps a graph of who waits on whom (open asks and
`h7_wait`). An ask or a wait whose target is already waiting on the caller,
directly or through others, is refused at once with `deadlock`.

## Limits

- **Hops.** A message from you has hop 0; a message an agent sends carries
  its turn's hop plus one. A delivery that would start a turn past hop 4 is
  refused (`hop limit`), with a warning in the sender. Context, inbox and
  tool-result deliveries are never refused for hops. A message you send
  resets the session's count. No plugin or setting lifts the limit.
- **Rate.** Per session, at most 20 sends per turn and 6 open asks; per
  plugin, 120 sends a minute; per server, 600 messages a minute. Past a
  limit the send fails with `limit`.
- **Size.** A body is at most 32 KiB, `data` 16 KiB of JSON, a subject 120
  characters. An inbox holds at most 200 messages; read ones are dropped
  oldest first, and an inbox full of unread messages refuses new ones.
- Waiting turn messages and inboxes are saved with the session and survive
  a server restart; asks that were open are expired.

## Approvals

Only an explicit allow approves, so by default every tunnel tool call asks
you first, like any tool, with an approval of kind `tunnel`; the read-only
tools too, since they show other sessions' titles and messages. A plugin
hook may turn your allow into a deny, but cannot allow a tunnel request
itself.

To be asked less, list classes of tools in `config.toml`; H7 then answers
those requests itself and records both the request and the answer:

```toml
[tunnel]
auto_approve = ["read", "send"]   # read: h7_sessions, h7_inbox, h7_wait; send: h7_send, h7_ask, h7_reply
```

Only you write this key; no plugin can. Whatever a message makes the target
do still goes through the target's own approvals.

## Messages into sessions that do not ask

A session running in a mode that does not ask before it acts (Claude Code
`acceptEdits`, `auto`, `bypassPermissions`, `dontAsk`; Codex `default`,
`full-access`) will act on a message without anyone checking. So a turn
message from a plugin or another session into such a session is checked when
it is about to run, against the mode of that moment:

| Sender | Runs without asking when | Otherwise |
|---|---|---|
| You | always | |
| Plugin P | P created the session and you chose the mode; or P set the mode under its `allow_modes` grant; or P's `allow_modes` lists the mode | held |
| Session S | S and the target were both created by the same plugin P, and P's message would run; or `[tunnel] trust_unasked = true` | held |

Two sessions you created yourself do not count as paired: you did not pair
them. To let them start each other's turns in such modes anyway:

```toml
[tunnel]
trust_unasked = true
```

A message that runs this way says so once per sender and mode, in a notice
in the session. A **held** message waits for you: when it reaches the head
of the queue, the window shows an approval for it (tool `h7.message`, kind
`tunnel`) with the sender, the mode and the start of the text. Allow it and
the turn runs. Deny it, or leave it unanswered for 24 hours, and the turn
ends in error and the sender's message is refused. Plugin hooks can deny a
held message, never allow it.

Inbox messages, context attached to your message and tool results never
start the agent on their own and are never held. Senders are never refused
because of the mode: a plugin's send returns normally, and only a denied
held message ends in error. See [Granting a plugin a mode that never
asks](configuration.md#granting-a-plugin-a-mode-that-never-asks) for
`allow_modes`.

## In the window

- **Incoming** messages show as `⇠ reviewer·3f2a  ask  re: review verdict`,
  the body below, folded after a few lines. Messages delivered with your own
  message add `(with your message)`.
- **Outgoing** ones show as `⇢ fixer·a1b2  ask  re: …` with their status at
  the right: `delivered`, `read`, `↩ answered`, `held: waiting for you in
  a1b2`, `✗ refused: …`.
- While the session waits in an ask, the status rule says `⇄ waiting on
  reviewer·3f2a (2m)`.
- The session switcher shows unread messages as `✉2` and a session waiting
  on another as `→3f2a`.

Commands:

| Command | What it does |
|---|---|
| `/tell <session\|@role> <text>` | Sends a turn message from you (hop 0). A prefix of a session id works. |
| `/inbox` | Lists the session's messages; Enter opens the sender's session. |
| `/tunnel` | An overlay of the last messages between sessions: who to whom, kind and status. |
| `/tunnel accept open\|ask\|closed` | The session's accept policy. |

**Accept policies.** `open` (default) takes every message. `ask` holds every
incoming turn message for your approval. `closed` refuses everything except
replies to the session's own asks. Plugins may tighten a session's policy,
never loosen it.

`h7 run`, `h7 attach` and `h7 send` print a tunnel message as `⇠ <from>:
<first line>` or `⇢ <to>: <first line>`.

## For client authors

With the capability `tunnel` the server has `tunnel.send` (always from
`user`, hop 0), `tunnel.inbox`, `tunnel.thread`, `tunnel.recent` and
`tunnel.policy`, and sends the notification `tunnel.activity` for every
movement. Sessions record `tunnel` and `tunnel_status` events. Errors:
`-32033` refused, `-32034` deadlock, `-32035` limit.
