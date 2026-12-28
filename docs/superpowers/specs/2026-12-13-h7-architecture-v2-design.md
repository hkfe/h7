# H7 architecture v2: Rust server, TypeScript TUI, Luau plugins

Status: approved by the owner on 2026-12-13. Replaces the "One process" and
TUI parts of `2026-12-13-h7-iteration-02-design.md`; everything else there
(no migration, Claude only, the real `claude` CLI in structured mode, H7
keeps no copy of chats) still holds.

## Shape

```
h7 (TUI)                    JSON lines over a local pipe        h7-server (Rust)
TypeScript + OpenTUI   <---------------------------------->    h7-core     sessions, core API
Bun-compiled .exe          requests, replies, events            h7-claude   drives `claude`
                                                                h7-history  reads ~/.claude
                                                                h7-lua      Luau plugins
```

- **One server per machine** (per H7 home). The first `h7` starts it. It
  keeps running when windows close. `h7 stop` ends it.
- **The server owns every session.** Closing a window never stops a chat;
  a window that opens it again sees it live.
- **The TUI has no business logic:** drawing and keys only. Everything it
  shows comes from the server.
- **Luau plugins run in the server.** They add commands, hear events, drive
  sessions, and show UI only through the plugin UI pieces below, so they
  work in any future frontend.
- **Built-in commands** (`/clear`, `/model`, `/mode`, `/resume`, `/rename`,
  `/pin`, `/unpin`, `/help`, `/quit`) move into a bundled Luau script in the
  server, `builtin.luau`, embedded in the binary. `/resume`, `/help` and
  `/quit` are UI actions: the script asks the TUI for them with a `ui`
  event (see below).

## Repo layout

```
crates/
  h7-claude/  h7-history/  h7-core/  h7-lua/   (kept)
  h7-protocol/   message types, framing, version; generates TS types
  h7-server/     the server binary: listener, connections, sessions
  fake-claude/   (kept, tests only)
tui/             the TypeScript app (Bun + OpenTUI)
  src/protocol.ts   generated from h7-protocol; never edited by hand
scripts/build    builds h7-server and the TUI into dist/, with tools/h7pkg
plugin-registry/ every plugin, the defaults too: <name>/ and index.json
tools/h7pkg/     the plugin install handler (Python, standard library)
scripts/registry.py  builds and checks plugin-registry/index.json
```

`h7.exe` (the TUI) finds `h7-server.exe` next to itself, or via
`H7_SERVER`.

## Transport

- Windows: named pipe `\\.\pipe\h7-<hash>`, where `<hash>` is the first 12
  hex characters of the SHA-256 of the H7 home's canonical path (lowercased
  on Windows). Unix: socket `<h7-home>/h7.sock`.
