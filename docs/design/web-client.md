# The web client

A local web app for H7: a sidebar of threads, a readable conversation
column and a composer, in the colours of the user's H7 theme. It is a web
app, not a terminal in a page: proportional type, no box-drawing, no fake
cursor; monospace only for code, paths and tool input.

![The empty app shell](../images/web/shell-empty.png)

```
browser  <-- one WebSocket, JSON messages -->  `h7 web` (gateway)  <-- pipe/socket, JSON lines -->  h7-server
```

This page is the contract the gateway (W1), conversation (W2) and controls
(W3) lanes build against in parallel. It is based on protocol 7
(`protocol/`, `clients/tui/src/protocol.ts`).

## Gateway: `h7 web`

**Code and language.** TypeScript in `clients/web/gateway/`, using only
Node APIs (`node:http`, `node:net`, `node:crypto`) and the `ws` package, so
it runs inside the `h7` executable (Bun) and under Node in the tests. It
reuses the TUI's pipe code instead of rewriting it: the pipe name, server
key and proof (`clients/tui/src/connection/address.ts`) and the line
framing (`lines.ts`). Those two files depend only on `node:` modules; W1
moves them to `protocol/ts/` (the one place both clients may import,
`scripts/check-deps.py` T1), points the TUI's imports there, and adds
`protocol/ts/*` to the `tui` and `web` groups in `.github/scripts/changes.py`.
The move changes no behaviour. W1 may move `start.ts` too (connect, or
start the server when nothing listens), replacing `Bun.sleep` with a timer.

**Launcher.** `h7 web [--port N] [--open]` is parsed by the TUI's
`src/args.ts` (`{ kind: "web", argv }`). `main.tsx` does not import
`clients/web` (T1): it loads the built gateway at run time,
`<dir of the h7 executable>/web/gateway.js` (in a checkout,
`clients/web/dist/gateway.js`; `H7_WEB` overrides), with `import()`, and
calls its `main(argv)`. `npm run build` writes the app's files to
`dist/app/` (done); W1 adds `dist/gateway.js` (one bundled file) to it, and
makes the release build (`scripts/build*`, `build.yml`) copy `dist/` to
`web/` beside `h7`. If a
compiled `h7` cannot `import()` a file outside its bundle on some system,
W1 falls back to running it with `BUN_BE_BUN=1 h7 web/gateway.js` (hidden,
no console window) and says so in its PR.

**Port.** It listens on `127.0.0.1` only, never `0.0.0.0` or `::`. Without
`--port` it tries 7700, then 7701 to 7709, then one the system picks. A
port that is in use or not permitted (`EADDRINUSE`, or `EACCES`: on
Windows, ports in an excluded range that Hyper-V, WSL2 or Docker reserve,
which change at boot) moves on to the next one; any other bind error is
shown as a plain message and `h7 web` exits. `--port N` takes N or fails
with a plain message. The mock does the same (`DEFAULT_PORTS`,
`tryNextPort` in `mock/gateway.ts`); W1 tests the fallback on
`windows-latest` by holding 7700 first.

**Token.** Each run makes a random token (32 bytes from `crypto`, base64url)
and prints one line: `H7 web: http://127.0.0.1:7700/#token=<token>`. The
token is in the fragment, so it is never sent in a request line, a
`Referer` or a server log. The page reads it, keeps it in `sessionStorage`
(a reload works, a new tab needs the link) and removes it from the address
bar (`src/core/connection.ts` `takeToken`). The token lives as long as the
gateway; a new `h7 web` makes a new one. A new link pasted into a tab that
is already open changes only the fragment, so the page listens for
`hashchange`, takes the token again and reloads when it changed
(`watchToken`). A token the gateway refuses is dropped from
`sessionStorage` (`forgetToken`), so a reload asks for the link instead of
trying it again.

**`--open`.** Opens the link in the default browser. Without it, nothing
is opened: the gateway only prints the link. The link (with its token) is
never put in a program's arguments, which other local users can read (on
Linux, `/proc/<pid>/cmdline` of `xdg-open` and of the browser it starts).
As Jupyter does, the gateway writes a small page that sends the browser on
to the link, readable only by this user (0600, in a 0700 folder made by
`mkdtemp`), and opens that file; the file is deleted when `h7 web` stops.

**Checks, on every request:**

