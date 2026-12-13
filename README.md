# H7

H7 is a coding-agent CLI written in Rust. It does not call model APIs: it
drives the agent CLIs you already use, **Claude Code** and **Codex**, and puts
one server, one terminal UI and one plugin system on top of both.

## Why H7

- **One window for both agents.** Claude Code and Codex sessions sit side by
  side in the same UI, with the same keys, approvals, transcript and tool
  rows. Switch with `/sessions`; pick the backend per session.
- **Sessions outlive everything.** A server owns the sessions, not your
  terminal. Close the window, open another, attach from a script: the
  session is still there. `h7 server restart`, an upgrade or a crash
  suspends sessions; by default each comes back on its next message, Claude with
  `--resume` and Codex with `thread/resume`.
- **Agents talk to each other.** AgentTunnel is built in: every session gets
  tools to list other sessions, send them messages, ask and wait for an
  answer. Have Codex review what Claude wrote, and the verdict always comes
  back.
- **Plugins that work for both agents.** Luau plugins run in a sandbox inside
  the server, with explicit grants. A plugin written once (a review loop, a
  test runner, worktrees per session) works the same for Claude and Codex.
  H7 ships no plugins; [16 first-party plugins](#first-party-plugins) are one
  `h7 plugin install` away.
- **Scriptable.** `h7 run`, `h7 send`, `h7 attach` and `h7 approve` drive
  the same sessions the UI shows.

## Quick start

You need a recent stable Rust, a C++17 compiler (for Luau) and at least one
agent CLI on `PATH`, signed in: `claude`, or `codex` 0.162.0 or newer.

```
git clone https://github.com/hkfe/h7 && cd h7
cargo install --path crates/h7 --locked
cd ~/your-project
h7                          # type a message, press Enter
```

The first command that needs a server starts one. `h7 --backend codex` starts
Codex sessions instead. To add plugins:

```
h7 registry update          # fetch the plugin index once
h7 plugin install review    # then approve its permissions in the UI
```

The user guide is the book under [`docs/book`](docs/book/src/introduction.md).

## How it works

One H7 server runs per machine (per H7 home). It owns the sessions and the
backend processes; `h7` commands are thin clients that talk to it over a local
socket (a Unix socket, or a named pipe on Windows) with newline-delimited
JSON-RPC 2.0. A session therefore outlives the terminal that started it, and
any number of clients can watch the same session at once.

## Build and install

Requires a recent stable Rust (edition 2024; developed with 1.95) and a C++17
compiler, for Luau.

```
cargo build                            # debug build: target/debug/h7
cargo install --path crates/h7 --locked # installs `h7` into ~/.cargo/bin
```

The `claude` backend needs the Claude Code CLI (`claude`) on `PATH`. The
`codex` backend needs the Codex CLI (`codex`, 0.162.0 or newer) on `PATH`,
signed in (`codex login`); `H7_CODEX_BIN` names another executable.
Prebuilt binaries come with releases (see [Releases](#releases)).

## Commands

```
h7 [--idle-secs N] [--no-color] [--ascii] [--theme dark|light] [--session ID] [--backend NAME] [--dev]
h7 run [--backend claude|codex] [--cwd DIR] [--permission-mode MODE] [--reasoning] <PROMPT>
h7 attach [SESSION_ID] [--no-follow] [--reasoning]
h7 send <SESSION_ID> <TEXT> [--reasoning]
h7 ls [--all]
h7 close <SESSION_ID>
h7 approve <SESSION_ID> <APPROVAL_ID> [--deny]
h7 server run|start|status|stop [--close]|restart
h7 server logs [-f]
h7 plugin list [--json] | reload [NAME] [--force] | enable|disable|deny <NAME> | approve <NAME> [--yes]
h7 plugin jobs [NAME] | jobs cancel <ID>
h7 plugin logs <NAME> [-n N] [--follow]
h7 plugin test <DIR> [--filter TEXT] [--yes] | dev <DIR> [--yes] | types <DIR> [--force]
h7 plugin search <QUERY> | install [REGISTRY/]NAME[@VERSION]
h7 plugin update [NAME[@VERSION]] [--force] | remove <NAME> | sync [--force]
h7 profile init|status|clone <URL>|pull|push [-m MESSAGE]
h7 registry add <NAME> <URL> [--path DIR] [--branch B] | remove <NAME> | list | update [NAME]
h7 registry entry <NAME> <SOURCE> <COMMIT> --version V [--path DIR]
h7 config get [key] | set <key> <value> | unset <key>
h7 theme list | dump [NAME]
h7 screensaver [--print] [--rows N] [--hour H] [--no-color] [--braille] [--sessions N] [--seed N]
```

- `h7` without a command opens the interactive UI (see below). It needs a
  terminal: without one it prints a pointer to `h7 run` and exits 2.
- `h7 run` creates a session, prints its events until the turn completes and
  exits 0 (1 if the turn ended in error). It prints `session <id>` to stderr
  first. It starts the server if none is running.
- `h7 attach` replays a session from the start, then follows it live until it
  exits or Ctrl+C. Without an id it picks the most recently created session.
  `--no-follow` exits after the replay.
- `h7 send` sends a follow-up message to a session and prints the reply.
  Sends queue: a message sent while the session is mid-turn waits on the
  server until the turns ahead of it finish, and `send` prints only its own
  turn (exit 1 if that turn ends in error). Ctrl+C interrupts the turn once its
  message has been printed; before that, Ctrl+C stops waiting without
  interrupting anything, and the message stays queued (or its turn runs).

  `run`, `attach` and `send` print what the agent says as it is when their
  output goes to a file or a pipe. On a terminal they write control
  characters as escapes (`\u{1b}`, `\r`), keeping line breaks and tabs, so
  an agent cannot send the terminal escape sequences (a title change, a
  clipboard write).
- `h7 ls` lists sessions: id, backend, state (`suspended` for a session
  that comes back on its next message), working directory. `--all` also
  lists the sessions closed for good, from their files on disk.
- `h7 close` shuts a session's backend down.
- `h7 approve` answers a pending approval (see below): it approves, or denies
  with `--deny`. Exit 0 once the answer is recorded; 1 if the approval is not
  pending (unknown, or already answered) or the session does not exist.
- `h7 server run` runs the server in the foreground (this is what auto-start
  spawns); `start` starts it in the background if needed, `status` reports on
  it, `stop` shuts it down (suspending every session; `--close` closes
  them), `restart` does both.

  A server started automatically (by `run`, `start` or any command that
  needs one) inherits the environment of the client that started it,
  including the `PATH` it uses to find `claude`. Later clients do not change
  it: after changing `PATH` or other settings, `h7 server restart`. Its working
  directory is the H7 home.

  Two servers started at the same moment for the same home, by hand or
  automatically, end as one: the second exits with status 1 and
  `an H7 server is already running`.
- `h7 server logs` prints the last 100 lines of the server's log
  (`logs/server.log` in the H7 home); with `-f` it then keeps printing what
  the server logs, until Ctrl+C. It reads the file, so it works whether or
  not a server is running; it exits 1 if no server has ever run for the home.
- `h7 screensaver` runs Conway's Game of Life full-screen; any key exits.
  `--print` prints a single frame.
- `h7 theme list` lists the built-in themes and the theme files (`*` marks
  the one in use); `h7 theme dump [NAME]` prints every token of a theme as a
  theme file to start from (see Colours).
- `h7 profile init` makes `<home>/profile` a git repository holding
  `config.toml`, `plugins/` and `plugins.lock`; `status` shows where H7 reads
  its shareable files and the profile's git state; `clone <url>` fetches a
  profile on a new machine; `pull` fetches and fast-forwards it and reports
  `plugins.lock` changes; `push` commits every change and pushes it. See
  Profiles.
- `h7 registry add|remove|list|update` manage plugin registries (git
  repositories of plugin index files) and fetch their indexes; `entry` prints
  an index entry for a plugin at a commit, for registry maintainers. See
  Plugin registries.
- `h7 plugin search` searches the cached registry indexes by name and
  description; `install` installs a plugin from a registry; `update` updates
  installed plugins from the cached indexes (`name@version` pins a version);
  `remove` removes a plugin installed from a registry (its data in
  `plugin-data/` stays); `sync` makes `plugins/` match `plugins.lock`.
- `h7 plugin list`, `reload`, `enable`, `disable`, `approve`, `deny`, `jobs`,
  `logs`, `test`, `dev` and `types`: see [Plugins](#plugins).

## The interactive UI

Bare `h7` opens a full-screen terminal UI on the session most recently
created in the current directory that has not exited, or on the one named
with `--session`. With no such session it shows the start screen, centred and
alone: the H7 logo, `h7 v0.1.0 · claude · <model> · ~/dir`, and four keys
(type a message to start, `/` for commands, shift+tab for the permission
mode, F1 for help). Type a message and press Enter, and a session starts in
the current directory with that message as its first prompt. Like every other command, it starts the
server if none is running.

The UI is made for 80x24 and up and scales to a full-screen 213x60. A
terminal smaller than 40 columns by 8 rows shows only `terminal too small`.
H7 draws no header, no status line and no background colour apart from your
messages' band and the tint of diff lines: the transcript reads like a log and
a small stack sits at the bottom. The top bar and the status line are slots
that plugins fill (`h7.ui.header`, `h7.ui.statusline`; see
[Plugin UI](docs/book/src/plugins/ui.md)); empty, they take no rows.

```
 ▌ fix the flaky test in tests/plugin_host.rs

 • The race is in the plugin load. I will run the tests first.

 ● Worked  read 2 files · ran 1×                      ✓ 214 passed  ▸

 ● Run cargo test --workspace                     214 passed · 4.2s  ▸
 ⠋ Edit host.rs                                                    2.0s
     12 − let ready = false;
     12 + let ready = wait_for_load();

 ╭ Permission needed ─────────────────────────────────────────────────────╮
 │  Allow Claude to run ls?                                               │
 │  y allow     n deny     v show full input         keys unlock ▰▰▱▱▱    │
 ╰────────────────────────────────────────────────────────────────────────╯
 ↳ queued · bump the changelog
─ ⠹ Running cargo test ─────────────────────────────────────── 2/3 sessions ─
 › the input, 1 to 8 rows
```

From top to bottom:

- **The top bar**: nothing, unless a plugin fills it (`h7.ui.header`).
- **The transcript** fills the screen above the bottom stack. A short one
  sits at the bottom, against the status rule. Its text wraps at 120 columns
  at most, and there is one blank row between two items.
- **The approval card** (only while a request waits), **the popup** (slash
  commands, argument and `@file` completion) or **an inline picker**
  (`/permissions`, `/model`, a plugin's `h7.ui.pick`), which takes over the
  area just above the input while it is open.
- **Queued preview**: up to two rows of the messages you sent that still wait
  behind the running turn (`↳ queued · text`, then `+N more`).
- **The status rule**: one row, always there. It carries the working
  indicator while a turn runs (a spinner and what the agent is doing; no
  time and no cost, here or anywhere),
  `↓ N lines below` when you scrolled up, `history › query` during a history
  search, and `n/m sessions` at the right. A message (a failed request, the
  `y/n` of `/close`, `ctrl+c again to quit`) takes the right side for a few seconds.
- **The input**: 1 to 8 rows, `›` in the accent colour, with a placeholder
  that says what Enter will do. While the session's permission mode is
  bypass, a bold red `bypass` tag sits at the right of its first row, always,
  whatever plugins draw.
- **The status line**: nothing, unless a plugin fills it
  (`h7.ui.statusline`). The session's state, model and mode, and the keys,
  are live values a plugin can show there.

Your messages are a full-width band with `▌` in the user colour; the agent's
text has an accent `•` and is rendered as markdown (headings, lists, quotes,
tables, code blocks, bold, italic, inline code, links).

Tool calls are a tree that folds itself. Each call is one row, `● Verb
subject` with its result at the right (`2 lines`, `3 hits`, `+2 −1`,
`604 passed`); the dot is in the user colour for reads and searches, the
accent for edits, green for runs and red for a failure. A running call is
open: a spinner, its elapsed time, and the last lines of its output under
`⎿`. When the next call starts, a finished one closes to its row (`▸`). When
the agent writes again, the batch of calls folds into one line,
`● Worked  read 2 files · searched 1× · edited bottom.rs · ran 1×  +2 −1
✓ 604 passed  ▸`. A failure stays open, showing the error, until a later run
of the same command passes; its batch then folds and says `✗ 1 failed, fixed
below`. A click on any row of a call or of a `Worked` line opens or closes
it (so does Enter in browse mode); `ctrl+o` opens everything, and pressing it
again goes back to the automatic folding. Diffs are a tinted block: each
changed line on a faint green or red background, a dim line number, the sign
in the add or delete colour and the code in normal text.

The folding is set in `config.toml` (defaults shown):

```toml
[tools]
close = "next"            # when a finished call closes: "next" | "reply" | "never"
fold_batches = true       # fold a finished batch into one `Worked` line
keep_failures_open = true # a failure stays open until a rerun passes
keep_edits_open = false   # edits stay open, showing their diff
live_lines = 3            # lines of live output under a running call

[reasoning]
show = "fold"             # the agent's reasoning: "fold" | "full" | "hide"
```

Live tool output and reasoning are described in
[Live output and reasoning](#live-output-and-reasoning).

The mouse is captured (for the wheel and clicks), so selecting text with the
mouse takes Shift in most terminals (Option on macOS Terminal and iTerm2).

### Glyphs

Every glyph is one cell wide and has an ASCII form. The UI uses the ASCII set
only with `--ascii` or `H7_ASCII=1`, and with `TERM=linux` (the Linux
virtual console). Windows 10 and later draw the Unicode set in both the
console host and Windows Terminal, whatever the code page. A test draws
every state in ASCII mode and checks that every cell is a printable ASCII
character.

| Meaning | Unicode | ASCII |
|---|---|---|
| prompt, list selection | `›` | `>` |
| your message (on each row of its band) | `▌` | `\|` |
| assistant | `•` | `*` |
| a tool call, a `Worked` line | `●` | `*` |
| closed, open | `▸` `▾` | `>` `v` |
| under an open call | `⎿` | `` ` `` |
| thinking | `∴` | `~` |
| plugin item | `◇` | `o` |
| child row | `╰` | `` ` `` |
| spinner | `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏` | `\|/-\` |
| spinner under reduced motion | `◌` | `o` |
| done, allowed | `✓` | `+` |
| failed, denied, error | `✗` | `x` |
| interrupted | `■` | `#` |
| needs you | `?` | `?` |
| warning | `!` | `!` |
| notice, separator | `·` | `-`, `\|` |
| context added | `+` | `+` |
| relayed message | `↪` | `>` |
| waits on (switcher) | `→` | `->` |
| unread messages (switcher) | `✉` | `@` |
| queued | `↳` | `>` |
| state dots (running, starting, off) | `●` `◌` `○` | `*` `.` `o` |
| diff added, removed | `+` `−` | `+` `-` |
| diff gap, folded | `⋮` `⋯` | `:` `...` |
| scroll, move | `↑` `↓` `↑↓` | `^` `v` `up/down` |
| frames | `╭ ╮ ╰ ╯ ─ │` | `+ + + + - \|` |
| guard bar | `▰ ▱` | `# .` |
| input cursor | `▍` | `_` |

In the ASCII set a text that is cut ends in `...` (three cells) instead of `…`. Without `--ascii`
the UI never shows an emoji.

### Colours

The UI draws on your terminal's own background and sets text colours; the
only backgrounds are your messages' band (`bg.user`) and the faint tint of
diff lines (`diff.add_bg`, `diff.del_bg`). Colours come in a dark and a light
variant, chosen by
`--theme dark|light`, else `H7_THEME`, else `COLORFGBG` (light when it ends in
`7` or `15`), else dark. Every text colour keeps a contrast of at least 4.6:1
against both a dark (`#0f1117`, `#1e1e1e`) and a light (`#ffffff`, `#f5f5f5`)
background. The accent follows the hour of the day. H7 does not query the
terminal for its background. With `--no-color` or `NO_COLOR` nothing is
coloured: the selection still shows as `›`, your messages still have their
bar, and bold and underline stay.

Themes are TOML files, `$H7_HOME/themes/<name>.toml`, picked by
`theme = "<name>"` at the top of `config.toml`; the built-in `ember` is the
default. A file sets any token by name (`fg.user = "#f4f6ff"`, `bg.user`,
`diff.add_bg`, the six `swatch.N`...): keys at the top apply to both
variants, a `[dark]` or `[light]` table to one. What it leaves out comes from
`extends` (another theme file or a built-in, `ember` by default). Values are
`#rrggbb` or `#rgb`; `fg.text` and `fg.accent` may be `"auto"` (the
terminal's text colour, the accent of the hour). The UI reloads a theme file
or `config.toml` when it changes; a file with a mistake is refused whole, the
colours stay as they were and the status rule says why. `h7 theme dump`
prints every token, ready to edit.

Flags:

| Flag | Meaning |
|---|---|
| `--idle-secs N` | seconds without input before the screensaver shows (default 300; 0 disables it) |
| `--no-color` | no colours; also when `NO_COLOR` is set |
| `--ascii` | ASCII glyphs only; also when `H7_ASCII` is set |
| `--theme dark\|light` | the colour variant; also `H7_THEME` |
| `--session ID` | attach to this session instead of the most recent one for the current directory |
| `--backend NAME` | the backend new sessions run on (default `claude`) |
| `--dev` | restart the UI when its binary is rebuilt, on the same session (also `H7_DEV=1`) |

Environment variables: `H7_ASCII=1` (as `--ascii`), `H7_THEME=dark|light`
(as `--theme`), `COLORFGBG` (read for the theme, as above),
`H7_REDUCED_MOTION=1` (a still `◌` instead of the spinner, no shimmer),
`COLORTERM=truecolor` (the working text shimmers; otherwise it is plain bold),
`H7_BELL=1` (ring the terminal bell when a turn ends or an approval is asked
while the terminal is not focused) and `NO_COLOR`. A value of `0` or an empty
one counts as unset.

Keys, all spelled lower case with `+` between modifiers. The defaults are
few; everything else is a command, or a key you bind yourself (below):

| Key | What it does |
|---|---|
| enter | send the input (starts a session if there is none; queues while a turn runs) |
| shift+enter, alt+enter | new line in the input |
| esc | close the popup; leave browse; interrupt the running turn; else clear the input |
| ctrl+c | interrupt the running turn; when idle, press twice within 2 s to quit |
| tab | complete a `/command`, its argument, or an `@file` |
| shift+tab | switch to the next permission mode, skipping bypass (only `/permissions` switches to it) |
| up, down | input history (or the row above or below in a multi-line input; the popup's selection) |
| pageup, pagedown, mouse wheel | scroll the transcript; end goes back to the bottom |
| ctrl+o | open every tool call and `Worked` line; again, back to the automatic folding |
| mouse click | open or close the tool call or `Worked` line clicked |
| f1 | help: the keys in use and the commands, on screen |

Commands built into H7. No plugin can register `/help`, `/model`,
`/permissions` or `/retry`; a plugin command named like one of the others is
hidden behind it in the window.

| Command | What it does |
|---|---|
| `/help` | the keys in use and every command |
| `/sessions` | the session switcher |
| `/new` | a new session in the current directory |
| `/close` | close this session (asks `y/n`) |
| `/panels` | focus the next plugin panel; esc returns to the input |
| `/jobs` | the plugins' durable jobs with state, plugin and age; enter shows one, `c` cancels it after `y/n` |
| `/plugins` | manage plugins: the Installed tab (state, version, update available; enter for details, `a` approve, `e`/`d` enable/disable, `u` update, `r` remove) and the Browse tab (the registries' plugins; `/` filters, `i` installs); `R` fetches the registries; tab switches |
| `/model [name]` | switch the model; without a name, an inline list |
| `/permissions [mode]` | switch the permission mode; without a mode, an inline list |
| `/retry` | send the session's last failed message again (see [Resume](#resume)) |
| `/tell`, `/inbox`, `/tunnel` | AgentTunnel (see [AgentTunnel](#agenttunnel)) |

Themes: the built-in theme is `ember`; theme files and `theme = "<name>"`
are described under Colours below, and the `themes` plugin adds six themes
and a `/theme` picker.

**Binding keys.** A `[keys]` table in `config.toml` maps keys to actions, and
`"none"` frees a default (F1 or Ctrl+O; the other keys above are fixed).
`emacs = true` binds the text-editing keys at once: ctrl+a, ctrl+e (line
start, end), ctrl+u, ctrl+k (delete to the start, to the end), alt+b, alt+f,
ctrl+left, ctrl+right (by word) and alt+backspace (delete a word back).
Changes apply at once in every open UI; a mistake is named in the status rule
and that entry is ignored. F1 lists exactly the keys in use.

```toml
[keys]
emacs = true
"ctrl+n" = "new_session"
"ctrl+s" = "sessions"
"alt+up" = "prev_session"
"alt+down" = "next_session"
"f1" = "none"
```

The actions: `help`, `expand_all`, `new_session`, `sessions`,
`close_session`, `prev_session`, `next_session`, `quit` (when the input is
empty), `newline`, `history_search` (search the input history; again for
older matches, enter puts the match in the input, esc restores the draft),
`line_start`, `line_end`, `kill_to_start`, `kill_to_end`, `kill_word_back`,
`word_left`, `word_right`, `bottom` (back to the bottom, following again),
`browse` (up and down pick a call, a `Worked` line or another item that
opens, enter or space opens or closes it, esc or typing leaves),
`prev_prompt`, `next_prompt` (your previous, next prompt) and
`focus_panels`. While an approval waits, keys bound to `sessions`,
`focus_panels` and `newline` still work. A plugin's `h7.key` binding gets a
key only if `[keys]` and the defaults leave it free.

In the session switcher: up/down or `k`/`j` move the selection, enter
switches to the selected session, `/` filters by id, directory or model, `n`
starts a new session, `x` closes the selected one, esc goes back (it clears a
filter first). Pasted text goes into the input; a paste of more than 5 lines
or 1000 characters shows as one token, `[paste 1 · 120 lines]`, that Backspace
deletes whole and that is sent in full.

A line is an H7 command only when its first word is a command H7 knows (one
of those above, or a command a plugin added; see Plugins below), and only when
you typed its full name. Tab completes a name, and Enter on a half-typed name
sends the line as a message. Anything else, such as `/usr/bin is missing` or
an agent's own `/compact`, is sent to the agent unchanged. When nothing matches what you typed after the
slash, the popup says `enter sends this as a message`. Typing `@` and part of
a path in a message completes a file under the session's directory (plugins
may add other `@` completions).

Quitting the UI leaves its sessions running on the server; `h7`, `h7 attach`
or another `h7` in a second terminal picks them up again. Two UIs on the same
session show the same transcript.

A transcript in the UI keeps at most 10 000 items (messages, tool calls,
notices). When a session grows past that, the UI drops the oldest 1 000 and
a line at the top says how many have been dropped so far. The server's own
record of the session is not cut: `h7 attach <id>` still replays all of it.

If the server stops while the UI is open and does not come back within 10
seconds (see [Resume](#resume)), the transcript stays on screen with `server
connection closed — press any key to quit`.

### Idle screensaver

After `--idle-secs` seconds without a key, a mouse event or a paste, the UI
shows Conway's Game of Life (the one `h7 screensaver` runs) over the whole
screen, in braille dots in the theme's accent at reduced intensity, with one
caption in the middle: `h7 · 3 sessions · 1 running · 1 waiting · any key`,
counting the sessions, those whose agent is at work and those waiting for an
approval (the last two only when not zero). The count stays live: the UI asks
the server for the session list every few seconds while the screensaver
shows. Any key, mouse movement, paste or the terminal regaining focus brings
the UI back as it was; the key that does so is not typed into the input. Sessions keep running meanwhile. The
screensaver does not start while an approval of the session on screen is
waiting for an answer.

### Queueing

A session works on one message at a time. Every message sent to it, from the
UI or with `h7 send`, gets a turn number and is answered in that order: one
sent while a turn is running waits on the server until the turns ahead of it
have ended. So Enter in the UI never has to wait for the agent to finish,
and several clients can send to one session without their messages mixing.

- The session counts as `running` until the queue is empty.
- Esc or Ctrl+C in the UI (and Ctrl+C in `h7 send`) interrupts the turn in
  progress only; queued messages stay queued and run next.
- If the session exits, the turn in progress and every queued one end in
  error with `session exited`; queued messages never reach the backend.
- The status rule's `· N queued` is the count from the last session list the
  UI fetched: at start, when the switcher opens, after a session is created
  or closed, and whenever a session's state changes. A message queued behind
  a turn that is already running changes no state, so the count can be
  behind until that turn ends.

### Approvals

A backend can ask permission before it acts. The request reaches every client
attached to the session; `run`, `attach` and `send` print it as
`[approval <id>] <tool> <input as JSON>`, for example
`[approval a1] shell {"command":"echo hi"}`. Any client can answer it with
`h7 approve <session> <id> [--deny]`. The first answer wins: the server
records it as `[approved <id>]` or `[denied <id>]`, which every client sees
exactly once, passes it to the backend, and refuses later answers. Interrupting
the turn, or the session exiting, denies every approval still pending. `ls`
does not show pending approvals yet; `session.list` reports how many each
session has (`pending_approvals`).

In the interactive UI a pending approval of the session on screen shows as a
card above the input (`Permission needed`, then `Allow Claude to run ls?` and
the keys `y allow   n deny   v show full input`, with a bar showing how long
until the keys work): `y` allows, `n` or Esc denies, `v` shows or hides the
request's whole input, pretty-printed. Enter never allows, so a message being
typed when the card appears cannot answer it; for the same reason `y`, `n`,
Esc and `v` do nothing until one second has passed without typing since a
request appeared (or the next one replaced it), and letters typed meanwhile go
into the input, so a `y` in the middle of a word never answers. Other typing
and pastes go on into the input while the card is up (Enter does not send
meanwhile); PageUp/PageDown, and keys bound to `sessions`, still work. While one waits the
status rule says `waiting for you`. An approval answered
elsewhere (another UI, `h7 approve`) clears the card in every UI.

With the Claude Code backend, every permission prompt the CLI would show in a
terminal becomes an approval, for example
`[approval <id>] Write {"content":"hi","file_path":".../probe.txt"}`: by
default (no `--permission-mode`) Claude Code asks before editing files or
running commands, and reads in the working directory need no answer. The turn
waits until someone answers; a denial is passed to Claude as "denied by user".
`--permission-mode` changes what Claude Code asks about (`acceptEdits`,
`plan`, ...); `bypassPermissions` and `dontAsk` never ask, so no approval
appears in those modes. In the terminal UI, `/permissions` with no argument
opens a list of the backend's modes (Claude: `default`, `acceptEdits`, `plan`,
`auto`, `bypassPermissions`) and Enter switches at once, with no confirmation,
also for `bypassPermissions`. `/permissions <mode>` switches without the list,
and Shift+Tab switches to the next mode in the backend's order, skipping
bypass: only the list or `/permissions <mode>` switch to it. `/model` with
no argument opens the same inline list with the backend's models. While the
mode is bypass the input row always shows a red `bypass` tag. Codex sessions
switch between `default`, `read-only` and `full-access`; when a backend gives
no modes, the UI says `cannot switch permissions`.

When the agent asks you something (Claude Code's `AskUserQuestion`), the UI
opens an inline picker over the input instead of the card: the question, its
options and `Other…` for a typed answer. Up and Down choose, Enter picks
(Space ticks in a question that takes several answers), Esc dismisses it.
The answer goes back to the agent as the tool's result.

If the server stops while `run`, `attach` or `send` is following a session,
the command exits with status 1 and reports `server connection closed`.


## Permissions

The user chooses permission modes; plugins and other sessions never widen
them.

- **Modes.** Claude: `default`, `acceptEdits`, `plan`, `auto`,
  `bypassPermissions`. Codex: `default`,
  `read-only`, `full-access` (see [Codex backend](#codex-backend)). Pick one
  with `--permission-mode`, `/permissions`, or Shift+Tab (which skips
  bypass).
- **Asking modes.** H7 counts a mode as asking when the agent asks before it
  edits a file or runs a command: Claude `default` and `plan`, Codex
  `read-only` and `plan`. Claude's `auto` decides for itself, so it does not
  count.
- **Plugins pick only asking modes.** `h7.sessions.create` and
  `ctx.set_mode` refuse any other mode with `permission_denied`, unless you
  grant it to that plugin by hand in `config.toml`:

  ```toml
  [plugins.review]
  allow_modes = ["bypassPermissions"]
  ```

  The grant is for that plugin only. `bypassPermissions` and Codex's
  `full-access` count for each other. A session started under the grant says
  `review started a session in bypass (granted in config.toml)` and shows
  the red `bypass` tag. No plugin can declare `allow_modes` as a setting, and
  `h7 config set` refuses it. In these modes the agent acts without asking
  anyone: grant one only to a plugin whose code you have read.
- **Held messages.** A message from a plugin or another session that would
  start a turn in a session whose mode does not ask is checked when it is
  about to run (not when it was sent), with the mode of that moment. It runs
  without asking when:
  - a plugin sends it, and that plugin created the session and you set the
    mode, or you granted the plugin that mode in `allow_modes`;
  - another session sends it, and both sessions were made by the same
    plugin that would pass the rule above, or you set
    `[tunnel] trust_unasked = true`.

  Otherwise it is **held**: the session asks you with an approval (`h7-msg-<n>`,
  tool `h7.message`, kind `tunnel`) showing who sent it and the mode. Allow it
  and the turn runs; deny it (or leave it 24 hours, or close the session) and
  the turn ends in error and the sender sees `refused`. Plugin hooks can deny
  such an approval but never allow it. Your own messages are never held, and
  neither are inbox deliveries. A send never fails because of the mode: a
  review loop keeps working after you switch its fix session to `auto`.

## Resume

Sessions survive a server restart. Details: [Resume](docs/book/src/resume.md)
in the book.

- `h7 server stop` and `h7 server restart` **suspend** every session instead
  of closing it: the server writes `sessions/<id>.snapshot.json` (the agent's
  own conversation id, the queue, the mode and model, the tunnel state) next
  to the session's log. A crash keeps the last snapshot.
- The next server lists them again; `h7 ls` shows them as `suspended`. A
  suspended session respawns on the first thing that needs its agent (a
  message, a model or mode switch): Claude with `--resume <id>`, Codex with
  `thread/resume`.
- `[sessions] resume` in `config.toml` decides what happens at start:
  `"lazy"` (default) respawns only sessions with messages queued (not tunnel messages waiting), `"eager"`
  respawns all, `"off"` respawns none until a message arrives.
- A turn the stop cut short is never run again on its own (it may have half
  applied an edit): it ends in error with `interrupted: the H7 server
  stopped`, and a notice says `/retry runs it again`. `/retry` (built in)
  sends the text of the session's last failed turn again.
- If the agent no longer has the conversation (or never had one), the session
  starts fresh, with a warning and a recap of the last messages attached to
  the next one. H7's own transcript is always kept.
- `h7 server stop --close` closes the sessions for good; `h7 ls --all` lists
  those too, from their files.
- Codex threads are persistent so they can be resumed;
  `[backends.codex] ephemeral = true` makes them ephemeral again (and not
  resumable).

In the UI, the switcher shows a suspended session as `⏸ suspended`; opening
one respawns it at once (the status rule says `resuming` until it is back).
The transcript marks `server stopped` and `resumed`, or `resumed without the
agent's memory (recap attached)` in the warning colour. A window open across
`h7 server restart` tries to reconnect for 10 seconds (`reconnecting`) and
carries on where it was.

## AgentTunnel

AgentTunnel moves messages between sessions, plugins and you. It is part of
the core and works with no plugin loaded. Details:
[AgentTunnel](docs/book/src/tunnel.md) in the book.

**Addresses.** `session:<id>` (agents may give a bare id), `@<role>` (the one
live session of your project whose `role` label is that), `plugin:<name>`,
`box:<scope>/<mailbox>/<to>` (a mailbox) and `user`.

**Agent tools.** Every Claude and Codex session gets six tools through the
bridge (Claude sees them as `mcp__h7__h7_send` and so on). The names `h7_*`
are reserved: no plugin tool may take one.

| Tool | What it does |
|---|---|
| `h7_sessions` | lists the sessions of your project and those a plugin started on your behalf (label `origin` = your id, e.g. dispatch's fixer), each marked `same_project`; `all_projects` for every one: id, role, backend, model, state, title |
| `h7_send` | sends a message: `to`, `body`, `subject`, `reply_to`, `deliver` (`turn` or `inbox`), `on_done` (`inbox`, `wake` or `none`), `data` |
| `h7_ask` | sends and waits for the answer, which comes back as the tool's result (`timeout_s` 10 to 1800, default 600) |
| `h7_reply` | answers a message by `id` |
| `h7_wait` | waits until a session is `idle` or `exited` (`timeout_s` 1 to 1800, default 300) |
| `h7_inbox` | reads the stored messages (`peek` to leave them unread, `limit` up to 50) |

Each session is told at start that it runs inside H7, its id and role, and how
to use these tools.

**Delivery.** A turn message into an idle session starts a turn. Into a busy
one it waits for the turn to end: then, if you have a message queued, yours
runs first with the waiting messages attached as context; otherwise they run
together as one turn. An inbox message never starts a turn; the session gets
a notice and, at its next turn, a line saying it has unread messages. With
`on_done = "inbox"` (the default) the sender hears when the turn that took its
message ends; `wake` delivers that as a turn.

**Asks are always answered.** The agent answers with `h7_reply`; if it does
not, H7 replies for it when the turn ends, with the turn's final text; if the
asker gives up (timeout, interrupt, exit), the ask expires and a late reply
goes to its inbox. An ask that would wait in a cycle (A asks B while B waits
on A) is refused at once with `deadlock`.

**Limits.** A chain of messages that start turns stops after 4 hops (your
message resets it). Per session: 20 sends per turn and 6 open asks; per
plugin: 60 sends a minute; per server: 600 messages a minute. A body is at
most 32 KiB, `data` 16 KiB, a subject 120 characters, an inbox 200 messages.

**Approvals.** Tunnel tools ask for approval like any tool (kind `tunnel`),
read-only ones included, since they show other sessions' messages. To be asked
less, list the classes H7 may approve itself in `config.toml` (only you can
write this):

```toml
[tunnel]
auto_approve = ["read", "send"]   # read: h7_sessions, h7_inbox, h7_wait; send: h7_send, h7_ask, h7_reply
trust_unasked = false             # true: sessions may start turns in each other in modes that do not ask
```

What a message makes the target do still goes through the target's own
approvals, or the held-message rule above.

**In the UI.** Incoming and outgoing messages show in the transcript with who,
the kind (`tell`, `ask`, `reply`) and, for outgoing ones, their status
(`delivered`, `read`, `answered`, `held`, `refused`, `expired`). While a
session waits in an ask, the status rule says `waiting on <peer>`. The
switcher shows unread messages (`✉2`) and who a session waits on.

| Command | What it does |
|---|---|
| `/tell <session\|@role> <text>` | sends a message from you (a prefix of a session id works) |
| `/inbox` | lists this session's messages; Enter opens the sender |
| `/tunnel` | an overlay of the recent messages across sessions: who to whom, kind, status |
| `/tunnel accept open\|ask\|closed` | this session's policy: `open` (default), `ask` (every incoming turn message needs your approval), `closed` (only replies to its own asks) |

Plugins use the tunnel through `h7.tunnel` (send, ask, reply, on, recv,
inbox, watch, policy; see [AgentTunnel for plugins](docs/book/src/plugins/tunnel.md));
windows through the `tunnel.*` methods.

## Live output and reasoning

A running tool shows the last lines of its output under its row, and the
agent's reasoning shows as a dim `∴ thinking…` row with its newest line,
folding to `∴ thought for 12s ▸` when it ends. Details:
[Live tool output and reasoning](docs/book/src/live.md) in the book.

- Live output and partial text travel on a live channel to windows that ask
  for it (`live_events`). They are never written to the session's log and
  never replayed; the final tool result and the whole reasoning block are
  recorded as usual. A window that attaches mid-tool gets the last 4 KiB.
- Codex streams command output, file-change output and reasoning (or its
  summary). Claude Code streams its reasoning and text (H7 runs it with
  `--include-partial-messages`) but sends a tool's output only when the tool
  ends, so a Claude tool row shows the elapsed time until then.
- `config.toml`:

  ```toml
  [tools]
  live_lines = 3      # lines of live output under a running call (at most 50)

  [reasoning]
  show = "fold"       # "fold" | "full" | "hide"
  ```

- `h7 run`, `h7 attach` and `h7 send` print the recorded reasoning, dimmed
  behind `∴`, only with `--reasoning`.
- Plugins see the recorded reasoning with `h7.on("reasoning", fn)`; live
  events do not reach plugins.

## Plugins

H7 ships no plugins and installs none: a fresh home has no `plugins/`
directory. A plugin arrives only through `h7 plugin install <name>` (after
`h7 registry update` has fetched the index), `h7 plugin sync` for one your
profile's `plugins.lock` lists, or a folder you put in `<home>/plugins/`
yourself. A plugin is Luau code that runs inside the server: install only
plugins you trust.

A plugin lives in `<home>/plugins/<name>/init.luau`, with an optional
`plugin.toml` that declares its permissions. The name is 1 to 32 characters
of `a-z`, `0-9`, `_` and `-`, starting with a letter or digit. Each plugin has
its own thread and its own sandboxed Luau state. A plugin that asks for
permissions does not run until you approve exactly that list (an approval card
in the UI, `a` in `/plugins`, or `h7 plugin approve <name>`); any change asks again. Approvals
stay on the machine: they never travel with a profile.

The full guide and reference are in the book:
[Plugins](docs/book/src/plugins/index.md),
[Writing a plugin](docs/book/src/plugins/writing.md),
[plugin.toml and permissions](docs/book/src/plugins/manifest.md),
[API reference](docs/book/src/plugins/api.md),
[Plugin UI](docs/book/src/plugins/ui.md),
[Programs, files, network and desktop](docs/book/src/plugins/system.md),
[Input hooks](docs/book/src/plugins/input.md),
[Libraries, calls and events](docs/book/src/plugins/peers.md),
[Long work: tasks, reloads and jobs](docs/book/src/plugins/jobs.md),
[AgentTunnel for plugins](docs/book/src/plugins/tunnel.md) and
[Developing and testing](docs/book/src/plugins/dev.md).

### The API at a glance

`[plugin] api = 2` in `plugin.toml` opts in to the v2 grants (`net`,
`notify`, `clipboard`, `plugins`, `[dependencies]`); `h7.has(name)` tells
whether this H7 has a feature.

| Area | Calls | Grant |
|---|---|---|
| Events | `h7.on(type, fn)` sees, changes or drops events before they are recorded; `usage` events say how full the context is | none |
| Commands and keys | `h7.command(name, fn)`, declared arguments with completion, `h7.key` | none |
| Agent tools | `h7.tool(spec, fn)`: the agent calls it as `mcp__h7__<name>` (Claude) or `h7.<name>` (Codex) | none |
| Input | `h7.mention(name, spec)` for `@` completions that expand when sent, `h7.input.on_submit(fn)` to rewrite or stop what you send | none |
| UI | panels, toasts, `h7.ui.header`, `h7.ui.statusline`, `h7.ui.pick` (with typed input), `h7.ui.prompt`, custom transcript items | none |
| Settings | `h7.setting`, `h7.settings.get`; values in `[plugins.<name>]` of `config.toml` | none |
| Timers, tasks, jobs | `h7.after`, `h7.every`, `h7.task.spawn` (named tasks), `h7.job` (durable jobs that survive a reload and a restart) | none |
| Sessions | `h7.sessions.list/get/history/wait`, `h7.on("session_created")`; `create` (optionally on a given model), `send/interrupt/close/label` | `sessions = "read"` / `"drive"` |
| AgentTunnel | `h7.tunnel.send/ask/reply/on/recv/inbox/thread/watch/policy`, and `h7.mailbox` on top of it | `sessions` for session inboxes and traffic |
| Memory | `h7.memory.*` in the `global`, `project` and `session` scopes | `memory = [scopes]` |
| Files | `h7.fs.read/write/list/exists`, `h7.fs.watch` | `fs = { read, write }` |
| Programs | `h7.exec` (run and wait), `h7.process.spawn` (streamed output, stdin, kill) | `exec = [programs]` |
| Network | `h7.http.request`, https only, to the hosts listed | `net = [hosts]` |
| Desktop | `h7.os.notify`, `h7.os.clipboard.get/set` | `notify`, `clipboard` |
| Other plugins | `h7.export` and `h7.plugins.call`, `h7.emit` and `h7.on("<plugin>:<event>")`, libraries with `require("@lib")` | `plugins = [names]`, `[dependencies]` |
| Text | `h7.text.html_to_text`: a page as light Markdown, natively and offline | none |
| Facts | `h7.version`, `h7.platform`, `h7.home` (`{home}` in `fs` grants), `h7.api_version` | none |

**Budgets and faults.** A hook has 100 ms per event, a command 10 s and a
tool 60 s by default. A hook that raises or overruns passes the event on
unchanged and counts a fault; after 5 faults the plugin is `failed` until
`h7 plugin reload`. Whatever a plugin does, the server never waits for it
longer than its budget. `H7_DISABLE_PLUGINS=1` in the server's environment
starts it with no plugin loaded: the way out if one misbehaves.

**Tool approvals.** Every plugin tool call asks for approval (kind `plugin`).
With Claude Code its own permission prompt is the approval; for Codex, which
may call an MCP tool without asking, H7 asks itself (`h7-tool-<n>`) in every
mode. A plugin tool runs only for a session's own agent: each session's
bridge gets a random token, and the server knows the session of a call by
that token alone.

**Reloads.** `h7 plugin reload [name]` starts a plugin again from its files,
and a changed file reloads it on its own. A plugin with running tasks (or a
command or tool call in flight) is not reloaded: `h7 plugin reload` lists them
and exits 1 unless `--force`, which cancels them (each is named in a warning
in the sessions it sent to), and a changed file waits for them, at most 10
minutes (`h7 plugin list` shows `reload pending`). Durable jobs do not hold up
a reload: they resume from their last checkpoint. They run at least once, not
exactly once. `h7 plugin jobs [name]` lists them; `h7 plugin jobs cancel <id>`
asks one to end; in the window, `/jobs` does both.

**Writing plugins.** `h7 plugin dev <dir>` loads a plugin from a folder until
Ctrl+C, reloads it on every save and prints its log. `h7 plugin test <dir>`
runs its `tests/*.luau` against a throwaway server with the fake backend
(`--filter`, `--yes`). `h7 plugin logs <name> [-n N] [--follow]` shows a
plugin's log. `h7 plugin types <dir>` writes `h7.d.luau`, the Luau types of
the API, for your editor.

## First-party plugins

Optional installs, kept in [`h7-plugins/plugins-source/`](h7-plugins/plugins-source/).
Each works the same for Claude and Codex. Run `h7 registry update` once, then
`h7 plugin install <name>`; each plugin's README says what it does and what it
asks for.

| Plugin | What it does | Commands and tools |
|---|---|---|
| [`clip`](h7-plugins/plugins-source/clip/README.md) | Copies the last answer, one of its code blocks or the last tool output to the clipboard | `/copy` |
| [`dispatch`](h7-plugins/plugins-source/dispatch/README.md) | An issue in, a reviewed PR out: a fixer and a reviewer in a fresh worktree, numbered `D1`, `D2`, ..., cleaned up after | `/dispatch` |
| [`fanout`](h7-plugins/plugins-source/fanout/README.md) | Gives one task to N sessions, each in its own worktree, then lets you compare and keep one (needs `worktree`) | `/fanout` |
| [`fetch`](h7-plugins/plugins-source/fetch/README.md) | Readable text from web pages on the hosts you approve | `/fetch`, tool `web_fetch` |
| [`gh`](h7-plugins/plugins-source/gh/README.md) | The branch's pull request: CI in the status line, a toast when it finishes, failed logs to the agent | `/pr`, `/pr fix`, tool `pr_status` |
| [`git`](h7-plugins/plugins-source/git/README.md) | Branch and changes in the status line, the diff, and commits with an agent-written message | `/diff`, `/commit`, tool `git_status` |
| [`handoff`](h7-plugins/plugins-source/handoff/README.md) | Carries a long session into a fresh one through a handoff summary | `/handoff` |
| [`memory`](h7-plugins/plugins-source/memory/README.md) | Project notes and decisions kept by H7 and given to every session | `/remember`, `/notes`, `/forget`, tools `note_add`, `note_search` |
| [`notify`](h7-plugins/plugins-source/notify/README.md) | A desktop notification when a long turn ends, an approval waits or a session fails | `/notify` |
| [`review`](h7-plugins/plugins-source/review/README.md) | A second session reviews your change; `--loop` hands the findings back until it approves | `/review` |
| [`rules`](h7-plugins/plugins-source/rules/README.md) | One set of project rules for every session, from `.h7/rules.md` and your own | `/rules` |
| [`snippets`](h7-plugins/plugins-source/snippets/README.md) | Prompt templates with variables | `/s <name>` |
| [`tests`](h7-plugins/plugins-source/tests/README.md) | Runs the project's tests beside the agent and hands it the failures | `/test`, `/test fix`, tool `run_tests` |
| [`themes`](h7-plugins/plugins-source/themes/README.md) | Six themes for the UI and a live picker | `/theme` |
| [`todo`](h7-plugins/plugins-source/todo/README.md) | The agent's plan as a live sidebar list | `/todo`, tools `todo_write`, `todo_read` |
| [`usage`](h7-plugins/plugins-source/usage/README.md) | Context and spend meter in the status line, with daily and per-project totals | `/usage` |
| [`worktree`](h7-plugins/plugins-source/worktree/README.md) | One git worktree and branch per session | `/wt new\|list\|switch\|merge\|rm\|clean` |

## Profiles

A profile is the shareable part of the H7 home, kept as a git repository so
the same setup follows you from machine to machine.

| Shareable (in the profile) | Machine-only (never shared) |
|---|---|
| `config.toml`, `plugins/`, `plugins.lock`, `registries.toml` | `plugins.json` (approvals and the disabled set), `sessions/`, `logs/`, `memory/`, `plugin-data/`, `cache/`, `server.lock`, `install.lock` |

The rule is all or nothing: when `<home>/profile` is a directory, H7 reads
every shareable file from it and ignores the copies directly under the home
(`h7 profile status` names them). Without a profile folder, H7 reads them from
the home as before.

- `h7 profile init` creates the folder as a git repository and moves the
  shareable files that exist under the home into it. Machine-only files never
  move. It stages nothing and commits nothing: add a remote
  (`git -C <home>/profile remote add origin <url>`) and run `h7 profile push`.
- On a new machine: `h7 profile clone <url>`, then `h7 plugin sync` to install
  what `plugins.lock` lists, then approve each plugin (in the UI, or with
  `h7 plugin approve <name>`).
- **Approvals never travel.** `plugins.json` stays outside the profile (its
  `.gitignore` also lists it), so every plugin asks for its permissions again
  on every machine. Nothing is ever approved because a profile says so.
- `h7 profile push` commits everything in the profile (`git add -A`) and
  pushes it. Installed plugin code is not committed: a block in the profile's
  `.gitignore`, between `# >>> h7` and `# <<< h7`, lists the folders h7
  installed and is rewritten with every `plugins.lock` change; the lock
  travels instead and `h7 plugin sync` fetches and verifies on each machine.
  Your own plugins (no lock entry) are committed. `push` refuses while a folder
  h7 installed but the lock no longer lists would be committed: run
  `h7 plugin sync` first.
- `h7 profile pull` reports what changed in `plugins.lock` and installs
  nothing; run `h7 plugin sync` to match it, and `h7 plugin reload` for
  changed plugins.
- Git is the system `git` (`$H7_GIT` names another program). H7 links no git
  library and never stores credentials: clone, pull and push run git on your
  terminal, so your credential helper or SSH key does the authentication.
- The server reads the location of the shareable files once, at start. After
  `init` or `clone`, run `h7 server restart` (H7 says so when a server is
  running).

## Plugin registries

A registry is a git URL with an optional folder and branch, holding index
files: one `plugins/<name>.toml` per plugin, each version pinned to a commit of
the plugin's own repository and a SHA-256 checksum of its files. The index
format is described in [`h7-plugins/README.md`](h7-plugins/README.md).

- The default registry is the `h7-plugins/` folder of `hkfe/h7`, fetched from
  the repository's default branch. H7 ships no plugins, and the default
  registry installs nothing unless you run `h7 plugin install`. It lists the
  first-party plugins, whose sources live in `h7-plugins/plugins-source/`.
- `registries.toml` (shareable) lists the registries; when it is absent, the
  default registry alone is used. `h7 registry add <name> <url> [--path DIR]
  [--branch B]` adds one and fetches its index; `remove` drops it and its
  cached index (installed plugins stay); `list` shows when each index was
  fetched.
- `h7 registry update` (and `add`) are the only commands that fetch indexes.
  `search`, `install` and `update` read the cached index and work offline;
  they say when an index is missing or more than 7 days old. A plugin commit
  fetched once installs again offline.
- `h7 plugin install [registry/]name[@version]` picks the highest version this
  H7 can run (or the pinned one), fetches that exact commit, checks the
  files' checksum against the index and the plugin's `plugin.toml`
  permissions against the ones the index shows, places the folder and records
  it in `plugins.lock`. Then the server loads it, and it waits for your
  approval like any plugin that asks for permissions.
- `h7 plugin update` refuses a folder edited by hand unless `--force`; an
  update whose permissions change asks again. `h7 plugin remove` deletes the
  folder, drops it from the lock and forgets its approval.
- In the window, `/plugins` does the same: its Browse tab lists the cached
  indexes (`R` runs `h7 registry update`), `i` installs and goes straight to
  the approval of what the plugin asks for, and the Installed tab updates,
  enables, disables and removes. It runs the same code as the commands, on
  this machine; the server still writes every approval.
- `h7 registry entry <name> <source> <commit> --version V` prints an index
  entry (with the checksum and permissions read from the plugin) for registry
  maintainers.

## Codex backend

`h7 run --backend codex ...` (or `h7 --backend codex`) drives `codex app-server`.

- Needs: the Codex CLI 0.162.0 or newer, signed in with `codex login`.
  `H7_CODEX_BIN` names a specific executable. When two versions are installed,
  the first `codex` on `PATH` is used; put the newer one first, or set
  `H7_CODEX_BIN`. An older version is refused with a message naming it.
- Permission modes (`--permission-mode`):

  | Mode | Codex approval policy | Codex sandbox |
  |---|---|---|
  | none, `default`, `acceptEdits` | `on-request` | `workspace-write` |
  | `read-only`, `plan` | `untrusted` | `read-only` |
  | `full-access`, `bypassPermissions` | `never` | `danger-full-access` |

  Any other value is refused.
- `/permissions` and `/model` work as with Claude. `/permissions` takes
  `default`, `read-only` or `full-access` (the rows above; the Claude names
  are accepted at session creation only). Only you select `full-access` or
  `default`: a plugin's `ctx.set_mode` or `h7.sessions.create` asking for
  either is refused (`permission_denied`) unless you granted it in
  `allow_modes` (see [Permissions](#permissions)); `read-only` stays open to
  plugins.
  `/model` takes a model Codex lists (`model/list`, visible models, asked
  when a Codex session opens its thread and the server has no list yet, then
  cached). H7 guesses no model name: until that answer arrives, or if Codex
  gives none, `/model <name>` says Codex cannot switch models (a failed list
  is asked again by the next session). Sessions read the list live, so the
  first Codex session can switch as soon as Codex has answered. A
  switch is sent with the next turn (`model`, `approvalPolicy`,
  `sandboxPolicy` on `turn/start`): no restart, and a turn already running is
  not affected. Tab completion lists the same names.
- Tool kinds: every command Codex runs shows as kind `shell`, even one Codex
  itself parses as a read or a search (Codex's own classification stays in the
  tool input as `commandActions`). File changes are `edit`, web searches `web`,
  calls to Codex's own MCP servers `other`.
- A plugin that approves `read` and `search` kinds does not approve a Codex
  command: every one is `shell`.
- Approvals: Codex's command and file-change approvals appear as H7 approvals
  (`h7 approve <session> <id>`, add `--deny` to refuse). Denying lets the turn
  go on: Codex is told the command was declined and carries on. Plugin tool
  calls are approved by H7 itself (see Plugins). Any other Codex prompt (for
  instance a prompt from another MCP server) is refused automatically and H7
  shows a notice.
- Interrupt: Ctrl+C or an interrupt cancels pending approvals and then
  interrupts the turn; the session stays usable.
- Usage shows token counts and no cost: Codex reports none.
- Codex warnings (configuration warnings, MCP servers that fail to start,
  retried errors) show as notices.
- Threads are persistent, as when you use Codex directly, so H7 can resume
  them after a server restart (`thread/resume`; see [Resume](#resume)). This
  follows the app-server schema and has not yet been checked against a real
  Codex.
  `[backends.codex] ephemeral = true` in `config.toml` makes them ephemeral:
  nothing is left in the Codex home, and the sessions come back fresh.
- Your Codex configuration applies, including the MCP servers it lists. Tool
  calls of those MCP servers are not confined by the Codex sandbox.
- Plugin tools (`h7.tool`) are given to Codex as the MCP server `h7`. Codex
  runs MCP tool calls outside its sandbox, which is why H7 asks for approval
  of each one itself (see Plugins). H7 gives Codex a 1900 s tool timeout for
  this server: room for an approval, a plugin tool and an `h7_ask` that waits
  up to 30 minutes.
- On Windows, a failed command with `setup refresh had errors` is a problem of
  the Codex sandbox on that machine. It is fixed in Codex, not in H7.
- Closing a session can take up to 10 s: H7 closes Codex's input and waits for
  it to exit before ending its process tree.

## Files

Everything lives in the H7 home: `$H7_HOME` if set, otherwise `~/.h7`.

- `server.lock`: a lock file. A client holds it while it starts a server
  automatically, until that server accepts connections; a server started by
  hand (`h7 server run`) holds it while it binds the socket. So concurrent
  starts end with exactly one server.
- `h7.sock` (Unix): the server's socket. On Windows the server listens on the
  named pipe `\\.\pipe\h7-<username>-<hash of the user name>` instead (with
  a hash of the home's path appended when `H7_HOME` is set, so every home gets
  its own pipe).
- `logs/server.log`: the server's log (`h7 server logs` prints its end).
- `sessions/<id>.jsonl`: one file per session, one `{"seq": N, "event": ...}`
  line per event.
- `sessions/<id>.snapshot.json`: what a session needs to come back after the
  server stops (see Resume).
- `tunnel/inboxes.json`: the AgentTunnel inboxes of plugins and mailboxes
  (session inboxes live in the session snapshots).
- `profile/`: the profile (see Profiles), usually a git repository. When it
  exists, the shareable files below live in it instead of in the home.
- `plugins/` (shareable): the plugins, one directory each (see Plugins). Your
  own, or installed from a registry (those hold a `.h7-installed` marker).
- `plugins.lock` (shareable): the plugins installed from registries, each
  pinned to a commit and checksum.
- `registries.toml` (shareable): the plugin registries; absent means the
  default registry.
- `config.toml` (shareable): your settings: `theme`, `[keys]`, `[tools]`,
  `[reasoning]`, `[sessions]`, `[tunnel]`, `[backends.codex]`, and the
  plugin settings and grants (`[plugins.<name>]`). Written with comments only
  on the server's first run.
- `plugins.json` (machine-only): which plugins are disabled and which
  permission lists the user approved. Written by `h7 plugin enable`,
  `disable`, `approve` and `deny`. Never part of a profile.
- `cache/` (machine-only): fetched registry indexes and plugin source
  repositories.
- `install.lock` (machine-only): held while `h7 plugin install`, `update`,
  `remove` or `sync` runs, so two of them never overlap.
- `themes/`: theme files, `<name>.toml` (see Colours).
- `memory/`: the memory store (`global.json`, `project/`, `session/`).
- `plugin-data/<name>/`: a plugin's own data directory (`{data}`), created on
  first use; `jobs.json` there holds its durable jobs.

Setting `H7_HOME` to another directory gives a completely separate server.

Only the user who runs the server can connect to it. On Unix the home
directory is made `0700` and the socket `0600`. On Windows the pipe is
created owned by that user with an access list that names nobody else, and a
client checks that the pipe it reached is owned by its own user before it
sends anything.

## Tests

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests never touch `~/.h7` or a running server: each one uses its own
temporary `H7_HOME`. They use an in-process scripted backend, `fake`, which the
server registers only when it runs with `H7_ENABLE_FAKE_BACKEND=1`; no test
starts the real `claude` or `codex` CLI (the Codex tests run a scripted
stand-in process). CI runs the same three commands on Windows,
Linux and macOS.

## Releases

Releases are the `vX.Y.Z` tags on `master`, with prebuilt `h7` binaries for
Windows (x86_64), Linux (x86_64) and macOS (Apple Silicon and Intel) on the
GitHub Releases page; [`CHANGELOG.md`](CHANGELOG.md) lists what changed (no
release has been published yet; v1.0.0 will be the first). Day-to-day work goes
into `staging` through pull requests. `RELEASING.md` describes the branch
model, how to cut a release (one workflow run, one merge), hotfixes and how to
undo a bad release.