- The canonical path: create the home folder if it is missing, resolve it
  (`realpath`), and on Windows drop a `\\?\` prefix (`\\?\UNC\srv\x` is
  `\\srv\x`). The hash is over the lowercased path's UTF-8 bytes, in
  lowercase hex. Example: `C:\Users\me\.h7` gives `\\.\pipe\h7-c48c9deae24f`.
  `h7_protocol::transport` implements it.
- H7 home: `H7_HOME` if set, otherwise `~/.h7`. The pipe name is always
  derived from the resolved home, set or not (iteration 01's bug was hashing
  only when `H7_HOME` was set).
- Framing: one JSON object per line (UTF-8, `\n`). Lines over 16 MiB are an
  error and close the connection. The server never sends one: an event over
  1 MiB (8 MiB for an approval or question) has each long text cut to its
  first 64 KiB with a note of what was cut (harder, down to 256 bytes, if
  that is not enough), and a long transcript comes in parts (below). An
  approval or question is never left out: one still too large shows a stub
  input (or a question that can only be skipped, which tells Claude it
  could not be shown). Either is marked `cut`: a cut approval can be
  allowed or denied, not edited; a cut question offers its options and Esc
  but no typed answer, and the server answers Claude under the question
  texts it asked, not the cut ones.
- Startup: the TUI tries to connect. If nothing listens, it starts
  `h7-server` detached, then retries for up to 5 s. The server writes
  `<h7-home>/server.log`.
- A second server for the same home exits at once if the pipe is taken.

## Protocol

Version `5` (version 1 had no `always`; version 2 sent a transcript in
one reply and had no `session.close` or `cut`; version 3 had no
`sessions_changed` and no `seq` in session replies; version 4 had
`session.attach`, `session.close` with `if_unused`, `instance` in
`hello_ok`, and ids that started over with each server). A TUI that meets a server
of another version says to run `h7 stop`; a server that meets an older
TUI tells it to update H7, so an old window never shows a long chat cut
short. Every message has a `type`. Requests carry an `id` (a
client-chosen integer); the reply has the same `id`.

### Handshake

```json
{"type":"hello","id":1,"protocol":6,"client":"h7-tui","version":"0.1.0"}
{"type":"hello_ok","id":1,"protocol":6,"server_version":"0.1.0","epoch":3}
{"type":"error","id":1,"code":"protocol_mismatch","message":"..."}
```

`epoch` is this server's: each server of the home has a higher one than
the last, and thread ids (`s{epoch}-{n}`) are kept across restarts, so an
id names one thread for good. A client hears nothing else before its `hello_ok`.
When a client asks `server.stop`, every client first gets
`{"type":"server_stopping"}`: the server goes on purpose.

### Replies

```json
{"type":"ok","id":7,"result":{...}}
{"type":"error","id":7,"code":"...","message":"..."}
```

Error codes: `protocol_mismatch`, `bad_request`, `not_found`, `busy`,
`claude_failed`, `internal`. A line that is not a valid request gets a
`bad_request` error, with the request's `id` if one could be read and no
`id` otherwise; the connection stays open.

### Requests

| `type` | Fields | `result` |
|---|---|---|
| `chats.list` | `cwd`, `scope: "here" \| "all"` | `{chats: [Chat]}` |
| `session.open` | `session_id?`, `chat_id?`, `cwd`, `full?` | `{session: SessionInfo, transcript: [Event], more: bool, seq}` (puts the window on thread `session_id` if the server holds it, else on chat `chat_id`'s thread, reopened if need be, else on a new thread in `cwd`; the window leaves the thread it was on. Only a `chat_id` that names no chat is `not_found`. A window that opens the thread it is on gets no transcript again, unless `full`) |
| `session.detach` | `session_id` | `{}` (the window leaves the thread; it is on none) |
| `session.close` | `session_id` | `{}` (ends it for good: its `claude` stops, its windows get `ended`) |
| `session.send` | `session_id`, `text` | `{}` |
| `session.approve` | `session_id`, `request_id`, `decision: "allow" \| "always" \| "deny"`, `input?`, `reason?` | `{}` |
| `session.answer` | `session_id`, `request_id`, `answers: {question: label}` | `{}` |
| `session.interrupt` | `session_id` | `{}` |
| `session.set_model` | `session_id`, `model` | `{}` |
| `session.set_mode` | `session_id`, `mode` | `{}` |
| `session.agent` | `session_id`, `agent_id` | `{agent: Agent, events: [Event]}` (a subagent and its own events so far) |
| `sessions.list` | | `{sessions: [SessionInfo]}` |
| `commands.list` | `session_id?`, `cwd` | `{commands: [Command]}` |
| `command.run` | `session_id?`, `cwd`, `name`, `args` | `{handled: bool}` (`false`: send the text to Claude) |
| `ui.reply` | `ui_id`, `value` | `{}` (answer to a plugin pick-list) |
| `ui.load` | `cwd` | `{pieces: [{ui_id, piece}]}` (the folder's `theme` and `keys`) |
| `ui.key` | `session_id?`, `cwd`, `key`, `view?`, `columns`, `rows` | `{handled: bool}` (a key scripts bound, or one for their screen or popup `view`) |
| `server.stop` | | `{}` then the server exits |

A client is on one thread at a time, the one it last opened, and receives
`event` messages for it until it opens another, detaches or disconnects.
A thread nobody used (no chat yet, nothing in its transcript, not busy,
waiting or background) ends when its last window leaves it, as by
`session.close`; a mode or model change alone does not count as use. A client that stops reading is
disconnected: when more than 4 MiB of messages (each counted as its line
plus 64 bytes, until it is written) have waited for it for 30 s, or 64 MiB
at once (`conn.rs`; tests set `H7_OUTBOX_STALL_MS`, and
`H7_IDLE_TIMEOUT_MS` for dormancy; neither is taken under 100 ms). A
session reply's lines count once made, towards the 30 s rule only (a long
chat alone never drops a window). A window that only pauses (a console
held by a text selection) keeps up; one disconnected reconnects and
reopens its thread (see The TUI). Messages are turned into lines when
queued, so what waits is what it costs; one message for many clients is
encoded once and the line shared.

### Sessions in the server

- `session.open` with the `chat_id` of a chat a session already holds
  attaches to that session instead of starting a second one.
- A session's transcript is the stored chat, then every event since it was
  opened, except the `text_delta`/`thinking_delta` events of blocks that
  have finished (a `text`, `thinking`, `tool_call`, `turn_ended` or `ended`
  drops them).
- A session stays awake while a client is attached, a turn runs, a
  subagent still works (it may run on after the turn), or an approval or
  question waits for an answer. Once none of these has held
  for 30 minutes (`IDLE_TIMEOUT` in `hub.rs`; tests set
  `H7_IDLE_TIMEOUT_MS`), it goes dormant: its `claude` process stops and
  its transcript is let go (the hub's log and the core's history), but
  the session stays, with its id, title, folder, background flag and
  name, model, mode, effort and "don't ask again" rules, listed with
  `dormant: true`. A window that attaches gets its transcript read again
  from Claude's files; a message (from a window or a plugin) reads it and
  starts `claude` with `--resume`; either way it is awake again. A session
  that never had a chat holds nothing worth keeping: it is closed instead.
  Scripts hear each of `dormant`, `woke` and `closed` once per change.
  Every session's `claude` stops when the server stops.
- Threads outlive the server: each session with a chat is kept in
  `<home>/threads.json` (its id, chat id, folder, title as listed, model,
  mode, effort, rules, and who started it in the background, as what,
  and whether that ended). `bypassPermissions` is kept only for a thread a
  plugin started in it, and comes back only while that plugin may still
  turn approvals off (a default plugin, or `bypass` in `[plugins.allowed]`);
  any other thread comes back, and wakes from dormancy, in the config's
  mode. The list is
  written by one writer, the thread that tells windows of changes, after
  every change and before the windows hear of it (at most every 50 ms),
  each thread as its session is at that moment, outside the hub's lock, through a temporary
  file of the server's own that is flushed to disk and renamed over the
  last list (tried again for a moment on Windows if another program has
  it open), and once more as the server stops. A thread that does not
  parse is skipped; a file that does not parse at all is moved to
  `threads.json.bad`. The next server
  reads it first and holds each again as a dormant session, the same
  state as one gone dormant when idle, before it serves any client (so a
  window that reopens its chat at once gets its settings). Nothing of a
  chat is read for this, only the listing of Claude's project folders: a
  thread whose chat file or folder is gone is not held again (logged).
  Nothing overwrites the file until all are back. Only
  `session.close` forgets a thread. The file also holds the home's epoch:
  each server start writes it one higher before it holds anything. A new
  thread's id is `s{epoch}-{n}`, and a kept thread keeps its id, so an id
  names one thread across restarts and is never another's.
- `session.close` ends a session at once. The TUI never closes or
  detaches a thread it leaves (switching or quitting): the server ends
  one nobody used when its last window goes, checked under the same lock
  as the move.
- A dormant or closed session's `claude` stops even if a plugin still
  holds a handle to it, and that handle cannot start it again. A new
  session for the same chat starts only once the old `claude` has
  stopped, so a chat never has two.
- A new effort applies from the next message: `claude` restarts with
  `--resume` and `--effort` between turns (a `notice` says so), and the
  old one gets 5 s to finish writing the chat before it is stopped. While
  a subagent still works it is not restarted (that would kill the agent):
  a `notice` says the effort waits, and the first message after the
  agents finish restarts it.
- Besides `h7-claude`'s events, the server sends `status` whenever model,
  mode or busy change, a `notice` (`warn`) when a turn ends early, and a
  `notice` when the conversation was compacted.
- Every process the server starts ends with it, however it ends: on
  Windows the server puts itself in a Job Object that kills its processes
  when its handle closes (`job.rs`); a `claude` that is dropped, or a
  headless call that times out, is stopped and reaped at once.
- No `claude` can hold up another session or window. Its stdin is
  written by a thread of its own through a queue of 64 lines (a `claude`
  that lets the queue fill has stopped reading and is killed); a `claude`
  that goes gets a second to exit on a thread of its own. The hub's lock
  is never held across file I/O or a session's lock: the hub keeps each
  session's status as read after its last event.
- `h7-server` reads `H7_HOME` and `CLAUDE_CONFIG_DIR` like the core does.
  One server per home: before it touches the home it takes an OS lock on
  `<home>/server.lock`, held until it exits. If a server answers on the
  pipe it exits with a failure code at once; if the lock is held but
  nobody answers (the last server is still stopping) it waits for it, up
  to 15 s. It removes its Unix socket as it stops only if the file is
  still the one it made.

### Events (server to client, no `id`)

```json
{"type":"event","session_id":"…","seq":42,"event":{"kind":"text_delta","text":"…"}}
```

`seq` increases per session; a transcript returned by `session.open` ends
at the seq the live stream continues from, which the reply gives as `seq`
(a `session_updated` takes no seq of its own; `rev` orders records). The
server moves the window and sends the reply under one lock, so nothing of
the thread it left follows the reply and every live event of the new one
does: a client applies the transcript and then every `event` in order,
with nothing to drop. A transcript over about 4 MiB
comes in parts: the reply holds its latest events and `more: true`, then
`{"type":"transcript","id":<the request's>,"session_id":…,"events":[…],"last":bool}`
messages carry the earlier events, oldest first, before any live event. The
TUI's client puts them together before the request resolves.

Event `kind`s, matching `h7-claude`'s events:
`started {session_id, model, cwd, tools, mcp_servers, slash_commands}`,
`user {text}`, `text_delta {text}`, `thinking_delta {text}`,
`text {text}`, `thinking {id, text, duration_ms?}`, `usage {output_tokens}`,
`tool_call {id, name, input}`, `tool_output {id, text}`,
`tool_result {id, output, is_error}`,
`approval_needed {request_id, tool, input, always?, agent_id?, cut?}`,
`question {request_id, questions, agent_id?}`,
`approval_cancelled {request_id}`,
`turn_ended {usage, cost_usd, duration_ms, context_used, context_window}`,
`status {model?, mode, busy}`, `ended {reason}`, `notice {text, level}`,
`agent {agent}`, `agent_event {agent_id, index, event}`, `todos {todos}`.

- `questions`: `[{question, header, multi_select, options: [{label,
  description}]}]`.
- `thinking`: a finished thinking block (from the assistant message's
  `thinking` or `redacted_thinking` block). `id` is `t1`, `t2`, ... per
  session; `text` is empty when the thinking is redacted; `duration_ms` is
  the time from the block's start (`content_block_start`, or its first
  delta) to its end, when the server saw both. It ends the block: its
  `thinking_delta`s leave the transcript.