| Request | Host | Origin | Token |
| --- | --- | --- | --- |
| `GET /`, `/assets/*` (the built app) | must be `127.0.0.1:<port>` or `localhost:<port>`, else 421 | - | not needed (the files are not secret) |
| `GET /api/info` | as above | if present, one of `http://127.0.0.1:<port>`, `http://localhost:<port>`, else 403 | `Authorization: Bearer <token>`, else 401 |
| any other `/api` or `/api/*` path | as above | as above, else 403 | as above, else 401; with the token, 404 (never `index.html`) |
| WebSocket `GET /ws` | as above | required, one of the two above, else 403 | in the subprotocols (below), else 401 |

**Unparseable requests.** A request whose path does not parse or decode
(`/%E0`, `//[`) gets 400, on every route and on the upgrade. The gateway
never exits on any request it is sent: any web page can make the browser
send one (`<img src="http://127.0.0.1:<port>/%E0">`, and its Host is
valid).

The Host check stops DNS rebinding; the Origin check stops another site
from opening the WebSocket (CSRF); the token stops other local users and
programs. Tokens are compared in constant time. The upgrade is refused
with an HTTP status, before any WebSocket exists.

**`/api/info`** answers `{ "cwd": "<folder h7 web was started in>",
"version": "<h7 version>" }`: new chats start in that folder.

**Built files** are served from `web/app/` (a checkout: `clients/web/dist/app/`):
the path is resolved inside that folder (nothing outside it is served), an
unknown path outside `/api` gets `index.html`, the 200 head goes out only
once the file has opened (a file that is gone or locked by then, as when a
build empties the folder, answers 404 or 500, and an error after the head
ends the response; the gateway does not exit), and every response carries:
`Content-Security-Policy: default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`,
`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`,
`X-Frame-Options: DENY`, `Cache-Control: no-store`.

`clients/web/mock/gateway.ts` implements this HTTP side exactly (with a
scripted server instead of the pipe); W1's gateway must pass the same
checks, and may share that code by moving it into `gateway/`.

## Browser <-> gateway

**One WebSocket per page**, `ws://<host>/ws`, opened with the subprotocols
`["h7.v1", "h7.token.<token>"]`; the gateway accepts `h7.v1`. Each
WebSocket gets its own connection to h7-server's pipe or socket, so the
server sees one client per page.

**Framing.** One WebSocket text message is exactly one protocol message:
the JSON of a `ClientMessage` or `ServerMessage`, without the newline. The
gateway turns each server line into one text message unchanged, and each
browser message into one line (with `lines.ts`'s `encode`). Messages are the
protocol's, unchanged, with these exceptions, all in the gateway:

- **Hello.** The first browser message must be `hello` (else close 4001);
  a second one closes with 4001 too. The gateway sets its `nonce` (a
  fresh random one, replacing any the page sent), forwards it, and checks
  the `hello_ok`'s `proof` against the home's server key, as the TUI does.
  A wrong or missing proof closes with 4502 and the pipe connection is
  dropped. The server key never leaves the gateway. The page sends
  `declaration.kind = "web"` and the caps in `src/core/client.ts` (`CAPS`);
  the gateway sets `declaration.kind = "web"` on the hello it forwards,
  whatever the page sent, so a page cannot pass itself off as another
  kind of client.
- **Forwarded requests: an allowlist.** The gateway forwards only the
  client requests in the v1 table below (`V1_REQUESTS` in
  `src/core/allowed.ts`, which the gateway and the mock both import). Every
  other well-formed request, known to protocol 7 or not (`session.close`,
  `session.agent`, `ui.key`, `server.stop`, `debug.*`, ...), is answered
  by the gateway with `{"type":"error","id":<id>,"code":"forbidden",...}`
  and not forwarded. A request type added to the protocol later stays
  refused until it is added to the list on purpose. This list is the seam
  for protocol 8: its view messages are added there, with the view
  renderer, and not before. The pipe and the nonce proof are unchanged.
- **Bad input.** A browser message that is not JSON gets
  `{"type":"error","code":"bad_request",...}` (no `id`) and is dropped; so
  does one with no string `type` (with its `id`, if it has one). A
  binary message closes with 1003; one over 16 MiB (the protocol's line
  limit) with 1009. JSON that is not an object (`null`, `[]`, `1`, `"x"`)
  gets `bad_request` too. The gateway never exits on any WebSocket message
  it is sent, as with HTTP requests above.

**Close codes** (`CLOSE` in `src/core/client.ts`):

| Code | Meaning | The page |
| --- | --- | --- |
| 1000 | the page closed it | - |
| 4000 | h7-server closed the pipe (it stopped or restarted) | reconnects |
| 4001 | the first message was not `hello`, or a second `hello` | reconnects (a bug) |
| 4500 | the gateway could not reach or start h7-server; the reason says why | reconnects, slower |
| 4502 | the program on the pipe is not the user's h7-server (proof) | reconnects, slower; says so |
| 1003, 1009 | binary, too large | reconnects |

**Starting the server.** Like the TUI, the gateway starts h7-server
(hidden, detached, no console window) when nothing listens. A WebSocket
opened with `/ws?start=0` asks it not to: it waits up to 20 s for a server
to appear, then closes with 4500. The page uses `start=0` after it heard
`server_stopping` (someone ran `h7 stop`), so a stopped server is not
started again behind the user's back.

**Reconnect** (`src/core/connection.ts`). A dropped WebSocket is opened
again after 250 ms, 500 ms, 1 s, 2 s, then every 5 s, for as long as the
page is open. Each success says `hello` again, then the core reads the
state again: `ui.load` (the theme), the `sessions_changed` the server
sends after hello (full list), and the open thread by `session.open` with
its `session_id` (else its `chat_id`, else the thread is left), whose
transcript holds whatever was missed. A browser cannot see why an upgrade
was refused (a 401 is a plain 1006 close), so after each failed attempt the
page reads `/api/info` again before the next WebSocket; while the gateway
cannot be reached at all (the first `/api/info` included) it keeps trying
on the same backoff. A refused token (`/api/info` 401, as after `h7 web`
was started again) is `denied`: the page asks for the link from `h7 web`
and stops trying. A 403 from `/api/info` is the Origin check, not the
token: a new link would not help, so it is an error like an unreachable
gateway, retried on the backoff, with the reason in the status.

**Status.** The sidebar foot shows the connection and, when it is not
open, the reason (`core.detail()`) as text under the label (in `t2`), not
only as a tooltip. On narrow windows, where the sidebar is folded away,
the header shows the dot and the label too. Both copies are
`aria-hidden`; one visually hidden `role="status"` region outside the
sidebar says each change and its reason, so a screen reader hears it once
on any width, and a folded sidebar does not silence it.

**Switching threads.** `open()` makes the new thread the open one as soon
as `session.open` answers, before anything else is awaited, so no live
event after its `seq` is missed; the old thread is detached without
waiting. When two `open()` calls are in flight, only the latest one's
thread is shown, and what an earlier one attached is detached.

## The app: `clients/web/`

**Narrow windows.** Below 720px wide the sidebar is folded away; a button
at the left of the header (`.shell-menu`) opens it over the conversation,
and opening a thread, Escape or a click beside it closes it. Opening moves
focus to the sidebar's first enabled control (the sidebar itself while
none is enabled) and makes the conversation `inert`; closing gives focus
back to `.shell-menu`. Widening the window past 720px closes it. Lanes put
nothing in the sidebar that is needed only on wide windows.

