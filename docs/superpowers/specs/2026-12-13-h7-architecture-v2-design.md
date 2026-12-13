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
scripts/build    builds h7-server and the TUI into dist/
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
  error and close the connection.
- Startup: the TUI tries to connect. If nothing listens, it starts
  `h7-server` detached, then retries for up to 5 s. The server writes
  `<h7-home>/server.log`.
- A second server for the same home exits at once if the pipe is taken.

## Protocol

Version `1`. Every message has a `type`. Requests carry an `id` (a
client-chosen integer); the reply has the same `id`.

### Handshake

```json
{"type":"hello","id":1,"protocol":1,"client":"h7-tui","version":"0.1.0"}
{"type":"hello_ok","id":1,"protocol":1,"server_version":"0.1.0"}
{"type":"error","id":1,"code":"protocol_mismatch","message":"..."}
```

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
| `session.open` | `chat_id?` (omit for new), `cwd` | `{session: SessionInfo, transcript: [Event]}` |
| `session.attach` | `session_id` | `{session: SessionInfo, transcript: [Event]}` |
| `session.detach` | `session_id` | `{}` |
| `session.send` | `session_id`, `text` | `{}` |
| `session.approve` | `session_id`, `request_id`, `decision: "allow" \| "deny"`, `input?`, `reason?` | `{}` |
| `session.answer` | `session_id`, `request_id`, `answers: {question: label}` | `{}` |
| `session.interrupt` | `session_id` | `{}` |
| `session.set_model` | `session_id`, `model` | `{}` |
| `session.set_mode` | `session_id`, `mode` | `{}` |
| `sessions.list` | | `{sessions: [SessionInfo]}` |
| `commands.list` | `session_id?`, `cwd` | `{commands: [Command]}` |
| `command.run` | `session_id?`, `cwd`, `name`, `args` | `{handled: bool}` (`false`: send the text to Claude) |
| `ui.reply` | `ui_id`, `value` | `{}` (answer to a plugin pick-list) |
| `server.stop` | | `{}` then the server exits |

A client receives `event` messages for every session it opened or
attached, until it detaches or disconnects.

### Sessions in the server

- `session.open` with the `chat_id` of a chat a session already holds
  attaches to that session instead of starting a second one.
- A session's transcript is the stored chat, then every event since it was
  opened, except the `text_delta`/`thinking_delta` events of blocks that
  have finished (a `text`, `tool_call`, `turn_ended` or `ended` drops them).
- A session stays while a client is attached, a turn runs, or an approval
  or question waits for an answer. Once none of these has held for 30
  minutes (`IDLE_TIMEOUT` in `hub.rs`; tests set `H7_IDLE_TIMEOUT_MS`), the
  server drops it: its `claude` process stops. The chat stays in Claude's
  files, and `session.open` with its `chat_id` starts a new session that
  continues it with `--resume`. All sessions end when the server stops.
- Besides `h7-claude`'s events, the server sends `status` whenever model,
  mode or busy change, a `notice` (`warn`) when a turn ends early, and a
  `notice` when the conversation was compacted.
- `h7-server` reads `H7_HOME` and `CLAUDE_CONFIG_DIR` like the core does.
  It exits with a failure code if another server has the pipe.

### Events (server to client, no `id`)

```json
{"type":"event","session_id":"…","seq":42,"event":{"kind":"text_delta","text":"…"}}
```

`seq` increases per session; a transcript returned by open/attach ends at
the seq the live stream continues from. The server sends the open/attach
reply before any live event of that session, so a client can apply the
transcript and then every `event` in order.

Event `kind`s, matching `h7-claude`'s events:
`started {session_id, model, cwd, tools, mcp_servers, slash_commands}`,
`user {text}`, `text_delta {text}`, `thinking_delta {text}`,
`text {text}`, `tool_call {id, name, input}`,
`tool_result {id, output, is_error}`,
`approval_needed {request_id, tool, input}`,
`question {request_id, questions}`,
`approval_cancelled {request_id}`,
`turn_ended {usage, cost_usd, duration_ms, context_used, context_window}`,
`status {model?, mode, busy}`, `ended {reason}`, `notice {text, level}`.

