# H7 desktop

The desktop app: a window (Tauri 2, Solid) on the same `h7-server` the
terminal UI uses. It lists the threads, opens a thread or a stored chat and
follows it live, with its tools, diffs and subagents. It starts new threads
and writes to them ([below](#writing)). Approvals and questions are answered
on their cards, and the thread's mode is set at the foot.

## The split

| Part | Where | What it does |
| --- | --- | --- |
| server | `server/`, unchanged | owns the threads and runs the plugins; it lives on when the window closes |
| plugins | `plugins/`, unchanged | run in the server and send view trees, never code or HTML |
| client: Rust core | `src-tauri/` | finds or starts the server, keeps the client's key, passes messages on; checks every call of the page ([below](#what-the-page-may-ask)) |
| client: page | `src/` | the app's state, and view trees drawn as elements |

In the page:

- `src/connection/` is the link to the server: `link.ts` is what the rest of
  the page knows of it, `sdk/` is that on the TypeScript SDK (`@h7/client`),
  and `wire.ts` passes its envelopes through the core. The shapes the page
  works with are in `src/model.ts`.
- `src/state/` is the window's state, without Solid: the threads and chats
  (`threads.ts`), the thread shown (`session.ts`), its page with what the
  user did to it (`page.ts`), the user's answers on their way to the server
  (`asks.ts`). What is written is in `composer.ts` (drafts, history, the
  queue's keys), `sends.ts` (messages on their way, the queue, stop),
  `attachments.ts` (pictures and long pastes), `complete.ts` (the `/` and `@`
  menus) and `folders.ts` (where a new thread starts). `watch.ts` says how a
  change reaches the page.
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
new chat there. Enter pressed meanwhile sends the message once the thread is
back, unless the user presses Esc or writes on; once the app gave up, the
message waits in the box for another Enter, and it says so.

Started without a terminal (Finder, the start menu, a launcher), the app
knows little of the user's PATH, and nothing of what a shell sets. When it
then has to start the server, it asks the login shell, for 10 seconds at most,
and gives the server its PATH and its other variables, as a terminal would:
`ANTHROPIC_API_KEY`, a proxy, `CLAUDE_CONFIG_DIR`
(`src-tauri/src/search_path.rs`). They go to that server only, never to the
page or a log. `H7_HOME` and `H7_SERVER` are not taken. On Windows PATH comes
from the system's settings, and the app has the variables set there already;
those of a PowerShell profile are not read. A shell that does not answer in
time is said in a line over the thread, with how to try again: the server has
none of its variables then. From a terminal the app keeps what
it has. Either way the folders where `claude` is usually found come last.
The usual folders are there even before anything is installed in them.
If `claude` is still not found, and `config.toml` names none, a line over the
thread says so, and what to install. A turn that fails as nobody is signed in
to Claude Code says to do that in a terminal.

Run one app at a time for a home. The server keeps one link for each client,
and every app is the client `desktop`: a second one takes the link of the
first, which takes it back.

**Notifications** are the server's (`plugins/notifications`), with or without
a terminal. The window tells it whether it has the focus and is in sight, when
the last key or click was, and which card is on the screen
(`src/state/presence.ts`), so none comes for what the user looks at. On macOS
they are Terminal's, and a click opens that. On Windows and Linux a click does
nothing.

The sidebar has the threads the server holds, each in one place: a thread or
chat in which this app has seen subagents is under "Swarms", the others are
under "Threads", what waits for you first. The filter there shows all of
them, those that need you, or this folder's. The row of the open thread says
how many of its agents are at work (`6 agents`); they are listed on the
right. The plus beside "Swarms", on a new machine "Start a swarm", opens a
new thread with the first words of its message in the box, and sends
nothing. At the bottom, "In progress" lists the threads at work and
"Archived" the latest 50 stored chats that are not open in H7; both open in
the place of the threads, and `esc` or their head goes back. H7 has no
archive of its own: no chat is moved. Your name at the bottom is this
computer's account's and stays in the window; it opens a menu with the
server's version, the state of the connection and the keys. The button at
the top right hides the sidebar, also for the next start; the button in the
top bar or `ctrl+b` brings it back.

A press on the thread's title in the top bar, or Enter on it, makes it a field:
Enter or leaving it renames the chat, `esc` does not (`src/state/rename.ts`).
`/rename` alone does the same, and `/rename a name` names it at once. A name
that was not kept is told, and the words are back in the field.

Each chat in the sidebar has a menu (`src/state/chat_actions.ts`):
the three dots on its row, a right click, or `shift+F10`. It renames, pins and
forks the chat, as `/rename`, `/pin`, `/unpin` and `/fork [title]` do for the
open one. Pinned chats say so and come first in their group. A fork is a new
chat with the conversation so far, and opens once it is made; the server
refuses one while a turn runs. The open chat can also be closed: what it does
is stopped, and it is under "Archived" until it is opened or written to again.
The server does not say which chats were closed, so this app keeps that itself
(`src/state/closed.ts`), and other clients still list them. A chat made in Claude
Code outside H7 has no menu until it is opened: then it goes on as a thread of
H7's. When the server cannot make one, as when the chat's folder is gone, the
chat can only be read.

A thread or chat on another coding agent than Claude Code has that agent's
name beside its title there, and one on an added account the account's name too,
as in "Claude Code (Work)". An open thread's agent stands under the message
box, Claude Code too.

While a thread's subagents work, a sidebar on the right lists them, the agents
of a workflow too: those that need you, that work, that failed since your last
message and that are finished, each with its tokens and its time. One that
works is under the one that started it, whose row counts them all (`4 of 9`);
with more than eight at work the swarms are closed and each has one line. The
numbers at the top are those of the sections under them. A
press shows one's page in the chat's place, and "Main agent" is the way back.
The button with two corners shows all of them as a table in the chat's place, to
filter and to sort by a column; `esc` or its close button goes back, and from
an agent opened there `esc` goes back to where it was opened, as it was left.
"Timeline" there shows the same rows by when each began, with a bar for when it
ran, under the time of day: the last 15 minutes, 1, 6 or 24 hours. The arrows
beside the date, or the wheel sideways, go to what ran before and after, past
the time in which none did; only those that ran in what is shown have a row. An
outline still works, a filled orange one waits for you. A closed swarm's bar
covers all that is in it, with an orange diamond at its end while one of them
waits for you. The brightest times are those of the swarms and of the one in
each that took longest.

What each does comes from the server's tree; when it began, when it ended and
what came of it from the logs, which the app reads for that
(`src/connection/sdk/live_agents.ts`). One that was stopped with its turn or
with the coding agent has no time, as nobody wrote down when.

In a window narrower than 1,100 pixels (830 while the left sidebar is hidden)
the sidebar opens over the chat, with the button "Agents" in the top bar, which
also brings it back once it was closed.

| Key | What it does |
| --- | --- |
| `ctrl+r` | the list of stored chats |
| `ctrl+n` | the next thread that waits for you |
| `ctrl+b` | to the list of threads and back, also when the sidebar is hidden; then the arrows and Enter |
| `ctrl+1` to `ctrl+9` | a thread by its place in the sidebar |
| `ctrl+tab`, `ctrl+shift+tab` or `ctrl+pgdn`, `ctrl+pgup` | the next thread, the previous one |
| `ctrl+t` | the thread's tasks, with the subagents that do them |
| `pgup`, `pgdn`; `ctrl+up`, `ctrl+down` | scroll the chat by a page, by three lines |
| `home`, `end`; `ctrl+home`, `ctrl+end` | the start and the end of the chat |
| `cmd+n`, elsewhere `ctrl+shift+n` | the home screen, to start a new thread |
| `alt+1` to `alt+4`, on macOS with `cmd` too | on the home screen, a recent chat, while nothing is written |
| `esc` | in "In progress" and "Archived": back to the threads |
| `esc`, `[`, `]` | in a subagent: back (to the tasks or the table of all agents, if it was opened there), the one before, the one after |
| arrows, `enter` | among the agents on the right: move, close and open a swarm, show one |
| `ctrl+a` | the code or the output the keys are in; again, the whole chat |
| `ctrl+c` | copy what is selected |
| `shift+F10`, the menu key | the menu: Copy, Copy link, Select all; on a chat in the sidebar, the chat's own |
| `ctrl+plus`, `ctrl+minus`, `ctrl+0` | everything larger, smaller, the usual size |
| `?`, `F1`, `ctrl+/` | the list of keys |
| `1` to `9`, the arrows, Enter | on a card: its answers |
| `y`, `n` or `esc`, `e` | on an approval: yes, no, edit it first |
| Space, left and right | on a question: tick, the other questions |

On macOS `cmd` works too, but not for `n`, `tab` and the scrolling keys;
there `cmd+up` and `cmd+down` are the start and the end of the chat, and the
system keeps `ctrl+up` and `ctrl+down` for itself. Where the 6 types the
minus (a French keyboard), `ctrl+6` makes the text smaller and opens no
thread. While a
text box has the keys, the plain ones and those that move its caret are its
own.
`src/ui/keys.ts` has them all; a test holds the list and the keys together.

A copy gives text as it reads, without line numbers and marks; what was
written out as an escape copies as the character it stands for, and the
window says so, also of a character in an answer that does not show at all.
Control characters are never copied. "Copy answer" gives the answer's own
Markdown. The size is kept for the next start (`src/state/zoom.ts`).

A card takes no answer in its first second, nor in the one after a key that
was not for it. It stays until the server says that it was answered, and
says why when an answer did not count; one answered in another window goes.
A no may say what to do instead; one that says nothing stops the turn, unless
a subagent asked. The app never offers bypass mode: a thread that is in it
shows so, and can be taken out of it.

A question cannot be dismissed: H7 has no way to. Answer it, or stop the turn.
What H7 itself asks (its `Prompt` nodes, such as whether to install a plugin)
has a card of its own, and so has what a plugin asks this window.

## Writing

**A new thread** starts with its first message, written on the home screen, in
the folder named under the box. A click on the name offers the known folders
and the system's folder picker, until that message; then the folder stays. `New thread` and `/clear` go to the home screen; the
TUI makes the thread at once. If the user's own settings start threads in bypass mode, the page says so and
sends the first message only on a second `enter`; then the core asks in a
system dialog, whatever the page did ([below](#what-the-page-may-ask)).

| Key in the text box | What it does |
| --- | --- |
| `enter` | sends; while a turn runs the server queues the message. |
| `ctrl+enter`, `cmd+enter` | sends to the front of the queue while a turn runs; into the turn once an agent can take it |
| `shift+enter`, `alt+enter`, `ctrl+j` | a new line |
| `up`, `down` | in the empty box: the queued messages, then those sent before |
| `esc` | closes the menu, leaves the queue, or stops the turn; on an idle thread it cancels a wait to resume after a usage limit |
| `/`, `@` | the commands, and the files of the folder |

On a queued message `enter` edits, `s` sends it now, `del` takes it out and
`shift+up` and `shift+down` move it; its buttons do the same.

**Steering** is the TUI's `ctrl+enter`. The message goes into the running turn
if the agent takes one, else to the front of the queue. It answers no card, and
a command never goes in. With no turn running it is sent as with `enter`.

**Pictures** are pasted, dropped anywhere in the window, or chosen with the
button in the box: PNG, JPEG, GIF or WebP, at most 10, of 3.75 MB and 8000
pixels a side each, and 12 MB for the whole message. None is made smaller. A
paste of more than 10 lines or 1000 characters is folded into a mark, and sent
whole.

**`/`** has the coding agent's commands and those of H7 that work here
(`HERE` in `src/state/complete.ts`): `/clear`, `/resume`, `/pin`, `/unpin`,
`/fork`, `/rename`, `/model`, `/backend`, `/account`, `/mode`, `/plugin`, `/plugins`,
`/help`, `/version` and `/log`. Alone, `/model`, `/rename` and `/backend` open
their list or field; the choice in the list of `/backend`, which takes no words
here, asks in a system dialog. `/account` lists the accounts of the chat's agent, on
the home screen of the thread it starts there
(`src/state/accounts.ts`), and `/account work` chooses one of them: each move
asks in a system dialog (`src-tauri/src/wire/accounts.rs`), and nothing in the
app moves a chat by itself. **Add an account** under that list opens a terminal
window, where the user names the account and its provider's own program does the
login (`src-tauri/src/sign_in.rs`). The default is set in the terminal. `/mode` opens the list at the foot of the window,
and `/mode plan` sets the mode as that list does: never bypass mode. `/plugin`
and `/plugins` alone, `list` and `log` say what they do in the terminal.
What changes which plugins H7 runs stays in the terminal window, and so do the
other commands of H7: the window says so, and never sends them to Claude as
words.

A plugin's command (`/usage`, `/wt`) runs on the server, in a thread and on the
home screen, and what `/help`, `/version`, `/log` and `/plugin list` say shows
in the chat.

**`@`** names files of the folder, once that was picked in this window in the
system's picker; for another folder the list says so.

**Nothing written is lost.** Each thread has its own draft, and so has the home
screen. A message goes with an id, so that one whose answer was lost with the
connection comes back into the box and can be sent again without reaching
Claude twice. When its thread is gone or its box holds other words, `up` in an
empty box brings it back. What is not
sent stays on disk (`src-tauri/src/drafts.rs`), a moment after it is typed, and
is there again for the next window: in `desktop/drafts` in H7's home, with its
pictures, readable by the user's account only, until it is sent or cleared.
Two windows open at once each have their own. Of messages that did not go and
are in no box, the 20 newest stay. An edit of a queued message is not kept.

The model's button in the box opens the list of the server's catalog, first the
models, then the efforts (`src/state/models.ts`, `src/ui/model.tsx`). It opens
on the one the thread runs on, which has a tick. Only a thread has models to
list, so on the home screen it starts the thread first; until then it says the
model the last new thread got without a choice (`src/state/new_model.ts`), as
the server knows it only once the agent runs. `/model` alone in the text box
does the same.

A plugin shows a tree of the 21 components of the SDK
(`sdk/ts/src/client/ui.ts`), drawn by `src/ui/plugin_ui.tsx` within the limits
of `src/view/plugin_ui.ts`: the plugin says what, the window how. Where it
stands is `src/state/plugin_ui.ts` and `src/ui/plugin_places.tsx`: a screen in
the thread's place, the sidebar at the right, the line under the box, a toast
over the foot, or in the thread, under an entry or at its end. Each says whose
it is, and none covers a card or takes the keys by itself. ctrl+l lists the
screens, and the palettes and words plugins offer; a palette whose text could
not be read is not taken (`src/view/accent.ts`). To see it all:
`npm run dev:mock`, then `?plugins&thread=tools`, with `&open=every` for the
components and `&palette` for a light window.

What a plugin asks of the window that ran its command (an intent) is read by
`src/connection/sdk/intents.ts` and done by `src/state/intents.ts`: its panel,
another thread, the settings, the keys or a list opens or closes, a question is
a card, and a note stands over the foot for a while. What is being written
keeps the keys. Once the user closes such a view, its plugin is told.

A plugin's keys work in the window too (`src/state/plugin_keys.ts`), chords
(`ctrl+g s`) included, and the list of keys has them. The app's own keys and
those that edit text are never a plugin's. The core lets a press through only
for a key the server lists for that plugin.

## What the page may ask

The core does not trust the page. It finds `h7-server` (`H7_SERVER`, the
installed version, else the one beside the app), and starts it as
`serve --home <home>` when nothing listens on the home's pipe
(`src-tauri/src/wire/launch.rs`).
The app is the client `desktop` of the node: its key is
`identity/client/desktop.key` in the home, made on first use and paired
with `h7-server pair` when `clients.toml` (read as TOML, so an entry edited
by hand is kept) does not list it; the key never reaches the page. The
core signs nothing until the server has proved it is this home's node: its
welcome names the node and the node's key in `identity/known.toml`, and its
proof verifies with that key. The page runs
`@h7/client` over `wire_open`, `wire_send`, `wire_sign` and `wire_close`:
the core passes each ProtoWire envelope whole, signs only the link's own
handshake transcript, and reads every envelope the page writes first
(`src-tauri/src/wire/gate.rs`). Before the handshake is over only the
handshake passes. After it only these pass, on the link's own node:

| To | Calls |
| --- | --- |
| `gateway/main` | `attach`, `grant`, `tree`, `log`, `summary`; the remotes `answer_prompt` (to a prompt of the link's tree up a second or more) and `presence`; on the attach stream also `intents.closed` and `intents.decline`: what became of a view a plugin asked this window to show |
| `svc/threads` | `create`, `get`, `list`, `transcript` |
| `svc/commands` | `list`; `stop`, always after a yes in a system dialog; `run` for `/help`, `/quit`, `/version`, `/log`, `/plugin` and `/plugin list` or `log`, and for a command that the server's catalog lists as a plugin's, but none of a name the app does itself, such as `/backend` or `/mode` (another line is answered `h7/command_unknown`) |
| `svc/backends` | `list` |
| `svc/catalog` | `select` and `set`, never with the mode without approvals; `set` after a yes in a system dialog, but for a few settings |
| `svc/secrets` | `set_plugin`, always after a yes in a system dialog |
| a plugin | `ui_event`: what the user did in its UI, one of `press`, `toggle`, `select`, `change` and `submit`, for one mount and node, with a value of at most 128 KiB, naming no thread but one whose log this window follows (`ui_event.rs`) |
| a thread | `send`, `steer`, `approve` (never `always:`: a rule is kept at the ask's prompt) and `answer_question` (to an ask of its log, up a second or more), `interrupt`, `remove_context`; `rename`, `pin` and `fork` for any whole chat, never a subagent; `close` for a whole chat whose log this window follows; of a thread this window follows, but no subagent's, `queue_edit`, `queue_move`, `queue_send_now` and `queue_withdraw` |

Anything else is answered `h7/denied`, as the server would. An envelope
larger than 16 MiB ends the link.

An answer counts only to what the server put up on this link: an ask in the
log of a thread the window follows (`thread.approval_needed`,
`thread.question`), or a `Prompt` node of its tree. The core reads both on
their way to the page (`src-tauri/src/wire/asks.rs`), and takes no answer
in the first second; an ask behind another comes up when that one
goes.

`stop` always waits for the user's yes in a system dialog, which names the
chats that the tree says run a turn or wait for an answer. A yes does not hold
for a chat that started to work since: it is asked again. While `h7 update`
waits (`update_ready` on the tree's `Server` node) the sidebar says so, and the
same menu switches at once: it stops the server, which `h7 update` waits for.
The app pairs with `logs:read` and `server:stop` for this, which `*` leaves
out, as the terminal's window does; one paired before is paired again.

The settings (ctrl+, or the menu at the bottom of the sidebar) are the
catalog's list, H7's own and then each plugin's. The core reads that list from
the tree too, so its dialog names the setting, its plugin, its value now and the
new one, whatever the page says. Without a dialog pass only those in `HARMLESS`
(`src-tauri/src/wire/settings.rs`): what is drawn, and when H7 notifies. All
others ask, one the core does not know included. A value that names the mode
without approvals is refused, also as the default a cleared setting goes back
to, and so is one too long to show whole. A plugin's secret is typed in a
password box, sent once with `secrets.set_plugin` and dropped from the page at
once; the dialog names it and never shows it.

What outlives the moment waits for the user's yes in a system dialog, which
the page cannot draw or press (`src-tauri/src/wire/lasting.rs`):
an `always:folder` or `always:global` answer to a prompt (`always:session`
keeps the rule for the thread only, and passes), a folder trusted, a
plugin's install, an approval with an edited input, a mode that asks less
(`acceptEdits`, `auto`), and the first words to a thread that its log or the
tree says runs without approvals (asked once, until its mode changes or the app
closes; a queued message edited or sent now counts as words). The core acks the call at once and holds it; after a yes it is
checked again and goes on, after a no the page hears why. One
box is up at a time, for all of the app, and after two noes in a row the next
has to wait, longer with each no. Neither the box nor an approval takes a yes
in its first second.

To let the page make another call, add it to `src-tauri/src/wire/gate.rs`, only
for the addresses that need it, with a test for what passes and one for what
stays refused. What loosens approvals or lasts needs a dialog in `lasting.rs`.

The window itself stays on the app's own page (in a dev build, the page's dev
server): a link or script that would take it to another address does nothing,
and no new window opens (`src-tauri/src/app.rs`, `onNewWindow` in
`src-tauri/tauri.conf.json`).

The page's other commands are these:

- `app_info`: the version, and whether this is a smoke run, which
  `smoke_done` ends.
- `pick_folder`: the system's folder picker.
- `open_link`: opens only http, https and mailto addresses.
- `zoom`: sizes the window's contents, from 80 to 200 percent.
- `account_name`: the first name of the account on this computer, for the
  sidebar; it is sent to no server and not logged.
- `add_account`: says in a system dialog how a login goes and where the
  password is typed and, after a yes, opens a terminal window with
  `h7-server account add` for `claude` or `codex`, and nothing else the page
  says.
- `drafts_load`, `drafts_keep`: this window's unsent drafts on disk, by a plain
  name each: at most 200, 64 MiB in all, and no other file. Those of windows
  that are gone are taken over up to that; the rest wait for a later window.
- `list_files`: the names of the files below a folder, for `@`; never what
  is in them. The folder must be one picked with `pick_folder`, and not a
  whole drive. Links are not followed, folders such as `.git` and `node_modules`
  are left out, and it ends at 5000 files, 12 folders deep, or after three
  seconds. One list is made at a time.

"Don't ask again" on a card is the answer to its ask's prompt
(`src/connection/sdk/rules.ts`), offered where the server offers it: for the
session, the folder or everywhere. A prompt does not name its ask, so the
page matches the two by the question the server makes of the tool and its
input, and offers nothing when two asks have the same one. A yes that does
not reach the thread within 5 seconds opens the card again.

## Install

Rust and Node.js as in [.github/CONTRIBUTING.md](../../.github/CONTRIBUTING.md#setup), and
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

Tried so far: the app on macOS (Apple silicon), and on Ubuntu 22.04 an early
state of it. On Windows nothing here has been tried by hand yet.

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
printf "[backends.claude]\nprogram = '%s'\n" "$PWD/target/debug/fake-claude" > "$H7_HOME/config.toml"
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

Its log is `$H7_HOME/logs/server.log`. It also listens on a port that all servers
share (7457): while another one runs, start yours by itself, with
`h7-server serve --home "$H7_HOME" --listen "pipe:$H7_HOME/run/h7.sock"`.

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
with sample threads: a turn that streams, tools and diffs, approvals and
questions of every kind, subagents, queues and 5,000 items, and with `?plugins`
a plugin in every place. What you write is
answered; `ask` gets an approval and `fail` a failure. It needs no Rust, no
`h7-server` and no temporary home. The address picks what shows:
`?thread=tools`, `?thread=agents&agent=task1`,
`?thread=scopes&answer=edit` for a card's states, `?show=refused` or another
state of writing, `?thread=agents&show=tasks` or another of what lies over a
thread (`keys`, `model`, `effort`, `lacks`, `tell`), `?link=reconnecting`, and `still` keeps it from moving (see
`dev/main.tsx`; the threads and states are in `dev/scenes.ts`). The browser's
own question stands in for the system dialog: when the core asks about something
else, change `test/core_rules.ts` too. Neither `dev/` nor the mock is in the app.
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

`test/page.test.ts` plays the window itself, its cards, keys and clicks, on
a small page of its own (`test/page.ts`): no browser is needed, and nothing
in it has a size. How the window looks, and what scrolls, is for `dev:mock`.

`build:page` comes before cargo because Tauri embeds `dist/` when it
compiles. The tests against a real server run only when `H7_SERVER` is set;
each makes a temporary home of its own. The licence test
(`test/notices.test.ts`) needs cargo, and the internet the first time: cargo
fetches the crates of all three systems. Without cargo it is skipped.
`test/webkit.test.ts` runs the page in the system's WebKit, on macOS only. The
Rust core is a Cargo workspace of its own, so `cargo test --workspace` at the
root does not run its tests.

`test/webview.test.ts` opens the page on the mock in the system's WebKit,
and tries keys, presses, scrolling and copies there. It runs on macOS only;
elsewhere the file has no tests, and the smoke run below tries less.

`test/robot/` uses the app as a person does, with real clicks and keys, a real
server and `fake-claude`: on Linux the real app in its window, on macOS the
built page with the app's Rust core. `npm test` does not run it;
[its README](test/robot/README.md) says how.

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
  stops. CI installs, updates and removes it on Windows; nobody has tried it
  by hand yet.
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

The two may have different versions: the app says so when it cannot link. Then
update the older of the two: the app with a newer installer (`h7 update` does
not touch it), the server with `h7 update` and `h7 stop`.

`/plugin` in a terminal window works only on an installed H7's server: the
program that installs plugins does not come with the app.

### Update and remove

`h7-server` runs on when the window closes, so that threads go on. To stop it,
choose "Stop the server" in the menu at the bottom of the sidebar (or run
`h7 stop`). The app first says in a system dialog which chats are working and
would stop; what they did so far is kept. It starts no server again by itself:
"Start it now" does.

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

### Try a branch on a Mac

The app of a branch, built on your own Mac without waiting for CI. It needs
Rust (rustup), Node.js and `xcode-select --install`:

```
git clone --branch desktop/agents-sidebar https://github.com/hkfe/h7 h7-desktop
cd h7-desktop/clients/desktop
npm ci
npm run package
open src-tauri/target/installers/*.dmg
```

Drag H7 to Applications. An installed H7 has a server of its own, which the
app would use, without what the branch changed in `server/`. This opens the
app with the server that came with it, in a home of its own beside `~/.h7`:

```
open -n --env H7_SERVER=/Applications/H7.app/Contents/MacOS/h7-server \
  --env H7_HOME="$HOME/.h7-desktop-try" /Applications/H7.app
```

Claude Code's own chats show there too. For a newer state of the branch:
`git pull`, then again from `npm ci`. Stop the old server before you open the
new app: "h7-server" in Activity Monitor, the one whose open files are in
`~/.h7-desktop-try`.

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
node_modules/.bin/bun scripts/smoke_chat.ts
src-tauri/target/debug/h7-desktop --smoke
```

The first makes a folder in the temporary home, with a stored chat that names
it. The real app then starts, connects, opens a thread of its own and loads
the bundled fonts. It opens and
closes the tasks and the list of keys, looks that the keys go back to the
chat, copies a line, makes the text larger and back, and opens the list of
models. Last it
writes one message in the text box, for a new thread in that folder, and waits
for the whole reply. It prints one line and exits 0, or 1 with what was
missing; without the stored chat it sends nothing and exits 1. Use it only
with the temporary home above. On Linux without a screen, put `xvfb-run -a`
in front. On Windows use the debug build: the release build has no console,
and prints only when its output goes to a file or a pipe.

`cargo build` and `cargo test` put a dev build in the same place, which has
no page of its own: run `npm run build -- --debug` again before this.