![The sidebar opened on a narrow window](../images/web/shell-narrow.png)

![A narrow window while the page reconnects: the status is in the header](../images/web/shell-narrow-status.png)

```
clients/web/
  package.json, package-lock.json, tsconfig.json, vite.config.ts, index.html   shared (W0)
  src/
    main.tsx              shared (W0): token, connection, shell
    protocol.ts           shared: a copy of clients/tui/src/protocol.ts (a test keeps it equal)
    core/                 shared (W0): client.ts, connection.ts, store.ts, theme.ts, allowed.ts (the gateway's allowlist)
    shell/                shared (W0): App.tsx (layout, slots), base.css, shell.css
    view/                 the 0.5.0 view renderer's seam (nobody, until protocol 8)
    conversation/         W2
    controls/             W3
  gateway/                W1
  mock/                   shared (W0): the mock gateway and its demo
  test/
    core/, shell/, mock/  shared (W0)
    gateway/              W1
    conversation/         W2
    controls/             W3
```

| Lane | Owns | Places in the shell |
| --- | --- | --- |
| W1 gateway | `clients/web/gateway/`, `clients/web/test/gateway/`; also the move to `protocol/ts/`, the TUI's `args.ts`/`main.tsx` `web` dispatch, the build and packaging of `web/` | - |
| W2 conversation | `clients/web/src/conversation/`, `clients/web/test/conversation/` | `ThreadList` (sidebar), `Transcript` (main column), `Composer` (bottom) from `conversation/index.tsx` |
| W3 controls | `clients/web/src/controls/`, `clients/web/test/controls/` | `ApprovalDock` (above the composer), `Notices` (corner), `SettingsButton` (sidebar foot) from `controls/index.tsx` |

