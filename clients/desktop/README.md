# H7 desktop

The desktop app: a window (Tauri 2, Solid) on the same `h7-server` the
terminal UI uses. For now it only reads: it lists the threads, opens a
thread or a stored chat and follows it live, with its tools, diffs and
subagents. An approval or a question shows as a card, and is answered in
the terminal window; threads are started and written to there too.

## The split

| Part | Where | What it does |
| --- | --- | --- |
| server | `server/`, unchanged | owns the threads and runs the plugins; it lives on when the window closes |
| plugins | `plugins/`, unchanged | run in the server and send view trees, never code or HTML |
| client: Rust core | `src-tauri/` | finds or starts the server, says hello, passes messages on; checks every request of the page ([below](#what-the-page-may-ask)) |
| client: page | `src/` | the app's state, and view trees drawn as elements |

In the page:

- `src/connection/` is the link to the server.
- `src/state/` is the window's state, without Solid: the threads and chats
  (`threads.ts`), the thread shown (`session.ts`), its page with what the
  user did to it (`page.ts`). `watch.ts` says how a change reaches the page.
- `src/view/` turns what the server sends into plain data: a transcript's
  items and blocks, what a tool's row says, Markdown, a plugin's view tree.
- `src/ui/` draws that. `style.css` lists the class names; `tokens.css` has
  the design's colours, sizes and fonts.

The modules follow `clients/tui`; keep them alike. Text from the server is
drawn as text, never as HTML, and a character that does not show is written
out (`<U+200B>`) wherever a command is to be judged. The fonts (Geist and
JetBrains Mono, OFL-1.1) come with the app; their licences are in
`public/licenses/`.

When the connection drops, the thread stays in sight and opens again once
the server is back, by the ids the new connection names. One that cannot be
opened again gives way to the home screen, which says why; the TUI makes a
new chat there.

Started without a terminal (Finder, the start menu, a launcher), the app
knows little of the user's PATH. When it then has to start the server, it
asks the login shell for PATH, for 3 seconds at most, or on Windows the
system's settings, and gives that to the server
(`src-tauri/src/search_path.rs`). From a terminal it keeps the PATH it has.
Either way the folders where `claude` is usually found come last. No other
variable is taken: what else `claude` needs from a shell, such as
`ANTHROPIC_API_KEY`, reaches a server started by `h7` in a terminal only.
If `claude` is still not found, and `config.toml` names none, a line over the
thread says so. A second app started is a second window on the same server.

The sidebar lists the threads the server holds, as the TUI does, and under
them the ten latest stored chats, which the TUI shows on `ctrl+r` only.

| Key | What it does |
| --- | --- |
| `ctrl+r` | the list of stored chats |
| `ctrl+n` | the next thread that waits for you |
| `ctrl+b` | to the list of threads and back; then the arrows and Enter |
| `ctrl+1` to `ctrl+9` | a thread by its place in the sidebar |
| `ctrl+tab`, `ctrl+shift+tab` or `ctrl+pgdn`, `ctrl+pgup` | the next thread, the previous one |
| `ctrl+t` | the thread's tasks, with the subagents that do them |
| `pgup`, `pgdn`; `ctrl+up`, `ctrl+down` | scroll the chat by a page, by three lines |
| `home`, `end`; `ctrl+home`, `ctrl+end` | the start and the end of the chat |
| `alt+1` to `alt+4` | on the home screen, a recent chat |
| `esc`, `[`, `]` | in a subagent: back (to the tasks, if it was opened there), the one before, the one after |
| `ctrl+a` | the code or the output the keys are in; again, the whole chat |
| `ctrl+c` | copy what is selected |
| `shift+F10`, the menu key | the menu: Copy, Copy link, Select all |
| `ctrl+plus`, `ctrl+minus`, `ctrl+0` | everything larger, smaller, the usual size |
| `?`, `F1`, `ctrl+/` | the list of keys |

On macOS `cmd` works too, but not for `n`, `tab` and the scrolling keys;
there `cmd+up` and `cmd+down` are the start and the end of the chat, and the
system keeps `ctrl+up` and `ctrl+down` for itself. Where the 6 types the
minus (a French keyboard), `ctrl+6` makes the text smaller and opens no
thread. While a text
box has the keys, the plain ones and those that move its caret are its own.
`src/ui/keys.ts` has them all; a test holds the list and the keys together.

A copy gives text as it reads, without line numbers and marks; what was
written out as an escape copies as the character it stands for, and the
window says so, also of a character in an answer that does not show at all.
Control characters are never copied. "Copy answer" gives the answer's own
Markdown. The size is kept for the next start (`src/state/zoom.ts`).

`src/protocol.ts` and `src/view/components.ts` are generated: see
[CONTRIBUTING.md](../../CONTRIBUTING.md#dependency-rules).

The model's button in the top bar opens the models plugin's own list, first
the models, then the efforts (`src/state/models.ts`, `src/ui/model.tsx`). It
is the one plugin float the window draws; any other is closed as it comes,
and the window says to open it in the terminal. The button runs `/model`, so
it works once `command.run` is on.

## What the page may ask

The core does not trust the page. Each connection has a gate
(`src-tauri/src/gate.rs`) that hears what the server says and checks every
request against it, by contents and not only by type. What passes is written
anew from the fields the app knows, so unknown fields and `env` are gone. The
rest is answered with an `error` that has the request's id, as the server
would: `forbidden`, `bad_request`, `too_large`, `busy` or `overloaded`.

On now:

| Request | Passes when |
| --- | --- |
| `sessions.list`, `view.resync` | always |
| `chats.list` | `cwd` is a whole path, or `/`; on Windows a network path must also be known or picked |
| `session.open` | the server named the thread and the chat on this connection; without a chat, `cwd` must also be the thread's folder, one the user picked, or one of a known thread or chat |
| `session.detach`, `session.agent` | this connection opened the thread |
| `commands.list` | the folder is known or picked; the thread, if one is named, was opened here |
| `view.event` | `esc`, to a plugin's float this window has; in the models plugin's list of models or efforts also `select` of an id it lists, and `enter`. The list of `/mode`, drawn in the same float, can only be closed |

Written and tested, but off: `session.send`, `session.queue`,
`session.interrupt`, `session.approve`, `session.answer`,
`session.set_mode`, `command.run`, and `ui.reply` to a question whether to
trust a folder. `session.set_model` is on for `--smoke` only. Everything
else is refused.

What outlives the moment (a rule kept for a folder, an edited command, a
trusted folder, `acceptEdits` or `auto` mode) also needs the user's yes in a
system dialog, which the page cannot draw or press. The request waits
meanwhile and others go on. A no is `forbidden`, with a message that starts
"declined". Neither the box nor an approval takes a yes in its first second.
One box is up at a time, and after two noes in a row the next has to wait
(`busy`), longer with each no. An edited command may change only the fields
that were asked for, and only as much as the box can show whole.

The page's other ways out are the commands `pick_folder`, the system's
folder picker, `open_link`, which opens only http, https and mailto
addresses, and `zoom`, which sizes the window's contents from 80 to 200
percent.

To turn a request on, in the change whose page code sends it:

1. In `Gate::rule` (`src-tauri/src/gate.rs`), change its `on(Later)` to
   `on(Page)`. A type that is not in the table yet, or is under "Never",
   needs a rule of its own first.
2. Read its rule in `src-tauri/src/gate/` against what the page will send,
   and change the test that says it is off
   (`what_is_off_is_refused_only_because_it_is_off`).
3. Add it to `src-tauri/tests/server.rs`, against the real server, and move
   it in the lists above.

## Install

Rust and Node.js as in [CONTRIBUTING.md](../../CONTRIBUTING.md#setup), and
what Tauri needs
([its list](https://v2.tauri.app/start/prerequisites/)):

- **macOS**: the command line tools, `xcode-select --install`.
- **Windows**: the Microsoft C++ Build Tools with *Desktop development with
  C++*, and the WebView2 runtime, which Windows 11 already has.
- **Linux** (Debian and Ubuntu; the last two are for the smoke test
  without a screen):

  ```
  sudo apt-get install build-essential file libwebkit2gtk-4.1-dev \
    libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev libxdo-dev \
    libssl-dev xvfb xauth
  ```

Only macOS has been tried so far. On Windows and Linux nothing here has
been run yet.

Then, from the repo root:

```
cargo build --locked -p h7-server -p fake-claude
cd clients/desktop
npm ci
```

## A temporary home

Never work against `~/.h7`: without `H7_HOME` the app uses it, and starts
the installed server there. Set these first, from the repo root, in the
shell you run everything below in (bash or zsh):

```
temp=$(mktemp -d)
export H7_SERVER="$PWD/target/debug/h7-server"
export H7_HOME="$temp/home" H7_LOCK_DIR="$temp/locks"
export CLAUDE_CONFIG_DIR="$temp/claude" CODEX_HOME="$temp/codex"
mkdir -p "$H7_HOME" "$CLAUDE_CONFIG_DIR" "$CODEX_HOME"
echo "claude = '$PWD/target/debug/fake-claude'" > "$H7_HOME/config.toml"
```

In Git Bash on Windows, add `.exe` to both programs and give their paths
as `$(cygpath -m "$PWD")/target/debug/...`.

`H7_SERVER` is the server the app starts when none listens, and
`fake-claude` stands in for `claude`. The server keeps running after the
window closes. Stop it with the TUI's `h7 stop`, from the repo root in the
same shell:

```
(cd clients/tui && npm ci && node_modules/.bin/bun src/main.tsx stop)
```

Its log is `$H7_HOME/server.log`.

## Run

From `clients/desktop`, as is everything below:

```
npm run dev
```

It builds the Rust core, opens the window, reloads the page as you edit
`src/` and rebuilds when you edit `src-tauri/`. The page's port, 5177, must
be free. On Windows a rebuild of `src-tauri/` can also end the server the
app started; the app starts it again.

### Without a server

```
npm run dev:mock
```

It opens the page alone in your browser, on a mock server inside the page,
with sample threads: a turn that streams, tools and diffs, an approval, a
question, subagents and 5,000 items; the models plugin's list works too. It
needs no Rust, no `h7-server` and no temporary home. The address picks what shows: `?thread=tools`,
`?thread=agents&agent=task1`, `?link=reconnecting`, and `still` keeps it
from moving. `?thread=agents&show=tasks` opens what lies over a thread:
`tasks`, `keys`, `model`, `effort`, `lacks` or `tell` (see `dev/main.tsx`;
the threads are in `dev/scenes.ts`). The mock lets through only what the Rust core does: when the core's rules
change, change `FORWARDED` and `forbidden` in `test/mock.ts` too.
Neither `dev/` nor the mock (`test/mock.ts`) is in the app.
Vite runs one dev server for this folder at a time: stop `npm run dev` first.

## Test

```
npm run typecheck
npm test
npm run build:page
cd src-tauri
cargo fmt -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

`build:page` comes before cargo because Tauri embeds `dist/` when it
compiles. The tests against a real server run only when `H7_SERVER` is set;
each makes a temporary home of its own. The Rust core is a Cargo workspace
of its own, so `cargo test --workspace` at the root does not run its tests.

`test/webview.test.ts` opens the page on the mock in the system's WebKit,
and tries keys, presses, scrolling and copies there. It runs on macOS only;
elsewhere the file has no tests, and the smoke run below tries less.

`node_modules/.bin/bun scripts/speed.ts [long|stream|agents|switches]`
(macOS only) times the window in the system's WebKit
with 20,000 items, a 1 MB answer and 200 subagents. The data side of it is
in `test/speed.test.ts`, which compares one size with four times the size.

## Build

```
npm run build -- --debug
npm run build
```

The app is `src-tauri/target/debug/h7-desktop` or
`src-tauri/target/release/h7-desktop` (`.exe` on Windows). There is no
installer yet.

## Smoke

```
src-tauri/target/debug/h7-desktop --smoke
```

The real app starts, connects, opens a thread of its own, waits for the
status plugin's segment to be drawn and loads the bundled fonts. It also
opens and closes the tasks and the list of keys, looks that the keys go
back to the chat, copies a line, makes the
text larger and back, and opens the list of models if the core lets it. It
prints one line and exits 0, or 1 with what was missing. Use it only with the temporary home above. On Linux
without a screen, put `xvfb-run -a` in front. On Windows use the debug
build: the release build has no console, and prints only when its output
goes to a file or a pipe.

`cargo build` and `cargo test` put a dev build in the same place, which has
no page of its own: run `npm run build -- --debug` again before this.