- `questions`: `[{question, header, multi_select, options: [{label,
  description}]}]`.
- `approval_cancelled`: Claude withdrew an approval or question (after an
  interrupt, say); the client drops its card.
- `turn_ended.usage`: the CLI's own `usage` object for the turn, as is.
  `context_used` is the tokens in context after the turn.
- `notice.level`: `info`, `warn` or `error`.

### Plugin UI pieces (server to client)

```json
{"type":"ui","ui_id":"…","session_id":"…?","piece":{...}}
```

`piece.kind`:
- `status {key, text, style?}`: a segment in the TUI's top bar, on the
  right, in order of `key`; empty text removes it.
- `notice {text, level: "info"|"warn"|"error"}`: a one-off line.
- `pick {title, options: [{label, description?}]}`: the TUI shows a
  pick-list and answers with `ui.reply` (`value` = the chosen index,
  counted from 0, or `null` if dismissed).
- `panel {key, title, lines: [[{text, style?}]]}`: a block of styled lines
  shown above the composer; empty `lines` removes it.
- `action {name: "resume"|"help"|"quit"|"clear_screen"}`: built-in UI
  actions.

`style`: `{fg?, bold?, dim?, italic?}`, `fg` one of `accent`, `green`,
`red`, `yellow`, `blue`, `magenta`, `cyan`, `dim`.

Who gets a piece:
- From a `command.run` or a `ui.reply`: the client that sent it, before the
  reply. Its `session_id` is the command's session, if any.
- `status` and `panel` pieces of a session go to all its clients instead,
  and the server keeps the latest per key: a client that attaches later
  gets them right after the attach reply.
- From an event handler: all clients of the session.
- `ui_id`s are unique while the server runs. A pick is answered once;
  another `ui.reply` for it gets `not_found`.

### Built-in commands

`builtin.luau` (in `h7-server`): `/clear` sends `action clear_screen` (the
TUI clears its screen, detaches, and opens a new session in its folder);
`/resume`, `/help` and `/quit` send their actions; `/model` and `/mode`
set the session's model or mode, or with no argument show it in a notice;
`/rename <name>`, `/pin` and `/unpin` change H7's extras for the chat and
confirm with a notice. Without a session, or before the chat has a Claude
id, they answer with a `warn` notice. `command.run` trims `args`.

### Plugins

One Luau runtime per folder, on the server: `builtin.luau`, then
`<h7-home>/scripts/*.luau` and `<folder>/.h7/scripts/*.luau`, reloaded when
a file changes. With a `session_id`, `commands.list` and `command.run` use
the session's folder (and its CLI's slash commands); otherwise `cwd`.

```lua
h7.command(name, description, function(args, ctx) end)
h7.on(kind, function(event, ctx) end)   -- protocol events, or "*"
h7.rename_chat(chat_id, name)  h7.pin_chat(chat_id, pinned)

ctx.session                    -- nil without one: send, interrupt,
                               -- set_model, set_mode, status, history
ctx.notify(text, level?)       -- notice; level "info" (default)|"warn"|"error"
ctx.status(text, style?)       -- status piece, keyed by the script's file
ctx.panel(key, title, lines)   -- lines: strings or lists of spans
                               -- (a string or {text, style})
ctx.pick(title, options, function(index, ctx) end)
                               -- options: strings or {label, description};
                               -- index counts from 1, nil if dismissed
ctx.action(name)               -- "resume"|"help"|"quit"|"clear_screen"
```

A script error shows as an `error` notice.