**Shared files.** The shell imports exactly those six names; a lane changes
what they draw, not `shell/`. Lanes keep their state and styles in their
own folder (`conversation.css`, `controls.css`) and read shared state from
`useCore()` (`src/core/store.ts`): `status()`, `info()`, `palette()`,
`themeName()`, `sessions()`, `thread()` (the open thread: its session and
its events, transcript then live), `onPiece()`, `open()`, `leave()`,
`request()`. A lane that needs something more in `core/`, `shell/`,
`mock/` or the package files adds it in one small, additive commit named
`web core: ...` and lists it in its PR body; it never renames or removes
what is there. Dependencies: W1 adds none it does not bundle into
`gateway.js`; W2 may add one small Markdown renderer; W3 adds none. The
mock is extended by passing `script` (threads, `ui` pieces, a `reply`)
and `push()` from tests, not by editing `mock/gateway.ts`.

**Colours.** `src/core/theme.ts` maps each palette name to a CSS custom
property (`accent_dim` -> `--h7-accent-dim`), plus four web-only names
(`surface`, `line`, `select_bg`, `select_fg`) that default to palette
entries. The ember `FALLBACK` is the TUI's; `test/core/theme.test.ts`
keeps them equal. No colour value appears outside `theme.ts`
(`test/core/colours.test.ts`); stylesheets use `var(--h7-...)`, code uses
`color(name)`.

**Build and tests.** `npm run typecheck` (tsc, strict), `npm test`
(Vitest; DOM tests ask for jsdom), `npm run build` (Vite, static files in
`dist/`), `npm run dev` (the app behind the mock gateway, on 127.0.0.1;
prints the link). CI's `web` job runs the same scripts with Bun.

## Protocol messages in v1

| Message | Who |
| --- | --- |
| `hello` / `hello_ok`, `error`, `ok`, `transcript` (long replies put together) | core |
| `ui.load`; UI piece `theme` (applied to the page) | core |
| `sessions_changed`, `session.open`, `session.detach`, `transcript`, `event` (to the open thread) | core |
| `chats.list`, `chats_changed`, `sessions.list` (the thread list) | W2 |
| `session.send` (text and image `attachments`), `session.interrupt`, `commands.list`, `command.run` (slash commands in the composer) | W2 |
| events `user`, `text_delta`, `text`, `thinking_delta`, `thinking`, `tool_call`, `tool_output`, `tool_result`, `usage`, `turn_ended`, `status`, `ended`, `session_updated`, `agent`, `agent_event` (a summary row), `todos`, `goal` | W2 |
| events `approval_needed`, `approval_resolved`, `approval_cancelled`, `question`; `session.approve`, `session.answer` | W3 |
| event `notice`; UI pieces `notice`, `action` (`toast`; `open_session`/`open_chat` call `core.open`), `pick` + `ui.reply`, `form` + `ui.form.reply`, `close`, `answered` | W3 |
| `session.set_model`, `session.set_mode`, `backends.list`; settings and the theme choice through the server's settings form | W3 |

Not in v1: `ui.key` and the TUI-only pieces `screen`, `popup`, `list`,
`panel`, `keys`, `status`, `label`, `words`, `motion` (the page does not
declare `ui.screen`, `ui.keys` or `ui.list`, so the server does not send
the first three); `session.agent`, `session.close`; `server.stop` and
`debug.*`. The gateway refuses all of these, and anything else not in the
table, with `forbidden` (see "Forwarded requests" above).

**UI pieces are keyed by `ui_id`.** A piece whose `ui_id` the page already
holds replaces that piece in place; a `close` piece removes the piece with
its `ui_id`. `ui.load` gives the pieces current when the page connects.

**Approval cards** are drawn by `controls/` from the `approval_needed`
event itself and always show the real tool input, whole: long input
scrolls inside the card, nothing cuts, folds away or replaces it, and no
plugin piece, view or style decides what the card shows.
Their keys (numbers, y, a, n, Esc) answer a card only while the focus is
on the card or inside it, never from elsewhere on the page: typing "yes"
after a click on the transcript answers nothing. A card that shows while
nothing has the focus takes it; when the last card is answered from the
card, the focus goes back to the composer.

**The theme picker** shows the palette name the server sent and changes
the `theme` setting through the settings form; the page always draws the
palette the server sends next. No web-only palettes in v1, and dark
palettes only: `base.css` sets `color-scheme: dark` (form controls,
scrollbars), as the ember fallback is dark; a light palette would draw,
but the browser's own parts would not follow it.

**Seam for 0.5.0.** Protocol 8's `view` messages are not handled. The
renderer for them goes in `src/view/` and is reached only through
`renderView(view)` (`src/view/index.ts`), which answers `undefined` today
so callers draw their own fallback. When protocol 8 lands: regenerate
`protocol.ts`, add `view` to the declared caps, route `view` messages from
the core to `renderView`. Approval cards never go through it.