- `usage.output_tokens`: the running turn's output tokens so far (the sum
  of its messages' `message_delta` usage); it starts again at each `user`.
- `tool_output`: output of a running tool, from a `tool_progress` line
  that carries text (`output` or `content`). The CLI's own Bash tool
  reports no output until it ends, so this is rare.
- Subagents: Claude's `Task` (or `Agent`) tool starts one; the CLI's lines
  of its work carry `parent_tool_use_id` (h7-claude's `Event::Nested`).
  `h7_core::agents` follows them per session: `agent {agent}` whenever
  one changes (`Agent` below), and `agent_event {agent_id, index, event}`
  for each of its own events (`text`, `thinking` with id
  `<agent_id>-t<index>`, `tool_call`, `tool_result`, `tool_output`;
  `index` counts from 0 per agent). Its own events are sent live but are
  not in the session's transcript; `session.agent` returns them. The
  transcript keeps only each agent's latest `agent` event.
- An agent is `waiting` while one of its approvals or questions is open:
  the CLI's `can_use_tool` names the tool call (`tool_use_id`), and
  `approval_needed`/`question` then carry the agent's id in `agent_id`.
  It is `done` or `failed` (an error result) once its Task call has its
  result, and `failed` if `claude` stops first.
- `todos`: the main agent's latest `TodoWrite` list (the transcript keeps
  only the latest). A subagent's are in its `Agent.todos`.
- `approval_needed.always`: what "Yes, and don't ask again this session"
  would allow: a shell command's program, plus its subcommand for tools
  that have one (`cargo test`, `git push`, `psql`); for a file tool, the
  folder of the approved file and below (`Edit in C:\code\src`, never
  inside `.git`, `.h7`, `.claude` or `.ssh`, never with `..`); for
  WebFetch, the URL's host (`WebFetch of docs.rs`); otherwise the tool's
  name (`Glob`); absent for a compound command (`&&`, `;`, `|`,
  redirects) and for MCP tools.
  `session.approve` with `decision: "always"` allows the request and adds
  the rule to the session (`h7_core::Rule`): later requests it covers are
  allowed by the server and never reach a client.
- `approval_needed.cut`: its input was cut to send. It can be allowed
  (Claude gets the whole input the server kept) or denied, not edited:
  `session.approve` with an `input` for it is a `bad_request`, and the TUI
  does not offer `e`.
- `approval_cancelled`: Claude withdrew an approval or question (after an
  interrupt, say); the client drops its card.
- `turn_ended.usage`: the CLI's own `usage` object for the turn, as is.
  `context_used` is the tokens in context after the turn.
- `notice.level`: `info`, `warn` or `error`.

### Every thread, to every client

```json
{"type":"sessions_changed","sessions":[SessionInfo],"removed":["s3"],"full":true}
```

Every client hears of every session, attached or not: right after
`hello_ok` it gets every session there is (`full: true`, which replaces
what it knew); then, when a session is added, its record changes (busy,
waiting, title, attached windows, background, `since_ms`, `action`: the
tool call the turn runs now, gone once it has its result) or it
is removed (closed: by `session.close`, when its last window left it
unused, or idle before it had a chat), every client gets the new records
and the removed ids. Changes within 50 ms (`COALESCE` in `hub.rs`) come
as one message, and text as it streams changes no record, so a turn sends
a handful. A client keeps the record with the highest `rev` of each
session.

### Plugin UI pieces (server to client)

```json
{"type":"ui","ui_id":"…","session_id":"…?","piece":{...}}
```

`piece.kind`:
- `status {key, text, style?, spans?}`: a segment on the right of the
  TUI's status line, in order of `key`; `spans` (styled) are shown instead
  of `text` (the same text, plain). Empty text removes it.
- `notice {text, level: "info"|"warn"|"error"}`: a one-off line.
- `pick {title, options: [{label, description?}]}`: the TUI shows a
  pick-list and answers with `ui.reply` (`value` = the chosen index,
  counted from 0, or `null` if dismissed).
- `panel {key, title, lines: [[{text, style?}]]}`: a block of styled lines
  shown above the composer; empty `lines` removes it.
- `action {name: "resume"|"help"|"quit"|"clear_screen"|"open_agent"|
  "open_session"|"compose", arg?}`: built-in UI actions; `open_agent`
  switches to the transcript of subagent `arg`, `open_session` to session
  `arg` (the TUI opens it, and the server moves the window there);
  `compose` puts `arg` in the input for the user to edit and send.
- `theme {name, colors: {name: "#rrggbb"}}`: the palette. The TUI paints
  with it (its own built-in palette until one comes) and never paints the
  window's background.
- `keys {bindings: [{key, description, after_ms?}]}`: keys scripts bound
  (`ctrl+b`, `f2`, ...). The TUI sends them with `ui.key` when it does not
  use them itself; `idle` is sent once after `after_ms` without input.
- `screen {key, lines, view?: {agent_id}, hint?: [span], tick_ms?,
  transition?}`: a full-window view; a newer one with the same key
  replaces it. Keys go to it (`ui.key` with `view` = its key), and a
  `tick` key every `tick_ms`. `view` shows a subagent's transcript under
  the lines; `hint` is a line at the bottom.
- `popup {key, title, right?, footer?, lines, width?, transition?}`: a box
  over the chat at the right; keys go to it as to a screen. Ctrl+C closes a screen
  or popup in the TUI whatever the script does with keys, so none can
  trap the user; the TUI then sends it the key `close`, the server drops
  the view first, and the script forgets it (or it would draw it again)
  and calls `ctx.close`, so other windows drop it too.
  A popup takes keys only while it shows: not under a subagent's view,
  the picker, the `/` or `@` list, or an approval or question waiting
  (it hides until that is answered). Like a card, a popup that comes
  into sight takes no Enter or characters for 1 s. Switching to another
  chat closes the window's popups, and their scripts get `close`.
- `close {key}`: closes the screen or popup. A folder's scripts share
  their views, so the server sends a `close` to every window on a chat
  in that folder, not only the one whose key closed it.
- `label {target, text, style?}`: a few words for a transcript item, e.g.
  the topic of thinking block `target` (its id); empty text removes it.
  `style` may carry an `anim` (the thinking plugin fades its labels in).
- `motion {tokens, easings, presets, reduced, fps?}`: how things move (see
  Motion below). It comes in the `ui.load` reply with `theme` and `keys`.