H7 ships no plugins of its own beyond `builtin.luau`. `examples/plugins`
holds examples, tested by `h7-lua`'s tests: `model.luau` (the model
viewer: the short model name, from `status`, `started` and `turn_ended`
events), `context.luau` (context used) and `cost.luau` (the chat's cost).
Users copy them to `<h7-home>/scripts`.

### Shapes

```
Chat        {id, title, cwd, updated_at, pinned, name?}
SessionInfo {session_id, chat_id?, cwd, model?, mode, busy, attached_clients}
Command     {name, description, source, detail?, runs: bool}
            source: "h7"|"claude"|"user"|"project"|"skill"|"plugin"|"script"
```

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

A full-screen app in the alternate screen, redrawn on resize. It paints
its own colours (Tokyo Night; Tokyo Night Day for `theme = "light"`), so
it does not depend on the terminal's. Content sits in one centred column,
at most 100 columns wide.

```
  h7                                     12% context  ·  $0.04  ·  opus 5.5

  ▌ you
  ▌ make hello.py take a name

  ◆ h7
    I'll update hello.py to read a name from the command line.

    ✓ Read hello.py · 6 lines
    ✓ Edited hello.py  +2 −1
      │ -     print('hello')
      │ +     name = sys.argv[1] if len(sys.argv) > 1 else 'world'

    ⠋ Running cargo test… 12s · esc to interrupt

╭──────────────────────────────────────────────────────────────────────╮
│ › Ask anything…                                                      │
╰──────────────────────────────────────────────────────────────────────╯
```

- Top bar: only `h7`. Plugins fill the right side with `status` pieces,
  in order of their keys (examples: `examples/plugins`).
- Home screen, while a chat is empty: `h7 · <folder>`, the folder's six
  latest chats (Up/Down from an empty input picks one, Enter opens it),
  the input, and the keys (`/ commands`, `ctrl+r chats`). Key hints show
  only here and in `/help`; there is no hint bar.
- Chat: user messages under a blue rail and a dim `you`; answers under a
  purple `◆ h7` label, indented, in Markdown (accent headings, bold,
  italic, `code` on a subtle background, fenced code in a shaded block
  with its language and syntax colours, lists with hanging indents, cyan
  links). Tools: a spinner while running, a green `✓` or a red `✗`, the
  action in bold, its target dim, `+N −M` for edits, and a dim block
  under it (an edit's diff, a failure's first line; Ctrl+O or a click
  shows all of the output). A short chat sits at the bottom. It scrolls
  with the wheel (eased over a few frames), PageUp/PageDown and
  Ctrl+Up/Down (Ctrl+End: back down), and follows new output unless the
  user scrolled up (`↓ new messages`). Dragging selects chat text in the
  theme's selection colour and copies it (OSC 52) on release; it stays
  selected until the next click. Shift+drag is the terminal's own.
- Working line, over the input, from the moment a message is sent until
  the turn ends: braille spinner, the phase (`Thinking…`, `Writing…`,
  `Running cargo test…`) and the time, `esc to interrupt`; `◆ Waiting
  for you` while an approval or question waits. It has a fixed row, so
  nothing moves when it comes or goes.
- Input: a rounded box pinned at the bottom, up to 8 rows then
  scrolling; Enter, Shift+Enter, Ctrl+J, recall, `[Pasted N lines]`,
  Windows paste detection. The `/` menu, approvals, questions, the
  Ctrl+R chat picker and plugin picks open as popups drawn over the chat
  just above the input, so the chat does not move. Plugin panels are
  boxes above the input; notices are lines in the chat. Toasts show
  under the input.
- Smoothness: a frame clock runs at about 60 fps only while something
  moves (the spinner, a streamed answer, the wheel). Streamed text comes
  out at an even pace, catching up within about 150 ms. Finished answers
  keep their rendered rows, so Markdown is parsed once per answer and
  width.
- Glyphs stay within what Windows Terminal draws with Cascadia Mono and
  its fallback: box drawing, braille, `▌ ▎ • ◦ ◆ › ✓ ✗ ↓ −`.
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
