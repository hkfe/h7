# Protocol changes

The protocol between `h7-server` and its clients (`protocol/rust`). A
server serves its own protocol and the one before it (`MIN_PROTOCOL` to
`PROTOCOL`); new behaviour within a protocol is gated by a capability a
client declares (`protocol/rust/src/caps.rs`).

## 7

- Event `goal`: the chat's goal (Claude Code's `/goal`) changed.
  `condition` is the goal, `state` is `set`, `unmet` (a check at the end
  of a turn found it not met yet; `reason` says why), `met` or
  `cleared`. Every client gets it; one that does not know the kind
  skips it, as the TUI does.
- `hello` gains `min_protocol` (the lowest the client speaks; `protocol`
  is its highest) and `declaration`: who the client is (`kind`, `name`,
  `version`, `platform`, `caps`, `instance`, `pid`, `label`). The
  connection speaks the highest protocol both sides do.
- A protocol-7 hello needs a declaration within its limits, or it is
  refused (`bad_request`) and the connection closes.
- A protocol-6 hello is served exactly as before (the legacy profile):
  every UI piece, no new fields.
- `hello_ok` gains, on a protocol-7 connection, `conn` (the connection's
  number), `caps` (those granted: the declared ones the server knows) and
  `limits` (`max_line`, `backlog`, `max_backlog`).
- A protocol-7 client gets `screen` and `popup` pieces only with
  `ui.screen`, `keys` with `ui.keys` and `list` with `ui.list`, live, on
  attach and in `ui.load`.
- A second `hello` on one connection is refused (`bad_request`); the
  connection goes on.
- `protocol_mismatch` says "speaks protocol 6 to 7": a client of any
  version that only wants to stop the server says hello again with the
  first number.
- `backends.list` lists the agent CLIs a thread can run on (`id`,
  `name`, `enabled`, `experimental`, `why`), from `config.toml`'s
  `[backends.<id>]` tables; Claude Code is always first and on. Nothing
  starts a thread on another one yet.
- Capability `errors.v2`: error codes `unauthorized`, `forbidden`,
  `overloaded`, `deadline_exceeded`, `cancelled`, `too_large` and
  `unavailable`, and `retry`, `after_ms` and `details` on errors. A client
  without it gets the older code (`busy` for overloaded, deadline and
  unavailable; `bad_request` for the rest) and none of the fields. A
  client decodes a code it does not know as `unknown` (Rust) or
  `internal` (the TUI). A line over 16 MiB is `too_large` with
  `details.limit`; a refused hello has `details.server` and
  `details.client`, the two ranges.
- With `lanes`, replies can arrive out of order. Match them by request
  id; the server does not track ids, so an id is free once its reply has
  come. Session changes and `server.stop`
  run in order, as do `command.run` and `ui.*` in a separate lane. The
  read lane runs up to four requests at once across `chats.list`,
  `sessions.list`, `commands.list` and `session.agent`. Without `lanes`,
  requests still run one at a time apart from `chats.list`.
- With `lanes`, `hello_ok.limits` includes `in_flight` (64 requests) and
  `in_flight_bytes` (32 MiB of request lines). Both count queued and
  running requests across all lanes on one connection. A request over
  either limit is refused immediately with `overloaded`, `retry: true`
  and `after_ms: 200` (`busy` without `errors.v2`).
  `session.approve`, `session.answer` and `session.interrupt` have 16
  more slots of their own (lines up to 256 KiB), so a full connection can
  still let a waiting turn go.
- With `lanes`, a `server.stop` answers the other requests its own
  connection admitted: what had not started is refused with `unavailable`
  (`busy` without `errors.v2`), and what was running gets a few seconds to
  finish before the connection closes. A client that closes its write half
  still gets every reply. Requests on other connections end with their
  connection, as before.
- Capability `debug`: `debug.tap {filter}` streams `tap` messages, one
  record each (`ts_us`, `kind`, `conn`, `client_kind`, `session`, `bytes`,
  `sensitive`, `body`) of what the server does: lines in and out
  (`wire_in`, `wire_out`), clients coming, saying hello and going
  (`life`), and `server.log` lines (`log`). A `filter` narrows by kind,
  connection, client kind, thread and message type (globs). Bodies are at
  most 32 KiB, and secrets and image data are replaced. A slow tapper
  gets `lost {lost}` records rather than being disconnected. The tap
  never shows its own `tap` lines, nor (unless `include_self`) the
  tapper's own requests. `debug.untap` stops it; `debug.state` lists the
  server and every client. A client without `debug` is refused
  (`forbidden`).