`style`: `{fg?, bg?, bold?, dim?, italic?, underline?, spin?, anim?}`. A
colour is a palette name (`accent`, `t3`, `ok`, `err`, `user_bg`, ...;
also `green`, `red`, `yellow`, `blue`, `magenta`, `cyan`, `dim`) or
`#rrggbb`. `spin`: the client shows an animated spinner frame instead of
the text (the `spinner` preset). `anim`: the span moves (below).

### Motion

Smoothness happens in the client, never over the wire: a plugin says
*what* moves, once, and the TUI draws it on its own frame clock. Nothing
sends frame after frame.

`anim` (on a span's style): `{kind?, preset?, ms?, ease?, loop?,
delay_ms?, from?, to?, strength?, width?, frames?, from_value?}`. Fields
left out come from `preset` (a name in the `motion` piece), then the
kind's defaults.

| `kind` | What moves | Defaults |
|---|---|---|
| `spin` | the text is `frames[i]`, a new one every `ms` | the `spinner` preset's frames, 80 ms, loops |
| `pulse` | the colour swings from the span's own to `to` (by `strength`) and back, every `ms` | `gold`, 1200 ms, `sine`, loops |
| `sweep` | a light of `to`, `width` cells wide, crosses the text in `ms`, then rests `delay_ms` | `forge_light`, 4 cells, loops |
| `fade` | the colour goes from `from` (default `bg`) to the span's own, or from its own to `to`, in `ms`, once | `normal`, `enter` |
| `tween` | like `fade` between `from` and `to`; with `from_value`, the first number in the text counts from it | `normal`, `standard` |

`delay_ms` also waits before the first run. A one-off (`fade`, `tween`)
starts when the client first shows that span (the same text and anim in
the same place keep their start).

`transition` (on a `screen` or `popup`): `{kind: "fade"|"dissolve", ms,
ease?, first_only?}`. When the piece's lines change (or it first shows),
the client blends from what it showed to the new lines over `ms`:
`fade` fades each changed cell out and its new text in; `dissolve` makes
each changed cell switch at its own moment, each braille dot on its own,
while colours blend. `first_only` blends only when the piece first
shows. The screensaver's generations dissolve into each other this way.

`motion {tokens: {name: ms}, easings: {name: [x1, y1, x2, y2]}, presets:
{name: anim}, reduced, fps?}`: timing tokens (`fast` 120, `normal` 240,
`slow` 480, `step` 80, `generation` 330, `refresh` 1000, ...), easings as CSS `cubic-bezier` control points
(`linear`, `standard`, `enter`, `exit`, `sine`), and the named animations
(`spinner`, `spinner_dots`, `spinner_line`, `twinkle`, `flicker`, `pulse`,
`ember_sweep`, `bead`, `bead_idle`, `fade_in`, `fade_out`, `tween`). The
TUI's own animations use them too: the working spinner (`spinner`,
`flicker`), the home screen's light (`ember_sweep`) and the composer's
glow while a turn runs (`bead`, `bead_idle` while only agents do).
`reduced` turns every animation into a still frame. `fps` is the frame
rate to aim for. The bundled `motion.luau` sends it; the TUI has the same
values built in until it comes.

Who gets a piece:
- From a `command.run` or a `ui.reply`: the client that sent it, before the
  reply. Its `session_id` is the command's session, if any.
- From a `ui.key`: the client that sent it, before the reply.
- `status`, `panel` and `label` pieces of a session go to all its clients
  instead, and the server keeps the latest per key: a client that opens
  the thread later gets them right after the `session.open` reply.
- `theme` and `keys` come in the `ui.load` reply, and again to a folder's
  sessions when its scripts reload.
- From an event handler: all clients of the session.
- `ui_id`s are unique while the server runs. A pick is answered once;
  another `ui.reply` for it gets `not_found`.

### Built-in commands

`builtin.luau` (in `h7-server`): `/clear` sends `action clear_screen` (the
TUI clears its screen and opens a new session in its folder);
`/resume`, `/help` and `/quit` send their actions; `/model` and `/mode`
set the session's model or mode, or with no argument show it in a notice;
`/rename <name>`, `/pin` and `/unpin` change H7's extras for the chat and
confirm with a notice. Without a session, or before the chat has a Claude
id, they answer with a `warn` notice. `command.run` trims `args`.

`/plugin <command>` is H7's own too, but handled by the server in Rust
(`pkg.rs`), not by `builtin.luau`; `commands.list` lists it after the
built-ins. See "Plugin registry" below.

### Plugins

One global Luau runtime on the server runs `builtin.luau`, then
`<h7-home>/scripts` (the user's plugin folder, where the default plugins
are seeded), once for every thread: its plugins hear every thread's
events (each event carries `session_id`, the thread's id). A trusted
folder's own `<folder>/.h7/scripts` run in a small runtime of their own,
which hears only the threads in that folder: it is made when one needs
it and goes after 10 minutes with no thread there
(`H7_FOLDER_IDLE_SECS` in tests). Its plugins may `h7.require` the home
plugins as libraries: such a module registers no handlers, commands or
keys there, and acts as the folder plugin that called it, so it brings
no permissions. In that folder, its commands, keys and lasting pieces
(theme, motion, working words) replace the global ones of the same name
(`commands.list` shows them with `detail = ".h7/scripts/<file>"`); a
window that moves to a thread in another folder gets that folder's
lasting pieces as sessionless `ui`. Scripts reload when a file changes.
A folder's
`.h7/scripts` came with the folder (a cloned repo), so they load only once
the user trusts the folder: the first `ui.load` for a folder that has
scripts carries a `pick` ("Trust the scripts in ...?"), once per folder
while the server runs; "Trust this folder" records it in
`<h7-home>/trusted.json` (`{"version": 1, "folders": [...]}`, resolved
paths, lowercased on Windows) and loads them at once; "Don't load them"
lasts until the server restarts. Each of those
folders holds loose scripts (`hello.luau`) and plugin folders
(`motion/init.luau` plus any other files). A plugin folder's other
`*.luau` files are its modules, loaded only when required
(`h7.require("motion/easings")`). In one folder a loose script
replaces a plugin folder of the same name; `plugins.disabled = ["saver"]` in `config.toml` turns any
plugin off by name. With a `session_id`, `commands.list` and `command.run` use
the session's folder (and its CLI's slash commands); otherwise `cwd`. A
plugin call with no thread (`h7.run`, `h7.complete`, `h7.agents.start`)
takes a relative folder from the window's, and a callback remembers the
folder of the call that started it.

```lua
h7.command(name, description, function(args, ctx) end)
h7.on(kind, function(event, ctx) end)   -- protocol events, or "*"; also
                               -- opened, attached, detached, dormant,
                               -- woke, closed (once per change) and
                               -- agent_event (a subagent's own event,
                               -- {agent_id, index, event}); "*" hears
                               -- neither it nor text_delta and
                               -- thinking_delta: only their own handlers
h7.rename_chat(chat_id, name)  h7.pin_chat(chat_id, pinned)
h7.chat(chat_id)               -- {name, pinned, named_by} or nil;
                               -- named_by is the plugin that last renamed it
h7.theme(name, colors)         -- the palette; the last one set wins
h7.key(key, description, function(ctx) end, {after_ms = n}?)
h7.motion(spec)                -- the motion piece: {tokens, easings,
                               -- presets, reduced, fps}; the last one wins
