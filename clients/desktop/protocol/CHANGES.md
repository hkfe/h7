# Protocol changes

The 0.5 protocol between `h7-server` and its clients
(`clients/desktop/protocol/rust`, at `protocol/rust` before 0.6.1; the
desktop app is its last user). A
server serves the protocols from `MIN_PROTOCOL` to `PROTOCOL`; new
behaviour within a protocol is gated by a capability a client declares
(`rust/src/caps.rs`).

## 8

- Plugin views. The server mounts a tree of nodes in a window
  (`view.mount`: `view`, `window`, `surface`, `rev`, `tree`), changes it
  (`view.patch`: `rev`, `ops` and maybe `surface`) and takes it down
  (`view.unmount`). A view id is `<plugin>/<name>#w<window>`, as
  `git/branch#w3`. A view's `rev` only grows on a connection: a new
  mount of an id that was unmounted takes the next `rev`, so an event
  from the old mount is stale.
  A node is `{t, k?, p, c?}`: its component, key, props and children.
  The wire has this one node type, so a new component or prop is not a
  protocol change.
- A patch's `surface`, when there is one, replaces the view's (a
  float's new `title`, `right` or `footer`). It is not an op and moves
  no node, so it leaves events fresh. A patch that only changes the
  surface still has `ops`, empty (`"ops": []`); the field is never
  left out. The new surface is of the view's kind: a segment cannot
  become a float by a patch, only by a new mount.
- Patch ops apply in order, each to the tree the one before left:
  `set` (props merge; `null` removes one), `insert`, `remove`, `move`
  and `replace`. A `path` is child indices from the root (`[]`).
- A client that misses a `rev`, or whose tree an op does not fit, sends
  `view.resync`; a fresh `view.mount` follows the `ok`.
- `view.event` (`view`, `node`, `event`, `value`, `rev`): what the user
  did to a node. `node` is a path of child indices, as an op's `path`
  is (keys are free text, so a key path would be ambiguous). `event` is
  `activate`, `select`, `toggle`, `submit`, `change` or `key`. `value`
  `null` and no `value` are the same: no value (a `change` without one
  clears the field).
- Stale events: an event is stale when a patch after its `rev` inserted,
  removed, moved or replaced a node on its path (the path may name
  another node now), when its `rev` is older than the patches the server
  keeps, or not made yet. A `set` does not make an event stale (nor does
  a `move` of a child to where it is), so a field's edits sent before
  the echo of the one before all count (last writer wins). A stale event
  is dropped and answered `ok` with `stale: true`; a fresh one is
  answered `ok` with no `stale`. On `stale` a client does nothing more:
  the patches it had not seen are on their way, and the user acts again
  on what they show. A path with no node that no patch moved is
  `not_found`.
- `view.size` (`window`, `columns`, `rows`): a window's new size. A
  window is one connection: `window` is the `conn` of its `hello_ok`,
  as `view.mount`'s `window` is. A client sends `view.size` once after
  `hello_ok`, before any mount, and again on each resize; another
  window is `not_found`.
- Segments in a bar are drawn by `order`, low first; equal ones by
  plugin name (the view id up to its first `/`), then by the rest of
  the id. Not by the whole id: a plugin name may hold `-` or `.`, which
  sort before `/`. A plugin's `Order` is a number: the server
  rounds it to the nearest whole number (a half away from zero) and
  clamps it to the `i32` of `order`.
- Surfaces: `segment`, `decoration`, `row`, `split` (`side`, `size` in
  cells or below 1 a fraction, `min_columns`, `title`), `float`
  (`anchor`, `width`, `height`, `title`, `right`, `footer`, `focus`,
  `keys`) and `screen` (`title`, `keys`). An unknown surface kind, event
  or colour is read as `other` rather than refused.
- A float's or screen's `keys` are the keys its plugin handles itself
  (its `Keys`), never Esc, which always closes it. The client sends one
  of them as a `key` event with no node before any node takes it; a key
  that no node takes goes to the plugin the same way. Without `keys`
  (an older server, or none), nodes take keys first.
- Capability `view`, granted only on a protocol-8 connection whose
  declaration has a `view` (and never to a client of kind `debug`, which
  is read-only), saying what the client draws: `components`, `surfaces`,
  `anim`, `color` (`none`, `16`, `256`, `truecolor`) and `min_columns`.
  A `view` that is `null` is read as absent. One that is not an object,
  or out of its limits (at most 256 components and 32 surfaces, names of
  1 to 32 characters without control characters) refuses the hello.
  The 0.5.0 design (§6.6) had these in an object `hello.caps.view`; here
  `caps` stays a list of names, as every other capability is, and what
  the client draws is `declaration.view`. Without the capability,
  `view.*` requests are `bad_request`, except from a debug client, which
  gets `forbidden` as for any request that is not read-only
  (`bad_request` without `errors.v2`). No plugin mounts a view yet, so a
  view named is `not_found` (the error repeats at most 64 characters of
  its id).
- `view.*` messages go only to a client granted `view`. A mount larger
  than 256 KiB of JSON is not sent, nor is a view message nesting more
  than 100 levels of JSON (clients read up to 128), nor a mount whose
  tree nests more than 97 (a tree level is two, so 48 tree levels fit):
  a patch carries a node at most three levels deeper, so a tree that
  mounts fits in any patch too. A patch that would leave a tree that
  could not be mounted (on `view.resync`) is not sent either, and the
  view's `rev` does not move. The plugin gets problem
  `h7/view_too_large`.
- Events `tool_call` and `approval_needed` gain `view`: what the tool
  does, the same for every backend (`kind`, `verb`, `target`, `summary`,
  e.g. `run`, `Run`, `cargo test`, `Run cargo test`), its paths relative
  to the thread's folder. Clients show it instead of reading the
  backend's tool names. A thread's `action` and `asks`, and an agent's
  `action`, are now that `summary`. An older client skips the field.
- An older window (protocol 6 or 7) keeps the core chrome, drawn with
  today's UI pieces, and gets no view message. As it would first show
  plugin UI (a plugin segment drawn in it, or a decoration or custom
  row), at hello or later, it gets, once per connection, a `ui` notice
  instead (`ui_id` `h7/plugin-ui-update`, level `warn`): plugin UI
  needs an update. A protocol-8 window without `view` and a client
  that is not a window get no notice.
- Context chips (design spec 10.4), with capability `chips`. `chips`
  (`session_id`, `chips`) gives a thread's chips, all of them, oldest
  first, to each window on it when they change and after each
  `session.open` reply, even when there are none. A chip is `{id, plugin, title, body, kind,
  sticky}`; `kind` is `text`, `diff` or `log`. `session.chip_remove`
  (`session_id`, `chip`) removes one for the user (`not_found` if it is
  gone). On send, each chip's body goes before the message as
  `<context source="<plugin>: <title>">`, a newline, the body, and
  `\n</context>\n\n`; then the chip goes, unless it is sticky. A `user`
  event's new `context` lists the sources of the blocks its `text`
  starts with (a stored chat's messages too), for tags under it.
- Capability `clipboard`: the server asks a window to copy
  (`clipboard.copy`: `req`, `text`) or to read its clipboard
  (`clipboard.read`: `req`, only while a key or command the user pressed
  runs). The window answers `clipboard.reply` (`req`, `ok`, and `text`
  for a read), which gets `ok`; a `req` the server did not send to this
  window is `not_found`. A client may answer `ok: false` to anything it
  cannot or will not do. Without the capability the server sends
  neither, and `clipboard.reply` is `bad_request`.
- Capability `approvals.seen`: the client sends `session.seen`
  (`session_id`, `request_id`) once an approval's card is drawn on its
  screen, not merely waiting in a thread it is on. The server marks the
  request `Seen` for plugins (the Approvals service) and answers `ok`,
  also when the request was answered meanwhile; a thread it does not
  hold is `not_found`. Without the capability `session.seen` is
  `bad_request`.
- Capability `window.state`: the window says what it knows of its user
  with `window.state` (`window`, `focused`, `idle_ms`). `window` is the
  `conn` of its `hello_ok`, as for `view.size`; another window is
  `not_found`. `focused` is true when the terminal gained the focus and
  false when it lost it. `idle_ms` is how long since the window's last
  key or click as of sending, 0 for one just now. A field left out says
  nothing new; the server answers `ok`. A client sends `idle_ms` once
  after `hello_ok` and then as input comes, at most every few seconds,
  and `focused` whenever the terminal reports it. A window that never
  says `focused` counts as focused (a terminal without focus reports).
  The server reads them for the Windows service (`Window.Focused`,
  `Window.IdleMs`, `Windows.Focused`). Never granted to a debug client.
  Without the capability `window.state` is `bad_request`.
- A `keys` binding may carry `action`, the action id it runs
  (`agents.threads`). Its `key` may be a chord, keys split by one space
  (`ctrl+space t`): the client sends the whole chord as the key. Older
  clients ignore `action` and never match a chord.
- `SessionInfo.may_bypass`: the thread may run without approvals though
  its `mode` does not say so. While no mode was chosen and Claude has not
  said which it is in, `mode` is `default` whatever Claude's own settings
  (`permissions.defaultMode`) start it in; this is true then if they name
  `bypassPermissions`, or are not read yet (they are by the reply to
  `session.open`). This server always sends it, 0.5.0 never does: without
  it a client cannot tell.
- `backend` (`{id, name}`) on a chat of `chats.list` and `chats_changed`,
  and on a session's record: the agent CLI it runs on, absent for Claude
  Code. `chats.list` also has the open threads of the other agents, which
  it left out. Older clients ignore the field.

## 7

- `session.open` gains `env`: the opening shell's toolchain variables.
  A thread the open makes keeps the ones the server allows (PATH, venv,
  Node and the names in `H7_ENV_ALLOW`), runs its CLI in them, and keeps
  them across restarts. `/info` shows them.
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
  every UI piece, no new fields in `hello_ok` or errors. A new optional
  field in a record or an event (`SessionInfo.interrupted`,
  `user.send_id`) is sent to every client: one that does not know it
  ignores it.
- `hello_ok` gains, on a protocol-7 connection, `conn` (the connection's
  number), `caps` (those granted: the declared ones the server knows) and
  `limits` (`max_line`, `backlog`, `max_backlog`).
- A protocol-7 client gets `screen` and `popup` pieces only with
  `ui.screen`, `keys` with `ui.keys` and `list` with `ui.list`, live, on
  attach and in `ui.load`.
- A second `hello` on one connection is refused (`bad_request`); the
  connection goes on.
- `session.open` gains `full`: the reply carries the whole transcript,
  and the thread's pieces follow, even to a window on that thread
  already (one that dropped them). Without it such a window gets none.
  Servers honour it from 0.5.0, with no capability: a 0.4.0 server
  ignores it and answers such a window with no transcript.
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
- Tap kind `lock`, opt-in in the same way: each time a timed server lock
  was taken and let go (`body.type` `lock.held`, with `lock`, `site` as
  `file:line`, `wait_ns` and `hold_ns` in nanoseconds). The server reads no clock for
  it unless such a tapper exists. Not sensitive. These records are
  server-wide: a filter's `conns`, `client_kinds` and `sessions` do not
  narrow them. A server that has them grants capability `debug.lock`;
  a `debug.tap` naming `lock` without that grant is `forbidden`.
- A client of kind `debug` is read-only: anything but `debug.*`,
  `sessions.list`, `chats.list` and `backends.list` is `forbidden`.
- Capability `ui.form`: the `form` UI piece, typed fields (`toggle`,
  `number`, `text`, `choice`, `multi`, `text_list`, `path`) a client edits
  itself, and the client message `ui.form.reply` (`ui_id`, `rev`, `op`:
  `save` with the changed `values`, `reset` of one field, or `cancel`). A
  client without it, protocol 6 included, never gets a form.
- Capability `commands.claude`: when a plugin's command shadows a
  Claude command, `commands.list` lists Claude's as `claude:<name>`, with
  `sends` (the name Claude gets) on the row. When `claude:<name>` is a
  real command's, Claude's row keeps `<name>`, `runs: false`, with
  `sends` the same name: picked, the client sends it as typed (a
  `session.send` of `/<name>`, no `command.run`). `session.send` of
  `/claude:<name> ...` goes to Claude as `/<name> ...`, resolved when it
  is sent, unless `claude:<name>` is a real command (a skill of that
  name). The `claude:` prefix is read in any case (`/Claude:<name>`);
  the name, and the check for a real `claude:<name>` command, are matched
  as typed. Any name but a built-in's is sent, with a row or not
  (`/claude:clear` under a script's `/clear` sends `/clear`). A Claude
  plugin named `claude` is known only once the CLI reports its commands:
  before that, its `/claude:<name>` goes to Claude as `/<name>`. An H7
  built-in's name (`/claude:help`) gets no row and its send is refused
  (`bad_request`): the built-in stands in for Claude's. When the plugins
  do not list their commands in time, a `/claude:` send and
  `commands.list` use the folder's last list (kept current as scripts
  reload), and are `busy` only when there is none. A client without it
  gets the list as before and its text as typed.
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
- `session.send` takes an optional `send_id`, the client's own id for
  the message. Its reply is then `{send_id, state, duplicate}`: `state`
  is `sending`, `queued`, `accepted`, `interrupted` (the server stopped
  before its turn ended), `withdrawn` (taken back from the queue with
  `session.queue` `withdraw` before it went: the agent never had it) or
  `unknown` (the server stopped while sending it, or before the agent
  saved a new thread's first message: it may have reached the agent;
  send it again with a new id). A queued message keeps its id in the
  server's queue, across restarts too: it is still `queued` after one,
  and its turn's `user` event carries the id when it goes. The thread
  keeps the last 32 ids across restarts, and an id it has is never sent
  again (`duplicate: true`). An empty `send_id`, or one over 128 bytes,
  is `bad_request`.
  `accepted` means written to the agent's input: if the agent stops
  during that turn, the id becomes `unknown`. A reply is `sending` when
  the message is not written yet a moment after (an agent that does not
  read its input): it is `accepted` once it is, and `unknown` if the
  server stops first. One steered into a running turn (`steer`) is
  `accepted`. One that the agent stopped before it was written was not
  sent, and may be sent again (the reply is then an error).
- The `user` event of a message sent with a `send_id` carries it
  (`send_id`), so the window that sent it knows which message's turn
  started. Every client gets it, protocol 6 included; scripts never see
  it.
- `SessionInfo.interrupted`: the thread was held again after the server
  stopped mid-turn, and no turn ran since. Sending `continue` goes on.
  Every client gets it, protocol 6 included.
- Capability `output.delta`: each `tool_output` event is what the tool
  adds to its output, which may end mid-line; the next goes on with that
  line. A client without it, protocol 6 included, gets whole lines, as
  before: a delta that goes on with a line still open comes with that
  line again, whole, and one that only ends it does not come.
- `server.update_ready {version}`: `h7 update` has `version` ready and
  waits for every thread to be idle before it stops the server. A
  version is 1 to 64 characters on one line, else `bad_request`.
  Capability `update`: such a client gets `update_ready {version}` then,
  and after its `hello` while the update waits, and `update_ready` with
  no `version` once the updater's connection closes.
- `Agent.parent`: the id of the subagent that started it, for a subagent
  of a subagent. A `Workflow` call of Claude's is an `Agent` too, of the
  kind `workflow`. Every client gets both, protocol 6 included.

## 6

`SessionInfo.asks`, `Agent.todo`, the `list` UI piece, `ui.key` with
`row`, and `open_agent` with `session_id` and `back`.