- The tap also shows each `claude` process's lines: what H7 wrote to its
  stdin (`claude_in`) and what it printed on stdout (`claude_out`) and
  stderr (`claude_err`). The body is `{pid, line, type}`: `line` parsed
  when it is JSON (with its `type` beside it), stderr text cut to 1024
  characters. These records are always `sensitive` and carry no
  `session`. A tapper gets them only when its filter's `kinds` names
  them, and the server makes them only while such a tapper exists, so a
  stream of tokens never crowds out other tappers' records.
- Tap kind `plugin`, opt-in in the same way: each plugin entry H7 ran
  (`body.type` `plugin.event`, `plugin.key`, `plugin.call`, `plugin.timer`
  or `plugin.approval`, with `plugin` and `ms`), and each that failed
  (`plugin.error`) or overran its budget (`plugin.overrun`). Not
  sensitive: no text of the plugin's, nor its errors.
- A client of kind `debug` is read-only: anything but `debug.*`,
  `sessions.list`, `chats.list` and `backends.list` is `forbidden`.
- Capability `ui.form`: the `form` UI piece, typed fields (`toggle`,
  `number`, `text`, `choice`, `multi`, `text_list`, `path`) a client edits
  itself, and the client message `ui.form.reply` (`ui_id`, `rev`, `op`:
  `save` with the changed `values`, `reset` of one field, or `cancel`). A
  client without it, protocol 6 included, never gets a form.
- Start-up warnings go only to a window (`tui`, `web`, `desktop`,
  `mobile`, or a protocol-6 client), not to `qa`, `debug` or `cli`.
- The queue is the server's: `SessionInfo.queued` lists the messages
  waiting for the running turn to end (`id`, `rev`, `text`, `images`
  count), first to go first, and the server keeps them across a
  restart. Ids are never given twice in a thread, restarts included. A
  thread holds at most 64; a `session.send` past that is `busy`. A
  message whose text (as JSON) and images take over 16 MiB less 64 KiB
  is not queued, nor an edit made so large: `too_large`. A text
  over 4 KiB (or past 16 KiB for the whole queue) is listed by its
  start, with `cut`; a list of records whose queues take over 8 MiB as
  JSON lists every queued message with no text, `cut`, and if they take
  over 8 MiB even so, leaves the queues past that out (logged): there an
  absent `queued` does not mean an empty queue. The thread's own record
  (`session_updated` to its windows, `session.open`) always lists its
  queue. A protocol-6 client gets no `queued`.
  `session.queue` (`session_id`, `item`, `rev`, `op`) edits one (`edit`
  with `text`; read a `cut` one whole first), takes it back
  (`withdraw`), moves it (`move` with `to`, 0 going next), sends it
  (`send_now`: at once while idle, else it goes next, even if the turn
  fails) or reads it whole
  (`get`: `rev`, `text`, `attachments`). A change against an old `rev`
  is `bad_request`; an item already sent or withdrawn is `not_found`.
  A change, or a message queued, is kept before it is answered and
  before any window hears of it (a server that cannot write its file
  logs it and answers all the same: the change stands, but a crash may
  lose it). A queue kept across a restart, or left when the user
  stopped the turn (`session.interrupt`), a turn failed, or Claude
  stopped or could not take the next message, waits: nothing goes until
  a `send_now`, and then the rest follow one per turn. Each message that
  waits so is listed with `waits`. A message sent during a turn while
  it waits goes ahead of the waiting ones, and is sent when the turn
  ends; the order listed is the order sent (one moved ahead of a waiting
  message goes too, one moved behind it waits). Once `server.stop` is
  answered no queued message starts, and a change to a queue, or a
  message that would be queued, is `unavailable`.
- `session.send` gains `steer` (the TUI's `ctrl+enter`). A steered
  message is written into the running turn only where the CLI takes
  one and the main agent waits on an approval (not a question, not a
  subagent's request alone); `send_now` writes a queued one in the same
  way. At any other moment of the turn it goes first in the queue and a
  notice says so. A stopped turn takes nothing more. While idle it is a
  plain send. An older server ignores the field and queues the message
  last. Claude Code says at each launch whether its CLI takes such a
  line.

## 6

`SessionInfo.asks`, `Agent.todo`, the `list` UI piece, `ui.key` with
`row`, and `open_agent` with `session_id` and `back`.