h7.config(key)                 -- a config.toml value: "thinking.summary"
h7.about()                     -- {version, ref, os, arch, home}: this H7
h7.sessions()                  -- every session: {session_id, cwd, busy,
                               -- waiting, ...} (SessionInfo), as clients
                               -- last heard it, and the `key` of its
                               -- handle; calling it sends nothing
h7.session(id)                 -- a thread by its id (`s1-2`) or its chat's
                               -- id (or one the chat had), or nil
h7.with(session, fn(ctx))      -- runs fn now with a ctx about session;
                               -- what it shows goes to that thread's
                               -- windows. Not nested for another thread
h7.after(ms, fn(ctx))          -- runs fn once, ms from now (0 to a day);
h7.every(ms, fn(ctx))          -- or every ms (at least 250). Both return
                               -- a timer with :cancel(); ctx.session is
                               -- nil (use h7.with). At most 64 a plugin;
                               -- they go on a reload or when the plugin
                               -- or its folder's runtime goes. What they
                               -- show reaches the runtime's threads
h7.require(name)               -- another script's module: what its file
                               -- returns ("motion" for motion.luau)
h7.agents.start({cwd, prompt, name, model, mode}, fn(result, ctx))
                               -- a background session (permission
                               -- `agents`): {session_id} or {error}
h7.run({cmd, args, cwd, timeout, input}, fn(result, ctx))
                               -- runs a program (permission `run` and a
                               -- `--! run: gh, git` line; no shell):
                               -- {code, stdout, stderr} or {error}

ctx.session                    -- nil without one: send, interrupt,
                               -- set_model, set_mode, status, history,
                               -- agents, todos, id (nil once closed),
                               -- key, info (its h7.sessions() item).
                               -- Driving (send, interrupt, set_*) a
                               -- thread other than the one the event or
                               -- command is about needs permission
                               -- `sessions`, which the user is asked
                               -- for once (the call waits for Allow),
                               -- and the plugin's own handle
ctx.size                       -- {columns, rows}, with a key
ctx.notify(text, level?)       -- notice; level "info" (default)|"warn"|"error"
ctx.status(text_or_spans, style?)  -- status piece, keyed by the script's file
ctx.panel(key, title, lines)   -- lines: strings or lists of spans: a string,
                               -- {text, style} or {text, fg = .., bold = ..}
ctx.pick(title, options, function(index, ctx) end)
                               -- options: strings or {label, description};
                               -- index counts from 1, nil if dismissed
ctx.screen(key, lines, {view = {agent_id}, hint = spans, tick_ms = n,
           transition = {kind, ms, ease, first_only},
           on_key = function(key, ctx) end}?)
ctx.popup(key, {title, right, footer, lines, width, transition},
          function(key, ctx) end?)
                               -- on_key gets "close" once the window
                               -- closed the view itself (ctrl+c)
ctx.list(key, {title, placement, columns, rows, selected, right, keys,
          empty, width, transition}, function(key, ctx) end?)
                               -- a list the window lays out: see below;
                               -- ctx.row is the selected row's id
ctx.close(key)                 -- closes a screen, popup or list
ctx.label(target, text, style?) -- e.g. ctx.label("t3", "parsing argv")
ctx.action(name, arg?, {session_id?, back?}?)
                               -- "resume"|"help"|"quit"|"clear_screen"|
                               -- "open_agent" (arg: an agent id; session_id:
                               -- its thread, when not the window's; back: a
                               -- key sent when Esc closes it)|"open_session"
ctx.window                     -- the window a key came from; nil for events
h7.window(id, function(ctx) end) -- as in window id; false once it is gone
```

A `list` piece is data any client can draw: `columns` (`{key, min, max,
flex, drop, align, kind}`; a narrow window drops the highest `drop`
first; `kind = "ago"` cells are `{ago_ms}` stamps the client prints as
`41s`/`9m`/`2h`/`1d` and counts up itself), `rows` (`{id, depth, mark,
glyph, cells, dim, heading}`; the client draws tree connectors from
`depth`, and a heading cannot be selected), `placement` (`screen` or
`popup`), `selected` (applied when the list first shows or its row is
gone), `keys` (`[{key, label}]`) and `empty`. The client measures text by
display width, moves the selection itself and keeps it on its row id
across redraws, and sends the other keys as `ui.key` with `row`, the
selected id.

A script error shows as an `error` notice.

Dependencies: a script is also a module, the value its chunk returns
(`return motion`). `h7.require("motion")` gives that value, loading
`motion.luau` first if it has not loaded yet, so a script always loads
after what it needs whatever the file names; each script loads once. The
name is found like any script (`motion/init.luau` or `motion.luau`). A
dependency that is missing, turned off by `plugins.disabled`, broken, or
part of a cycle stops the script that needs it with one `error` notice
(`script saver.luau: needs the motion plugin, which is turned off
(plugins.disabled in config.toml)`); the other scripts still load.

Default plugins (the `default = true` plugins of `plugin-registry/`,
embedded by `h7-server/build.rs` with all their files, tested by
`h7-lua`'s `bundled` tests). The server does not load them from the
binary. At every start it seeds them (`h7-server/src/seed.rs`) into
`<h7-home>/scripts/<name>/` (their files, as the registry has them) as
ordinary plugins the user can edit or remove, and records each in
`<h7-home>/scripts/lock.json` with `source = "default"` and its content
hash. Seeding again installs only defaults the lockfile does not know,
never overwrites a plugin whose files no longer match its hash (an
edit), never brings back one the user removed (listed under `removed`,
whether removed with `h7 plugin remove` or by deleting its folder), and
updates an unedited one this H7 ships differently. A plugin of a
default's name the lockfile does not know (`themes/` or `themes.luau`)
is the user's own and is left alone. `h7-server seed --reset [--force] [name...]` brings defaults back
as shipped; edited ones only with `--force`. Seeding is Rust, in the
server, so it works without Python and ships with the code it installs:
- `motion.luau`: the one place for how H7 moves. It sends the `motion`
  piece and is a module for the others (`local motion =
  h7.require("motion")`): `motion.tokens`, `motion.easings`,
  `motion.spinners` (`braille`, `dots`, `line`, `twinkle`),
  `motion.presets`, `motion.reduced` (`motion.reduced = true` in
  `config.toml`), `motion.ms(token)`, `motion.anim(preset, overrides)`,
  `motion.span(text, fg, preset, overrides)`, `motion.style(preset,
  overrides)`, `motion.transition(kind, token, opts)` and
  `motion.ease(name, x)`.
- `themes.luau`: the `ember` palette (every colour the TUI uses, by name).
- `status.luau`: one status segment: the short model name, a 6-cell
  context meter and percent, the cost, `n/m tasks  ctrl+t` from the main
  todo list, then `   │   ` and the subagents: a spinner while any runs,
  `N agents · n running · n waiting · n done · n failed  ctrl+b`. The
  spinner is the motion plugin's `spinner`; the waiting count pulses
  (`pulse`).
- `agents.luau`: `ctrl+b` opens the threads list, a `list` piece in the
  window that pressed it: every thread `h7.sessions()` gives, in four
  groups: this window's (`▶`); the ones that need you (waiting, no window
  on them; the oldest wait first); the rest by last activity (`since_ms`;
  one waiting in another window keeps its `◆`); dormant ones, dimmed.
  Columns: name (a background thread's name, else the title, else `new
  chat`), where (`here`, `here +N`, `N windows`, else the folder; dropped
  first on a narrow window), now (`asks: …` from `SessionInfo.asks`, the
  action, `thinking`, `idle`, `its claude ended`), time (an `ago` cell of
  `since_ms`). A thread's running and waiting subagents are rows under it;
  its finished ones fold into `✓ N done · M failed`, which enter unfolds
  in that window only. It opens on the first thread that needs you, else
  the one after this window's. Enter: this window's thread closes the
  list; another thread sends `open_session`; a subagent sends
  `open_agent` with `back = "ctrl+b"` (and `session_id` for another
  thread's); a row whose thread or agent went away says so and redraws.
  Open lists redraw on any event, 250 ms after the first of a burst,
  through `h7.window`.
  `ctrl+t` opens the plan, a `list` placed as a popup (60 wide, `done/total`
  on its edge): the main todos as headings with their glyphs, each
  subagent under the todo that was in progress when it started
  (`Agent.todo`), the rest under `other agents`. Enter on an agent sends
  `open_agent` with `back = "ctrl+t"`.
- `thinking.luau`: labels each finished thinking block with the first
  words of its text (`thinking.summary = "visible"`, the default);
  `"model"` is not built yet and does the same; `"off"` adds nothing. A
  label fades in (`fade_in`).
- `saver.luau`: on `idle` after 300000 ms, a `saver` screen with Conway's
  Game of Life in braille dots, tinted ember and brighter towards the
  middle, a generation every `generation` (330 ms, `tick_ms`), each
  dissolving into the next in the TUI (`transition: dissolve`, linear,
  over a generation), reseeded with a fade every 120 generations; a
  caption `h7 · N sessions · N running · N waiting · any key` in a cleared
  box. Any key closes it. With `motion.reduced` it holds one still frame.
- `status`, `agents`, `thinking` and `saver` take their timings from
  `motion` (`h7.require("motion")`); with `motion` turned off they do not
  load, each with an `error` notice saying so.

### Plugin registry

Owner's decisions (2026-12-16): the registry lives in this repo; plugins
are added and changed by PR; `/plugin ...` inside H7 and `h7 plugin ...`
in the shell use the same install engine, written in Python; the default
plugins stay out of the registry and are seeded from the binary.
Changed (2026-12-17): every plugin lives in `plugin-registry/`, the
defaults too, marked `default = true`; the binary still embeds and seeds
them, now from there. `builtin.luau` (`/help`, `/quit`, `/plugin`) is
core, not a plugin, and stays in `h7-server`.

**Layout.** `plugin-registry/<name>/` holds `init.luau`, any other files, and
`plugin.toml`:

```toml
name = "celebrate"        # the folder's name: [a-z][a-z0-9-]{0,39}
version = "0.1.0"         # MAJOR.MINOR.PATCH
description = "..."
author = "..."
requires = ["motion", "sparkle"]   # registry plugins
min_h7 = "0.2.0"          # the oldest h7-server it works with
permissions = ["model"]   # optional; matches init.luau's `--! permissions:`
run = ["gh", "git"]       # with `run`; matches init.luau's `--! run:`
default = true            # optional; H7 ships and seeds it
```

`plugin-registry/index.json` is generated from them by `python
scripts/registry.py build` (standard library, Python 3.11+):

```json
{"format": 1, "plugins": {"celebrate": {"version": "0.1.0",
  "description": "...", "author": "...", "requires": ["motion", "sparkle"],
  "min_h7": "0.2.0", "files": ["init.luau", "plugin.toml"],
  "hash": "<content hash>"}}}
