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

The sidebar lists the threads the server holds, as the TUI does, and under
them the ten latest stored chats, which the TUI shows on `ctrl+r` only.

| Key | What it does |
| --- | --- |
| `ctrl+r` | the list of stored chats |
| `ctrl+b` | to the list of threads and back; then the arrows and Enter |
| `alt+1` to `alt+4` | on the home screen, a recent chat |
| `esc`, `[`, `]` | in a subagent: back, the one before, the one after |

`src/protocol.ts` and `src/view/components.ts` are generated: see
[CONTRIBUTING.md](../../CONTRIBUTING.md#dependency-rules).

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

The page's other two ways out are the commands `pick_folder`, the system's
folder picker, and `open_link`, which opens only http, https and mailto
addresses.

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

Tried so far: macOS on Apple silicon, and Linux on Ubuntu 22.04. On Windows
nothing here has been run yet.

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
question, subagents and 5,000 items. It needs no Rust, no `h7-server` and
no temporary home. The address picks what shows: `?thread=tools`,
`?thread=agents&agent=task1`, `?link=reconnecting`, and `still` keeps it
from moving (see `dev/main.tsx`; the threads are in `dev/scenes.ts`). The
mock lets through only what the Rust core does: when the core's rules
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
each makes a temporary home of its own. The licence test
(`test/notices.test.ts`) needs cargo, and the internet the first time: cargo
fetches the crates of all three systems. Without cargo it is skipped. The
Rust core is a Cargo workspace of its own, so `cargo test --workspace` at
the root does not run its tests.

## Build

```
npm run build -- --debug
npm run build
```

The app is `src-tauri/target/debug/h7-desktop` or
`src-tauri/target/release/h7-desktop` (`.exe` on Windows). It has no
`h7-server` beside it; the [installers](#installers) do.

## Installers

| System | File, after `h7-desktop-<version>-` | Needs |
| --- | --- | --- |
| Windows | `x86_64-pc-windows-msvc-setup.exe` | WebView2, see below; no administrator |
| macOS | `aarch64-apple-darwin.dmg` (Apple silicon), `x86_64-apple-darwin.dmg` (Intel) | macOS 13.3 or newer |
| Debian, Ubuntu | `x86_64-unknown-linux-gnu.deb` | Debian 12, Ubuntu 22.04 (with its updates) or newer |

They are not published yet: CI keeps them for 7 days, as the artifacts
`desktop-installers-<system>` of a run that built them. `SHA256SUMS` lies
beside them. Claude Code itself is not in them: `claude` has to be installed.

- **Windows**: open the file. It installs for you alone, into
  `%LOCALAPPDATA%\H7`. The window is drawn by Microsoft's WebView2, which
  Windows 11 has and Windows 10 nearly always. Where it is missing, the
  installer fetches it from Microsoft; without the internet it says so and
  stops. This installer has not been run on a Windows yet.
- **macOS**: open the .dmg, drag H7 to Applications, and open it from there.
  Opened from the .dmg, its server would run from the .dmg, which then cannot
  be ejected.
- **Debian, Ubuntu**: `sudo apt install ./h7-desktop-<version>-x86_64-unknown-linux-gnu.deb`,
  with the `./`. The terminal H7's own package can be installed beside it.
- **Other Linux**: nothing yet. An AppImage is not made for now: what it sets
  for itself would reach the commands Claude runs, and let a library that lies
  in a project's folder run as code there, without being asked.

### What the system warns about

The files are not signed yet, so the system cannot tell who made them. Compare
yours with `SHA256SUMS` first: `shasum -a 256 FILE`, on Windows
`certutil -hashfile FILE SHA256`.

- **Windows**: "Windows protected your PC". *More info*, then *Run anyway*.
- **macOS**: most likely "H7 is damaged and can't be opened". It is not: macOS
  takes the missing signature of a downloaded app for damage, and has no button
  to go on. With H7 in Applications, run `xattr -dr com.apple.quarantine /Applications/H7.app`.
  [SIGNING.md](packaging/macos/SIGNING.md) says more.

### Which server it uses

One that already runs for your H7 home (`~/.h7`). If none does, the app starts
the installed H7's, and only without one the `h7-server` that came with it. So
the app and the terminal's `h7` show the same threads.

The app finds an H7 that `install.sh`, `install.ps1` or `h7 update` put into
`~/.h7`. It does not find one from Homebrew, Scoop, winget or a .deb, and starts
its own server then. To use that H7's server, run `h7 stop` and open `h7` in a
terminal before the app.

The two may have different versions, as long as they share a protocol
(`src/protocol.ts` has the range). When they do not, the app says "h7-server is
another version". Update the older of the two:

- "this H7 is older than h7-server": the app. Install a newer one; `h7 update`
  does not touch it.
- else the server: run `h7 update`, then `h7 stop`, and open H7 again. With the
  app alone, stop the server as below.

`/plugin` in a terminal window works only on an installed H7's server: the
program that installs plugins does not come with the app.

### Update and remove

`h7-server` runs on when the window closes, so that threads go on. The app
cannot stop it yet. Close all H7 windows first, as an open one starts a new
server at once. Then use `h7 stop`, or end `h7-server` in the Task Manager
(Windows), Activity Monitor (macOS) or System Monitor (Linux). Threads that are
working stop then; what they did so far is kept.

- **Windows**: a new installer goes over the old one. It asks how to install:
  leave *Do not uninstall* chosen. *Uninstall before installing* opens the
  uninstaller first, and takes H7 off the taskbar and the desktop. *Installed
  apps* in Settings removes the app, as "H7 Desktop". Both close the window and
  end the app's own server, after asking.
- **macOS, Linux**: drag the new app over the old one, or install the new
  .deb. To remove it, move H7 to the Trash, or `sudo apt remove h7-desktop`.
  The old server runs on either way, until it is stopped or you log out or
  restart.

`~/.h7`, with the settings the terminal's `h7` uses too, always stays. On
Windows, tick *Delete the application data* to remove the window's own data.

### Build them

```
npm run package
npm run package:check -- --folder src-tauri/target/installers
```

On the system the files are for: the first command builds `h7-server`, the
page and the app, and puts the installers and `SHA256SUMS` into that folder.
`--target x86_64-apple-darwin` makes the Intel files on Apple silicon (first
`rustup target add x86_64-apple-darwin`), `--out` names another folder. A Linux
file runs only where glibc is as new as on the machine that built it, or newer,
so build on Ubuntu 22.04 for others.

The second command tries them: it runs the app with `--smoke` on a home of its
own, where only the server that came with it can be found. It needs a built
`fake-claude`, named by `FAKE_CLAUDE`. On macOS and Linux it only unpacks; on
Linux it needs binutils, and `xvfb-run` where there is no screen. On Windows it
really installs, updates and removes H7 for your user and deletes the window's
data, so it asks for `--install`; it stops if H7 is installed. What each system
checks is in `packaging/<system>/check.ts`, for Windows also what is left to try
by hand: the check never opens the installer's window.

CI does both, in the `desktop` job of
[ci.yml](../../.github/workflows/ci.yml), on Windows, Ubuntu 22.04 and macOS:
on full runs, and on a pull request that runs this job and changes how the
installers are made or how the app starts its server, or that has the label
`build` or `preview`. The label alone does not start the job: a change to
`server/` alone gets no installer. "Installers or not" in that file has the list.

## Smoke

```
src-tauri/target/debug/h7-desktop --smoke
```

The real app starts, connects, opens a thread of its own, waits for the
status plugin's segment to be drawn and loads the bundled fonts. It prints one line and exits 0, or 1
with what was missing. Use it only with the temporary home above. On Linux
without a screen, put `xvfb-run -a` in front. On Windows use the debug
build: the release build has no console, and prints only when its output
goes to a file or a pipe.

`cargo build` and `cargo test` put a dev build in the same place, which has
no page of its own: run `npm run build -- --debug` again before this.