```

A default's entry also has `"default": true`. One list of defaults: the
manifests. `build.rs` embeds every `default = true` plugin into
`h7-server` (`$OUT_DIR/defaults.rs`, `include_bytes!` of each file), and
`seed.rs` seeds that list, so a seeded default's hash is its index
hash.

The content hash is SHA-256 over the plugin's files sorted by their
`/`-separated relative path; each file adds `<path>\0<sha256 of its
bytes>\n`, with CRLF read as LF. `seed.rs`, `tools/h7pkg` and
`registry.py` compute it the same way (a shared test vector pins it).

`python scripts/registry.py check` fails when the index is stale, a
manifest has a missing or unknown key, a bad version or a name that is not
its folder's, a name is taken (case-insensitively), a dependency is not
in the registry, a default requires a plugin that is not a default, a
default's `version` is not H7's (the workspace version in `Cargo.toml`;
`registry.py bump` sets the defaults' `version` and `min_h7` to it),
dependencies form a cycle, a hidden file is in a plugin, or `h7-server`
does not embed the defaults from the manifests (`build.rs`, `seed.rs`
including its output, no plugin embedded by hand but `builtin.luau`).
`cargo test -p h7-server --test registry` loads every registry plugin,
requires every module file, and runs every command they add (an `error`
notice fails it), and runs `h7-server seed` on an empty home to check it
seeds exactly the `default = true` plugins with their index hashes. The
`Plugin registry` workflow runs both and the handler's tests.
`plugin-registry/sparkle` (a module on `motion`, with a module file) and
`plugin-registry/celebrate` (a
`/celebrate` popup on `sparkle` and `motion`) are the examples.

Publishing: a PR adding or changing `plugin-registry/<name>/`, with the version
raised and `index.json` rebuilt.

**The user's plugin folder** is `<h7-home>/scripts`: loose scripts and
plugin folders, the seeded defaults and installed plugins alike. (Not
`<h7-home>/plugins`, where the first H7 kept plugins in its old API.) The
lockfile `<h7-home>/scripts/lock.json`, written by the seed and the
handler:

```json
{"version": 1,
 "plugins": {"motion": {"version": "0.2.0", "hash": "...",
                        "source": "default", "requires": []},
             "sparkle": {"version": "0.1.0", "hash": "...",
                         "source": "registry", "requires": ["motion"]}},
 "removed": ["saver"]}
```

`removed` lists defaults the user removed. Keys either side does not know
are kept.

**The install handler** (`tools/h7pkg`, standard library, Python 3.9+),
run as `python -I -B <h7pkg> <command> [--registry PATH|URL] [--ref REF]
[--force]`:
- `search [text]`, `info <name>`, `list`; defaults are marked
  `[default]` (from the index, or the lockfile's `source = "default"` or
  `default: true`).
- `install <name>...`: resolves dependencies (dependencies first; a cycle
  or a dependency not in the registry is an error),
  checks `min_h7` against `H7_VERSION`, downloads every file the index
  lists (paths that could leave the plugin folder are refused) and checks
  each plugin against the index's hash before writing anything, writes
  each into `<h7-home>/.installing/<name>` and swaps it into place, and
  records it in the lockfile (`source = "registry"`). A dependency already
  installed is kept as is. A default (`"default": true` in the index)
  the user removed is restored by `$H7_SERVER seed --reset <name>`.
  Installing a seeded default is a no-op when its hash matches the
  index's; otherwise, unless edited, it is replaced from the registry and
  recorded as `source = "registry"` with `default: true` (seeding then
  leaves it alone; removing it still adds it to `removed`).
- `update [name...]`: registry plugins whose hash differs from the
  index's; defaults update with H7.
- `remove <name>...`: refused while another installed plugin requires it.
  A removed default is added to `removed`.
- `reset-defaults [--force] [name...]`: `$H7_SERVER seed --reset`, whose
  list of defaults is the `default = true` manifests.
- `install`, `update` and `remove` refuse, changing nothing, when a
  plugin's files no longer match the lockfile's hash (the user edited
  them) or the folder is not one h7 installed; `--force` overrides.

The index comes from `https://raw.githubusercontent.com/hkfe/h7/<ref>/plugin-registry`,
`ref` from `--ref`, `H7_REGISTRY_REF` or `plugins.registry_ref` in
`config.toml`, else the branch `h7-server` was built from, else `master`;
or from `--registry`, `H7_REGISTRY` or `plugins.registry` (a folder or
URL). `h7-server/build.rs` embeds that branch (`H7_BUILD_REF`, else git's
current branch, else CI's `GITHUB_HEAD_REF`/`GITHUB_REF_NAME`, else
`master`); `/plugin` passes it to the handler as `H7_DEFAULT_REF`, and
without it the handler asks `$H7_SERVER --registry-ref`.

**Entry points.** `h7 plugin <command>` (TUI binary, `tui/src/plugin.ts`)
runs the handler in the terminal; `/plugin <command>` (server, `pkg.rs`)
runs it off the connection's thread and sends its output as notices
(`error: ...` lines as `error`), after which the change to
`<h7-home>/scripts` reloads the scripts. Both find Python the same way:
`py -3`, `python3`, then `python` on `PATH`, trying `WindowsApps` aliases
last (Store Python and the install manager live there; the Store stubs
fail when run), taking the first that runs and is 3.9 or later, and
start it with no console window; the handler is `$H7_PKG`, else `h7pkg`
next to the executable, else the repo's `tools/h7pkg`. Without Python
they say so and point to python.org. Both pass `H7_HOME`, `H7_SERVER`
and `H7_VERSION` (`h7-server --version`). `reset-defaults` needs no
Python: `/plugin` runs the seed in-process and `h7 plugin` runs
`h7-server seed --reset`. `h7 plugin` also runs `h7-server seed` first,
so a home H7 never ran in has its defaults.

### Shapes

```
Chat        {id, title, cwd, updated_at, pinned, name?}
SessionInfo {session_id, chat_id?, cwd, model?, mode, busy, waiting, since_ms?, action?, asks?, attached_clients, background?, dormant}
Background  {by, name, started_at, action?, tools, ended}
Agent       {id, n, name, kind, state, action?, started_at, ended_at?, tools, tokens, todos, result?, todo?}
Todo        {content, status, active_form?}
Command     {name, description, source, detail?, runs: bool}
            source: "h7"|"claude"|"user"|"project"|"skill"|"plugin"|"script"
```

- `SessionInfo.asks`: while an approval or question is open (the thread's
  own or a subagent's), the oldest one's `Tool arg` or the question's
  first text, one line of at most 80 characters. `since_ms` is kept across
  a server restart for a thread that comes back dormant (else the chat
  file's time). A background thread is never dropped silently: one that
  could not start leaves no row and says so, one dropped tells the thread
  that started it, and one that cannot reopen after a restart is told to
  the first window.
- `Agent.todo`: the `content` of the first main todo that was in progress
  when the agent started; none if none was.

- `Agent {id, n, name, kind, state, action?, started_at, ended_at?, tools,
  tokens, todos: [Todo], result?}`: `id` is its Task call's id; `n` counts
  from 1 per session; `name` is the Task's description (else its agent
  type, `kind`); `state` is `running`, `waiting`, `done` or `failed`;
  `action` is what it does now or last did (`Bash cargo test`);
  `started_at`/`ended_at` are Unix milliseconds; `tools` counts its tool
  calls and `tokens` its output tokens; `result` is its result's first
  line.
- `SessionInfo.background`: a session a plugin started with
  `h7.agents.start`: the plugin (`by`), its `name`, when it started (Unix
  ms), its latest tool call in a few words (`action`), its tool calls
  (`tools`), and `ended` once its `claude` exited.
- `Todo {content, status, active_form?}`: `status` is `pending`,
  `in_progress` or `completed`.
- `Chat.updated_at`: Unix time in milliseconds. `cwd` is empty when
  unknown. `title` is the H7 name if there is one.
- `SessionInfo.session_id` is the server's id for the session;
  `chat_id` is Claude's session id, known once `claude` started.
- Optional fields (`?`) are left out when empty.

`h7-protocol` is the source of truth. It generates `tui/src/protocol.ts`
(a small generator in the crate's tests or a `bin`; a test fails if the
checked-in file is stale). Regenerate with
`H7_WRITE_PROTOCOL_TS=1 cargo test -p h7-protocol protocol_ts`. Besides the
seven main types it exports `PROTOCOL`, the shapes they use, and a type per
request `result` (`ChatsListResult`, `SessionResult`,
`SessionsListResult`, `CommandsListResult`, `CommandRunResult`).

## The TUI

A full-screen app in the alternate screen, redrawn on resize, styled
after Claude Code. It draws on the terminal's own background and
foreground and paints no background but on diff lines and the mouse
selection. A few colours (a dim grey, Claude orange as the accent, green
and red, a blue-violet for inline code and approvals) have a shade for
dark terminals and one for light ones (`theme = "light"`, else what the
terminal says). Every glyph is one Cascadia Mono has.

```
╭──────────────────────────────────────╮
│ * Welcome to H7!                     │
│                                      │
│   /help for help, ctrl+r for chats   │
│                                      │
│   cwd: ~\Documents\workspaces\h7-test │
╰──────────────────────────────────────╯

> make hello.py take a name

● Read(hello.py)
  └ Read 6 lines

● Update(hello.py)
  └ Updated hello.py with 2 additions and 1 removal
    4 -     print('hello')
    4 +     name = sys.argv[1] if len(sys.argv) > 1 else 'world'
    5 +     print(f'hello, {name}')

· Pondering… (12s · esc to interrupt)

╭──────────────────────────────────────────────────────────────────────╮
│ >                                                                    │
╰──────────────────────────────────────────────────────────────────────╯
  ? for shortcuts                          12% context · $0.04 · opus 5.5
```

- No top bar. The chat flows from the top, the welcome box first; the
  input is pinned at the bottom with a dim hint line under it: `? for
  shortcuts` (or the permission mode, a toast, the keys of what is open)
  on the left, plugin `status` pieces on the right in order of their keys
  (see `status.luau`), then H7's own `◆ 2 need you ctrl+b` while threads
  no window shows (`attached_clients` 0) wait for an approval or a
  question (another window's are its to answer); it is the last to go when
  room is short. Its key is the one a script bound as `threads` (the
  threads list opens on the first that needs you), else `ctrl+n`, which
  opens the one that has waited longest. `?` on an empty input shows the
  shortcuts there.
- The TUI keeps every thread the server holds, fed by `sessions_changed`
  (the newest `rev` of each); the shown session's record comes from the
  same store.
- Switching chats: each switch is one `session.open`, and the last asked
  for wins: a reply a later switch overtook is not shown, nor are its
  thread's events. The client hands a reply to the app as soon as it is
  read, so what follows it on the wire comes after its transcript.
  Re-opening the shown chat changes nothing shown.
- When the connection drops (a server restart or crash, or the server
  letting a window go that stopped reading), the window stays:
  the hint line says `reconnecting to h7-server…`, sends and answers wait
  (the draft stays), and it tries again for about 10 s, starting the
  server (hidden) if none listens, as at startup. Once back it opens its
  thread again with one `session.open` (its id, chat and folder): the same
  thread if the server holds it (ids outlive a restart), else its chat
  (resumed), else a new chat in its folder for one nobody wrote in. The
  thread is drawn again from its transcript, so what came meanwhile
  shows, once. A chat that cannot be opened leaves a new one with a
  notice; no connection within the time ends the window with a message
  (and the unsent draft).
- After `h7 stop` (`server_stopping`), windows do not start a server: the
  hint line says `h7-server stopped, waiting for it to start again…`, and
  they reconnect only to a server that appears (after an upgrade, say),
  or end after 5 minutes. So the server stays stopped and its executable
  can be replaced.
- A window whose thread goes from under it (closed in another window or
  by a plugin: `sessions_changed` lists it as removed; or a request about
  it gets `not_found` and `sessions.list` no longer has it) opens a new
  chat in the thread's folder with a notice, instead of failing every
  send. A message that failed to send (for any reason) waits in the
  input again, images and all, unless something else was typed.
- Opening a session whose turn has ended keeps the cards its subagents
  still wait on (and every card while its record says `waiting`), as
  `turn_ended` does live.
- While a chat is empty, the folder's six latest chats list under the
  welcome box (Up/Down from an empty input picks one, Enter opens it).
- Chat, one blank row between items: user messages as `> text` in dim
  grey; answers after a `●`, with a hanging indent, in Markdown (bold
  headings, clean lists, `code` in colour, fenced code indented with light
  syntax colours and no box). Tools as `● Name(arg)` (green when done,
  red when failed, dim and blinking while running) with a dim `└` summary
  (`Read 6 lines`, `Updated a.rs with 2 additions and 1 removal`, a
  command's first output lines) and an edit's numbered diff on subtle
  red and green lines; Ctrl+O or a click shows all of the output.
  Thinking is a dim italic `* Thinking…` line that unfolds. It scrolls
  with the wheel (eased over a few frames), PageUp/PageDown and
  Ctrl+Up/Down (Ctrl+End: back down), and follows new output unless the
  user scrolled up (`↓ new messages`). Dragging selects chat text, in the
  selection's own colours, and copies it (OSC 52) on release.
- Spinner line, over the input, from the moment a message is sent until
  the turn ends: `· Pondering… (12s · esc to interrupt)`, the glyph
  twinkling in the accent, the verb picked per turn. It hides while an
  approval or a question waits.
- The `/` menu lists under the input: the command, a dim description,
  where it comes from on the right. An approval (`Bash command`, `Edit
  file` with the diff, `Create file`), a question or the Ctrl+R picker
  takes the input's place in a rounded box: `Do you want to proceed?`,
  `❯ 1. Yes`, `2. Edit the input first`, `3. No, and tell H7 what to do
  differently (esc)`; 1-3, y/e/n and the arrows answer. For 1 s after
  a card comes into sight (it is new, or a screen, a subagent's view,
  the picker or editing its input stops hiding it), and for 1 s after
  the user last typed (a change to the composer, a paste, a backspace,
  or a character the card does not answer to), Enter, Esc and
  characters do nothing on it and its options are dim, so a key meant
  for something else never answers it; the arrows still move. Answer
  keys it swallowed do not restart the wait. A new card on top starts
  on its first option. Once a card or a popup goes, Enter in the
  composer waits 1 s too, so a second press does not send the draft
  that came back.
- Input: a rounded box pinned at the bottom, up to 8 rows then
  scrolling; Enter, Shift+Enter, Ctrl+J, recall, `[Pasted N lines]`,
  Windows paste detection. Plugin panels are dim boxes above the input;
  notices are lines in the chat. Toasts show on the hint line.
- Smoothness: one frame clock for the whole window (`ui/clock.ts`). While
  something moves it ticks on OpenTUI's shared animation clock, whose due
  times are whole multiples of the frame period, at the motion piece's
  `fps` (60): frames come at a steady pace, and a late one is not
  followed by a burst. A frame that is due lays the window out once and
  runs every animation in it in one pass (`ui/motion.ts`), however many
  there are; the renderer then paints once, writing only the cells that
  changed. Changes from the server or the keyboard wait for the next tick
  too, so they share the frame's one paint. Each animation says when it
  next looks different: nothing moving stops the clock (no timers left),
  and a long rest (the home screen's light) sleeps until it ends. If
  frames take longer than the terminal can take, the rate steps down (48,
  40, 30, ... fps) and back up once they are quick. Streamed text comes
  out at an even pace, catching up within about 150 ms. Finished answers
  keep their rendered rows, so Markdown is parsed once per answer and
  width. With `motion.reduced`, every animation is a still frame, the
  wheel jumps, streamed text shows at once, and the clock wakes only for
  the working line's seconds.
- Glyphs stay within Cascadia Mono, Windows Terminal's font: `● └ · + × *
  ❯ ╭ ╮ ╰ ╯ │ ─ • ◦ □ ■ ✓ ↑ ↓ …`. It has none of Claude Code's `⎿ ✻ ✢ ✳ ✶
  ✽`, so the summary hangs off `└` and the stars are `*` and a `· + × *`
  twinkle.
- On quit it leaves the alternate screen and prints
  `To continue this chat: h7 --resume <id>`.

The first version rendered inline into the terminal's scrollback
(OpenTUI's split footer). Its live area did not repaint reliably as it
grew: a streaming answer stayed cut off (`• Hey! What`) until a later
change redrew it. The full-screen app draws every frame from the
transcript, so nothing waits for a scrollback commit.

The old Rust TUI's tests were the behaviour spec while it was ported;
`tui/test` holds it now.

## Testing

- Server: integration tests that start `h7-server` on a temp home with
  `fake-claude`, connect a test client, and check handshake, open, send,
  events, approvals, attach from a second client, detach, and stop.
- Protocol: round-trip tests for every message; the generated TS file is
  checked for staleness.
- TUI: unit tests (bun test) against a mock server that speaks the
  protocol, and render tests of the main screens.
- End to end: `tui/test/server.e2e.test.ts` drives the TUI's client and
  app state against the real `h7-server` with `fake-claude`. It runs when
  `H7_SERVER` is the path of a built `h7-server` with `fake-claude` next to
  it (`cargo build -p h7-server -p fake-claude`), and is skipped otherwise.
- Plugins: `python scripts/registry.py check`, `python -m unittest
  discover -s tools` (the handler, on temp homes with a local registry,
  no network), and `cargo test -p h7-server --test registry`.
- Never the real `claude` in tests.

## Build order

Two tracks in parallel, joined at the end:

- **Server track (Rust):** `h7-protocol` → `h7-server` with sessions and
  events → built-ins in `builtin.luau` and plugin UI pieces → TS type
  generation.
- **TUI track (TypeScript):** `tui/` skeleton with Bun and OpenTUI → mock
  server from this spec → transcript, composer, footer → `/` menu,
  approvals, questions, picker → plugin UI pieces.
- **Join:** the TUI switches to the generated `protocol.ts`, runs against
  the real server, `scripts/build` makes `dist/`, and the old Rust TUI
  crate is removed. Done on 2026-12-13.
