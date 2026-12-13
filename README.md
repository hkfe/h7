# H7

H7 is a coding-agent CLI written in Rust. It does not talk to model APIs
itself: it wraps existing agent CLIs (Claude Code first) and puts one server
and a common client protocol on top of them. H7 runs Luau plugins the user
writes, and ships none.

One H7 server runs per machine (per H7 home). It owns the sessions and the
backend processes; `h7` commands are thin clients that talk to it over a local
socket (a Unix socket, or a named pipe on Windows) with newline-delimited
JSON-RPC 2.0. A session therefore outlives the terminal that started it, and
any number of clients can watch the same session at once.

## Build and install

Requires a recent stable Rust (edition 2024; developed with 1.95).

```
cargo build                    # debug build: target/debug/h7
cargo install --path crates/h7 # installs `h7` into ~/.cargo/bin
```

The `claude` backend needs the Claude Code CLI (`claude`) on `PATH`. Building
needs a C++17 compiler too, for Luau.

The `codex` backend needs the Codex CLI (`codex`, 0.162.0 or newer) on `PATH`,
signed in (`codex login`); `H7_CODEX_BIN` names another executable.

## Commands

```
h7 [--idle-secs N] [--no-color] [--ascii] [--theme dark|light] [--session ID]
h7 run [--backend claude|codex] [--cwd DIR] [--permission-mode MODE] [--reasoning] <PROMPT>
h7 attach [SESSION_ID] [--no-follow] [--reasoning]
h7 send <SESSION_ID> <TEXT> [--reasoning]
h7 ls [--all]
h7 close <SESSION_ID>
h7 approve <SESSION_ID> <APPROVAL_ID> [--deny]
h7 server run|start|status|stop [--close]|restart
h7 server logs [-f]
h7 plugin list|reload|enable|disable|approve|deny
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
that plugins fill (see Plugin UI); empty, they take no rows.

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

A running call shows the last `live_lines` lines of what it prints, as the
backend streams them (Codex streams command output; Claude Code sends a
tool's output only when it ends, so its rows show the elapsed time). The
agent's reasoning shows as a dim `∴ thinking…` row with its newest line,
folding to `∴ thought for 12s ▸` when the block ends; open it like a call.
Live output and partial reasoning are never written to the session's log;
`h7 run`, `h7 attach` and `h7 send` print the recorded reasoning, dimmed
behind `∴`, with `--reasoning`.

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

The UI's own commands: `/sessions` (the session switcher), `/new` (a new
session in the current directory), `/close` (close this session, asks `y/n`),
`/panels` (focus the next plugin panel; esc returns to the input), `/jobs`
(the plugins' durable jobs with state, plugin and age; enter shows one, `c`
cancels it after `y/n`) and `/help`.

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

A line is an H7 command only when its first word is a command H7 knows:
`/help` (built in; it shows the keys and the commands there are), `/model`,
`/permissions`, or a command a plugin added (see Plugins below), and only when
you typed its full name. Tab completes a name, and Enter on a half-typed name
sends the line as a message. Anything else, such as `/usr/bin is missing` or
an agent's own `/compact`, is sent to the agent unchanged; there is no `//`
escape, because none is needed. When nothing matches what you typed after the
slash, the popup says `enter sends this as a message`. Typing `@` and part of
a path in a message completes a file under the session's directory. On a
server started with `H7_DISABLE_PLUGINS=1` (see Plugins) input goes to the
agent unchanged, slash and all.

Quitting the UI leaves its sessions running on the server; `h7`, `h7 attach`
or another `h7` in a second terminal picks them up again. Two UIs on the same
session show the same transcript.

A transcript in the UI keeps at most 10 000 items (messages, tool calls,
notices). When a session grows past that, the UI drops the oldest 1 000 and
a line at the top says how many have been dropped so far. The server's own
record of the session is not cut: `h7 attach <id>` still replays all of it.

If the server stops while the UI is open, the transcript stays on screen
with `server connection closed — press any key to quit`.

### Idle screensaver

After `--idle-secs` seconds without a key, a mouse event or a paste, the UI
shows Conway's Game of Life (the one `h7 screensaver` runs) over the whole
screen, in braille dots in the theme's accent at reduced intensity, with one
caption in the middle: `h7 · 2 sessions running · any key`, counting the
sessions whose agent is at work. Any key, mouse movement, paste or the
terminal regaining focus brings the UI back as it was; the key that does so
is not typed into the input. Sessions keep running meanwhile. The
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
mode is bypass the input row always shows a red `bypass` tag. A backend that
cannot switch (Codex) says `cannot switch permissions`.

When the agent asks you something (Claude Code's `AskUserQuestion`), the UI
opens an inline picker over the input instead of the card: the question, its
options and `Other…` for a typed answer. Up and Down choose, Enter picks
(Space ticks in a question that takes several answers), Esc dismisses it.
The answer goes back to the agent as the tool's result.

If the server stops while `run`, `attach` or `send` is following a session,
the command exits with status 1 and reports `server connection closed`.

## Plugins

H7 ships no plugins and installs none: a fresh home has no `plugins/`
directory, and H7 never writes one. First-party plugins (`tests`, `git`,
`memory`, ...) are optional installs from the default registry: their sources
live in `h7-plugins/plugins-source/`. Nothing is installed automatically: a
plugin arrives only through `h7 plugin install <name>` (after `h7 registry
update` has fetched the index), or `h7 plugin sync` for one your profile's
`plugins.lock` lists. A plugin is Luau code you write (or take
from someone you trust: it runs inside the server).

A plugin lives in `<home>/plugins/<name>/init.luau`. The name is 1 to 32
characters of `a-z`, `0-9`, `_` and `-`, starting with a letter or digit. The
server loads every enabled plugin when it starts, in name order. Each plugin
has its own thread and its own Luau state, and `require` resolves inside the
plugin's own directory only. A plugin has no file or process access
without a grant: it can look at the events of sessions, change
some of them, add slash commands, add tools for the agent and add a status
segment; with grants in its `plugin.toml` (see "What changed in milestone 5")
it can also use files and programs. Network access does not exist yet.
Registration happens while `init.luau` runs; what a plugin registers is
fixed until it is reloaded.

There are four calls.

**`h7.on(event_type, fn)`** calls `fn(event, ctx)` for every event of that
type (`"tool_call"`, `"approval_requested"`, `"assistant_text"`, ..., or
`"*"` for all) before it is recorded. Return `nil` to pass the event on
unchanged, a table to pass a changed event on instead, or `false` to drop it.
Later plugins see what earlier ones produced. `ctx.session` is the session's
id and `ctx.approve(id, allowed)` answers an approval request like a user
would (the first answer wins). Any plugin can do this, with no grant and no
approval bar: plugins are trusted code, so install only those you trust. A hook cannot change an event's `type`, `id` or
`kind`, and cannot drop an approval request or an answer: such a change is
refused and logged, and the event goes on as the plugin received it.
A hook on `approval_resolved` may turn a user's allow into a deny, never a
deny into an allow, and cannot change an answer the backend gave itself (a
cancellation, say). Interrupt, close and shutdown never pass through
plugins, and there is no hook for `notice` or `mode_changed`.

```lua
h7.on("tool_call", function(event, ctx)
    h7.log.info(ctx.session .. " called " .. event.name)
end)

h7.on("assistant_text", function(event)
    if string.find(event.text, "TODO") then
        event.text = event.text .. " (a todo was mentioned)"
        return event
    end
end)
```

**`h7.command(name, fn)`** adds `/name`. Typing `/name args` in the UI calls
`fn(args, ctx)`. `ctx.session` is the session's id, `ctx.send(text)` sends a
user message to it and `ctx.notice(text)` puts a notice in it, shown as
`[plugin] text`. A plugin cannot
register `/help`, which is built into H7 (nor any other built-in command;
later built-ins join that list), and a name an earlier plugin holds is not
available to a later one. Pass `{ name = ..., description = ... }` instead of
a name to give the command the line `/help` shows.

While plugins are on, the UI takes a `/name ...` input as a command only when
`name` is a command H7 knows (a built-in or one a plugin added); any other
input is sent to the agent as it is.

```lua
h7.command({ name = "shout", description = "Send a message in capitals" }, function(args, ctx)
    ctx.send(string.upper(args))
    ctx.notice("sent")
end)
```

**`h7.tool(spec, fn)`** adds a tool the agent can call. `spec` is
`{ name, description, input_schema }` (a JSON Schema). `fn(input)` returns a
string or a table (sent as JSON), or raises an error, which the agent sees as
the tool's error. The agent calls it as `mcp__h7__<name>` (Claude) or
`h7.<name>` (Codex), and the call asks for approval like any other tool, with
kind `plugin`.

```lua
h7.tool({
    name = "word_count",
    description = "Count the words in a text",
    input_schema = {
        type = "object",
        properties = { text = { type = "string" } },
        required = { "text" },
    },
}, function(input)
    return { words = #string.split(input.text, " ") }
end)
```

**`h7.status(fn)`** adds one segment to the session's status. `fn(ctx)`
returns a short string (at most 32 characters) or `nil` for no segment; it is
called when the session's state or usage changes. H7 draws no status line of
its own: a status line segment `{ value = "status" }` (see Plugin UI) shows
these segments, joined.

```lua
h7.status(function(ctx)
    return ctx.state
end)
```

`h7 plugin list` shows every plugin with its state (`loaded`, `failed`,
`disabled`), what it registered and, for a failed one, why. `h7 plugin reload
[name]` starts a plugin again from its files (all plugins without a name),
`h7 plugin enable <name>` and `h7 plugin disable <name>` turn one on or off;
the disabled ones are kept in `plugins.json`, so they stay off across
restarts. A plugin with running tasks (or a command or tool call in flight)
is not reloaded: `h7 plugin reload` lists them and exits 1 unless `--force`,
which cancels them, and a changed file waits for them (at most 10 minutes;
the list shows `reload pending`). Each cancelled task is named in a warning
in the sessions it sent to.

**Durable jobs** (`h7.job`) are long workflows that outlive a reload and a
server restart: a job checkpoints its state, and the next instance resumes it
from there. Jobs do not hold up a reload. `h7 plugin jobs [name]` lists them
with their status and progress; `h7 plugin jobs cancel <id>` asks one to end
(its plugin stops it within a second). In the TUI, `/jobs` does both. They run at least once, not exactly
once: see the `h7.job` section of
[the API reference](docs/book/src/plugins/api.md#h7job).

**Budgets and faults.** A hook has 100 ms per event, a command 10 s and a tool
60 s. A hook that raises or overruns passes the event on unchanged and counts
a fault; after 5 faults the plugin is `failed` until `h7 plugin reload`. A
plugin that raises while loading is not loaded. A host panic stops the plugin
for good, until a reload starts a new one. A command's or tool's own error goes
back to whoever asked and counts no fault. Whatever a plugin does, the server
never waits for it longer than its budget.

**Tools reach the agent through `h7 mcp-bridge`**, a process the agent CLI
starts from the MCP configuration H7 passes it (`--mcp-config` for Claude
Code, `-c mcp_servers.h7.*` for Codex); it connects back to the server and
tells it which session it serves. A session that was started while no plugin
tool existed has none: start a new session after adding the first one.
Commands, hooks, status segments and tools work with both backends.

**Every plugin tool call asks for approval first.** With Claude Code, its own
permission prompt for the tool is the approval. Codex may call an MCP tool
without asking (it decides from its approval policy), so for a Codex session
H7 asks itself before it runs the tool: an approval `h7-tool-<n>` of kind
`plugin`, for tool `h7.<name>`, in every permission mode (`full-access`
included). If Codex asks first as well, H7 answers Codex's question itself,
so you are asked once. Only an approval (yours or a plugin hook's) runs the
tool; a deny, an interrupt, the session closing, or no answer within 60 s
means the tool does not run and Codex gets an error result.

A plugin tool runs only for a session's agent: each session's bridge gets a
random token from the server, the server knows the session of a call by that
token alone (never by a session id the caller claims), and it refuses a call
without a live token (from a bridge started by hand, or from a shell command
the agent runs, which does not get the bridge's environment, or after the
session has ended). This gate is
about what the agent does through its MCP tools; it is not a sandbox. Any
program running as you that can reach the server (its pipe or socket) is a
client like `h7` itself: it can answer approvals and run plugin commands.

`H7_DISABLE_PLUGINS=1` in the environment of a server starts it without
loading any plugin: the way out if one misbehaves.

### Network (`h7.http`)

A plugin that asks for `net` in its `plugin.toml` (with `api = 2`) can make HTTP requests:

```toml
[plugin]
api = 2
[permissions]
net = ["api.github.com", "*.example.com", "127.0.0.1:11434"]
```

```lua
local r = h7.http.request{ method = "GET", url = "https://api.github.com/rate_limit",
                           headers = { Authorization = "Bearer " .. token }, timeout = 10000 }
-- r.status, r.headers (lower-case names), r.body, r.url (after redirects)
```

The server makes the request, never the plugin.

- Only `https`. Plain `http` is allowed only to `localhost`, `127.0.0.1` or `[::1]` when they are listed.
- A host without a port in the list means port 443, or port 80 for local `http`.
- `*.example.com` covers subdomains, never `example.com` itself.
- H7 follows at most 5 redirects, each checked against the list. It never continues from `https` to `http`, and it drops `Authorization` and cookies when a redirect goes to another host.
- Limits per plugin: 8 MiB per response and request body, 30 s timeout by default (120 s at most), 4 requests at once, 120 a minute. No cookie jar (a `Cookie` header you set is sent as is), no proxy.
- `h7.http` is not available while `init.luau` runs. Call it from a command, a hook, a timer or a task.

**Tokens.** H7 has no secrets store. If a plugin needs a token, put it in a file in the plugin's data folder (`<h7 home>/plugin-data/<name>/token`). Let the plugin read it with `h7.fs.read` (`fs.read = ["{data}"]`). That folder never leaves the machine. A token in `config.toml` works too, but `config.toml` belongs to your profile and `h7 profile push` commits it. H7 never logs header values or bodies.

### Desktop (`h7.os`)

A plugin that asks for `notify` or `clipboard` (with `api = 2`) can show desktop notifications and use the clipboard:

```toml
[plugin]
api = 2
[permissions]
notify = true
clipboard = "read-write"   # "read" | "write" | "read-write"
```

```lua
local r = h7.os.notify{ title = "Build", body = "done" }   -- r.ok, r.reason
h7.os.clipboard.set("text")
local c = h7.os.clipboard.get()                           -- c.text when c.ok
```

Each call returns `{ ok, text?, reason? }` and never raises for an outcome: `reason` is `unsupported`, `failed`, `rate_limited`, `no_window` or `timeout`. A missing grant or a bad argument raises.

- A window that can do OS actions does them where you are. Until the terminal window does them itself, the server does: notifications and clipboard writes go through the desktop of the machine the server runs on, when it has one (not over SSH, not headless). With no window, the clipboard is never read.
- Windows shows a toast from the notification area; macOS uses `osascript`, `pbcopy` and `pbpaste`; Linux uses `notify-send` (or `gdbus`) and `wl-copy`/`wl-paste` or `xclip`/`xsel`. Without those tools the answer is `unsupported`.
- Limits per plugin: 3 notifications per 10 s and 30 an hour, 10 clipboard reads and 30 writes a minute; a title of at most 100 characters, a body of at most 500, 1 MiB of clipboard text.

### Settings

A plugin declares settings while it loads (`h7.setting(key, { type, default,
description })`; type is `boolean`, `number`, `string` or `enum` with `values`)
and reads the current value with `h7.settings.get(key)`. The user's values are
in `<home>/config.toml`, one `[plugins.<plugin>]` table per plugin. The file is
read again whenever it changes, so a hand edit or `h7 config set` takes effect
without a restart. `h7 config get` lists the settings of the loaded plugins,
`h7 config set plugins.<plugin>.<key> <value>` changes one and `h7 config unset
<key>` returns it to its default. `config set` rewrites the whole file and does
not keep comments; a `config.toml` that does not parse is never overwritten (the
defaults apply and `config set` refuses until it is fixed or removed). A stored
value of the wrong type reads as the default.

## Plugin UI

H7 ships no plugins. This section describes the UI a plugin you write or install
yourself can use. A plugin needs no permission for it. The server holds each
panel's state, so every window shows the same panels, a new or reconnected
window gets them at once, and no plugin code runs while a window draws. The
`h7` terminal UI draws them; `h7 attach` and `h7 run` print only a custom
event's text. A client that does not advertise `ui` sees nothing of this.

**Regions.** `sidebar`: a column at the right edge, shown only when the
terminal is at least 80 columns wide (it hides below that). `bottom`: rows
between the transcript and the input. `overlay`: a modal on one window, opened
with `ctx.overlay`. `header` and `statusline`: the top bar and the row under
the input, one row of segments each (`h7.ui.header`, `h7.ui.statusline`),
zero rows while no plugin fills them. `inline`: a picker that takes over the
area above the input like `/permissions` does (`h7.ui.pick`). The transcript,
input and approval card are unchanged; panels only take space beside them.
Every panel's title, and every inline picker's, carries the name of the plugin
that owns it (a picker's starts with `[plugin]`), so neither can pass for part
of H7.

**Widgets.** A *line* is a string, a span `{ text, style? }`, or an array of
either. A style is one of the tokens `text dim accent title code ok warn error`
(never a colour; the theme chooses). With `--no-color` nothing is styled and
the selected row is marked with `›` (ASCII `>`).

```lua
{ type = "text", lines = { "hello", { { text = "ok", style = "ok" }, " done" } } }
{ type = "list", items = { { id = "a", text = "Row", hint = "right side" } }, empty = "nothing" }
{ type = "picker", placeholder = "filter", items = { { id = "a", text = "Option" } } }
{ type = "table", columns = { { title = "Name", width = 12 }, { title = "State" } },
  rows = { { id = "r1", cells = { "build", { text = "failed", style = "error" } } } } }
{ type = "progress", value = 0.4, label = "indexing" }   -- value nil: unknown
```

**Functions.**

| Function | What it does |
|---|---|
| `h7.ui.panel{ id, region, title?, order?, width?, height?, session?, widget, on_select?, on_submit?, on_cancel? }` | creates or replaces a `sidebar` or `bottom` panel. `session` shows it only while that session is the window's active one. |
| `h7.ui.update(id, widget)` | replaces a panel's widget. An update that changes nothing sends nothing, so a timer may call it freely. |
| `h7.ui.remove(id)` | removes a panel. |
| `h7.ui.notify(text, { level?, timeout_ms? })` | a toast in every window; level `info`, `warn` or `error`. Returns false past 3 per 5 s. |
| `h7.ui.formatter(name, fn)` | while loading: `fn(data)` returns a string or an array of lines, to show the plugin's custom event `name` in transcripts. |
| `h7.ui.header(segments, { id?, priority?, session? })` | sets this plugin's part of the top bar (`id` defaults to `header`; one plugin may hold several). An empty list removes it. Call it again any time: a call that changes nothing sends nothing. |
| `h7.ui.statusline(segments, { id?, priority?, session? })` | the same for the status line (`id` defaults to `statusline`). |
| `h7.ui.pick{ title?, items, on_pick?, on_cancel?, client?, id?, placeholder?, session? }` | opens an inline picker. `items` are strings or `{ label, hint?, value? }`; `on_pick(value, ctx)` gets the item's `value` (any Luau value; the label when there is none). With `client = ctx.client` it shows on that window only; without, on every window, and the first answer closes it everywhere. Typing filters, Enter picks, Esc cancels. `text = { placeholder?, initial?, label? }` (or `true`) ends the list with a `label` row (`Other…`) that turns the picker into an input line; `on_pick` then gets `{ text = "<what was typed>" }`. Without `items` it is a plain prompt. Typed input needs a window with the `ui_text` capability (the TUI has it): on one without, `h7.ui.pick` raises `window <n> cannot take typed input`. |
| `h7.ui.prompt{ title?, placeholder?, initial?, on_submit?, on_cancel?, client?, id?, session? }` | a picker with only the input line; `on_submit(text, ctx)`. |
| `h7.ui.clear(region, id?)` | removes this plugin's `header`, `statusline` or `inline` picker (`id` as above; a picker's defaults to `pick`). Returns whether something went. |

**Bars.** A segment is a string or a table:

| Field | Meaning |
|---|---|
| `text` | what it says. With `value`, a template: `{}` stands for the value (without `{}` the value follows the text). |
| `value` | a live value the window keeps current, with no plugin code running: `session_id`, `session_name` (its `role` label, else its short id), `cwd`, `cwd_name`, `model`, `mode` (`ask first`, `bypass`, ...), `backend`, `state`, `git_branch`, `sessions` (how many), `running` (how many work on a turn), `queued`, `status` (the `h7.status` segments), `hints` (the keys that do something now) and `version`. A segment whose value is empty is not shown. |
| `tone` | a style token (`text dim accent title code ok warn error`); `fg` and `bg` take a token or `#rrggbb` (ignored with `--no-color`). |
| `bold`, `italic`, `underline` | booleans. |
| `align` | `left` (default), `center` or `right`. |
| `priority` | which segments stay when the row is too narrow: the lowest go first. Defaults to the call's `priority`. |

Segments are drawn as they are, with no space between them: plugins choose
their own spacing. Several plugins' bars share the row in order of `priority`
(highest first, then by plugin name): within each alignment their segments
follow one another in that order. A newer server may add fields; an older
window ignores them. Plugins never draw over the `bypass` tag: it is on the
input row, not in a bar.

An example (it would go in `$H7_HOME/plugins/chrome/init.luau`; H7 ships
none):

```lua
h7.ui.header({
    { text = " h7.dev ", tone = "accent", bold = true },
    { value = "session_name", text = " {} ", tone = "dim" },
    { value = "model", text = " {} ", align = "right" },
}, { priority = 10 })

h7.ui.statusline({
    { value = "mode", text = " {} ", tone = "dim" },
    { value = "git_branch", text = " on {} ", tone = "accent" },
    { value = "hints", text = "{} ", align = "right", tone = "dim", priority = -1 },
})

h7.command("colour", function(_, ctx)
    h7.ui.pick({
        client = ctx.client,
        title = "Header colour",
        items = {
            { label = "Red", hint = "warm", value = "#ff5f5f" },
            { label = "Blue", hint = "cool", value = "#5f87ff" },
        },
        on_pick = function(colour, ctx)
            h7.ui.header({ { text = " h7.dev ", fg = colour, bold = true } }, { priority = 10 })
            ctx.notify("header is " .. colour)
        end,
    })
end)
```

Neither a picker nor any other UI call can change the permission mode: only
you do, with `/permissions`, Shift+Tab or `--permission-mode`.

A handler receives `(item, ctx)`, and a command receives `(args, ctx)`. Besides
the usual `ctx` functions, `ctx` has `ctx.overlay(spec)` (a panel for that
window only: `id`, `title?`, `widget`, handlers), `ctx.notify(text, opts?)` (a
toast for that window only), `ctx.emit(name, data)` (records a custom event in
the session; it is shown with the plugin's formatter, in every client and in
`h7 attach`, always under a `[plugin/name]` line and, in the TUI, with every
line behind a `│` gutter, so it cannot pass for the user's or the agent's text) and `ctx.switch_session(id)` (that window shows the session).
`ctx.overlay` and `ctx.notify` raise `invalid_argument` when the window shows
no plugin UI (a client that never called `ui.attach`): nothing would show there.

```lua
h7.ui.panel{ id = "build", region = "bottom", title = "Build", height = 1,
  widget = { type = "progress", value = 0, label = "idle" } }

h7.command("build", function(_, ctx)
  for i = 1, 4 do
    h7.ui.update("build", { type = "progress", value = i / 4, label = "step " .. i })
  end
  ctx.notify("build done")
end)
```

**Keys.** `/panels` (or a key bound to `focus_panels`) moves focus to the next plugin panel; Esc returns to the input. In a focused list, picker or
table: Up and Down, PageUp and PageDown move; Enter chooses the row. In a
picker, typing filters the rows. An overlay takes the keys at once, and Esc
cancels it. Ctrl+C cancels it too and then does what it always does
(interrupts the running turn, or quits on a second press), so an overlay can
never keep a window from interrupting or quitting.

**Limits.** A panel is at most 64 KiB, with at most 2000 items or rows, 500
text lines, 16 spans per line, 32 bar segments, 8 table columns and a
64-character title. Bars and inline pickers count as panels. A
plugin has at most 8 panels and a window at most 4 overlays; a toast is at most
200 characters and lasts 0.5 to 30 seconds. Over a limit or with an invalid
spec the call raises an error in the plugin; `h7.ui.update` on an unknown panel raises `not_found`. A handler runs with a 10 second
budget; when it raises, that window shows the error as a toast and the plugin
is not faulted. A panel that cannot be drawn is hidden and the rest of the
screen is unaffected. When a plugin stops, fails, is disabled or reloads, its
panels are removed, and a plugin that stopped after faults is announced in a
toast.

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
- `/mode` and `/model` work as with Claude. `/mode` takes `default`,
  `read-only` or `full-access` (the rows above; the Claude names are accepted
  at session creation only). Only you select `full-access` or `default`, by
  naming it with `--permission-mode` or `/mode`: a plugin's `ctx.set_mode` or
  `h7.sessions.create` asking for either is refused (`permission_denied`),
  whatever its grants (see Plugins); `read-only` stays open to plugins.
  `/model` takes a model Codex lists (`model/list`, visible models, asked
  when a Codex session opens its thread and the server has no list yet, then
  cached). H7 guesses no model name: until that answer arrives, or if Codex
  gives none, `/model <name>` says Codex cannot switch models (a failed list
  is asked again by the next session). Sessions read the list live, so the
  first Codex session can switch as soon as Codex has answered. A
  switch is sent with the next turn (`model`, `approvalPolicy`,
  `sandboxPolicy` on `turn/start`): no restart, and a turn already running is
  not affected. Tab completion lists the same names. Owner manual check: with
  the real Codex, `/model` then a one-word prompt, to see the chosen model
  answer.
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
- Sessions are ephemeral Codex threads: nothing is left in the Codex home, and
  they cannot be resumed with `codex resume`.
- Your Codex configuration applies, including the MCP servers it lists. Tool
  calls of those MCP servers are not confined by the Codex sandbox.
- Plugin tools (`h7.tool`) are given to Codex as the MCP server `h7`. Codex
  runs MCP tool calls outside its sandbox, which is why H7 asks for approval
  of each one itself (see Plugins). Codex gives up on a tool call after 130 s
  for this server: room for the approval and the tool's own 60 s.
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
- `profile/`: the profile (see Profiles), usually a git repository. When it
  exists, the shareable files below live in it instead of in the home.
- `plugins/` (shareable): the plugins, one directory each (see Plugins). Your
  own, or installed from a registry (those hold a `.h7-installed` marker).
- `plugins.lock` (shareable): the plugins installed from registries, each
  pinned to a commit and checksum.
- `registries.toml` (shareable): the plugin registries; absent means the
  default registry.
- `config.toml` (shareable): the values of plugin settings
  (`[plugins.<name>]`). Written with comments only on the server's first run.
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
  first use.
- `profile/` (optional): when this directory exists, the shareable files,
  `config.toml` and `plugins/`, are read from it instead of from the home
  (never a mix: copies directly in the home are then ignored). Everything
  else, approvals in `plugins.json` included, stays machine-only. The server
  picks the location when it starts, so restart it after adding or removing
  `profile/`.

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
GitHub Releases page; `CHANGELOG.md` lists what changed. Day-to-day work goes
into `staging` through pull requests. `RELEASING.md` describes the branch
model, how to cut a release (one workflow run, one merge), hotfixes and how to
undo a bad release.

## What changed since milestone 1

Milestone 1 was the core slice: the server, the protocol, the Claude Code
backend and the plain-text commands. Milestone 2 adds the interactive client:

- Bare `h7` opens the terminal UI instead of printing help.
- Messages to a session queue on the server as numbered turns. In milestone
  1, `h7 send` refused a session that was mid-turn; now it queues and prints
  only its own turn.
- Approvals: a backend's permission request reaches every attached client,
  any of them can answer, the first answer wins. `h7 approve` answers from a
  script. With Claude Code, the CLI's permission prompts arrive this way.
- A client can stop following a session without disconnecting
  (`session.unsubscribe`), and subscribing twice to one session no longer
  duplicates its events.
- When the server has to kill a backend, it kills the backend's whole
  process tree, not only the process it started.
- The server keeps at most 20 exited sessions in memory and in `h7 ls`;
  older ones are forgotten (their `.jsonl` logs stay on disk).
- `h7 server logs [-f]`.
- A server started by hand (`h7 server run`) takes `server.lock` while it
  binds, so two servers started at the same moment cannot both come up.
- Windows: the pipe is open to the server's user only and clients verify its
  owner. Its name now carries a hash of the user name, and `H7_HOME` is made
  absolute before it is hashed, so a server started by a milestone 1 build is
  not found by this one: stop it with the old build first.

The protocol version is still 1. Everything new is an added method, an added
optional field or a capability the server advertises in `hello` (`turns`,
`approvals`, `unsubscribe`), so a milestone 1 client still connects to this
server and its commands still work, with one catch: every Claude Code session
now runs with `--permission-prompt-tool stdio` (unless its permission mode is
`bypassPermissions` or `dontAsk`), so a turn that needs permission waits for
an answer, and a milestone 1 client neither shows the request nor can answer
it. A milestone 1 `h7 run` or `h7 send` then waits until the request is
answered from a milestone 2 client (`h7 approve`, or the UI) or the turn is
interrupted.

## What changed in milestone 3

Every backend now speaks the same vocabulary inside H7:

- Tool calls and approval requests carry a `kind` saying what the tool does,
  whatever the agent calls it: `read`, `edit`, `shell`, `search`, `web`,
  `plugin` or `other`. The agent's own tool name stays beside it.
- A new event, `notice` (`level` `info`, `warn` or `error`, and a `text`),
  carries messages from H7 itself or from plugins.
- The UI uses the kind to name and colour each tool call, and shows
  notices: `info` and `warn` as `·` lines, `error` as a `✗` line.
  `run`, `attach` and `send` print `[notice] ...` on stdout and
  `[warning] ...` or `[error] ...` on stderr; their `[tool]` and
  `[approval]` lines are unchanged.
- The server checks what each backend sends before recording it: a tool
  result for a tool call the agent never made, or the answer to a permission
  request it never asked (or one it resolves twice), is replaced in the session by
  an error saying what was dropped, and the session goes on.

The protocol version is still 1. Both changes are additive: an event without
`kind` (a session log or a milestone 2 server) reads as kind `other`, and a
milestone 2 client ignores `kind` and skips `notice` events.

## What changed in milestone 5

Milestone 5 adds the mechanisms a plugin needs; it adds no plugin. **H7 ships
no plugins.** The examples in `crates/h7-plugin/tests/plugins/` (`ask`,
`observer`, `files`, `git-status`, `notes-memory`, ...) are test fixtures: H7
never installs, embeds or documents them as something to install. They are
there to read as examples of the API.

**Built-in commands.** `/model [name]` and `/permissions [mode]` switch the
model and the permission mode of the session (without a name they list what
the backend offers; the terminal UI opens an inline picker for both). There
is no `/mode`. Together with `/help` they are the only built-in commands, and a
plugin cannot register their names. H7 has no memory, ask or git-status
feature of its own: `crates/h7-plugin/tests/plugins/` shows how to write them.

**Permissions.** A plugin may carry a `plugin.toml` next to `init.luau`:

```toml
[plugin]
description = "Shows the git branch in the status line"   # optional

[permissions]
fs = { read = ["{project}"], write = ["{data}"] }          # absolute, ~/..., {plugin}, {data}, {project}, {home}
exec = ["git"]                                            # program names (PATH) or absolute paths
sessions = "read"                                         # "none" (default) | "read" | "drive"
memory = ["project"]                                      # "global" | "project" | "session"
network = false                                           # reserved: true fails the load
```

Unknown keys fail the load. A plugin without permissions loads as before. One
that asks for permissions does not run at all until you approve exactly that
list: the TUI shows an approval card (`a` approve, `d` deny, `Esc` later), and
`h7 plugin approve <name>` (asks y/N; `--yes` skips it) and `h7 plugin deny
<name>` do it from a script. Any change of the list, even a narrower one,
asks again. A call outside the grant raises `permission_denied`.

**The API added.**

| Call | Grant | Meaning |
|---|---|---|
| `ctx.attach(text)` | none | Queues `text` for the session's next user message; it is recorded as a `context` line. |
| `ctx.set_model(name)` | none | Switches the plugin's own session model; checked against `ctx.backend.models`. There is no function that changes the permission mode: only you do, with `/permissions` or `--permission-mode`. |
| `ctx.backend`, `ctx.model`, `ctx.mode`, `ctx.cwd` | none | What the session runs on. |
| `h7.sessions.list()`, `get(id)`, `history(id, from_seq, limit)`, `wait(id, { until, turn, timeout })` | `sessions = "read"` | Look at sessions and wait for a turn. |
| `h7.sessions.create`, `send`, `interrupt`, `close` | `sessions = "drive"` | Run other sessions, in any folder (the `fs` grants do not limit `cwd`), and steer their agents with the plugin's own messages. Only in a mode in which the agent asks before it edits a file or runs a command, as for the sessions a plugin may create; no mode means the backend's default, which for Codex does not ask, so a Codex session needs `permission_mode = "read-only"`. Another `permission_mode` raises `permission_denied`, and so does `send` into a session you put in another mode. This does not promise that you are asked: your own allow rules still apply, and any plugin's hook can answer with `ctx.approve`. Plugins are trusted code. You can lift the mode rule for one plugin (below). |
| `h7.memory.get / set / delete / list / update` and `ctx.memory.*` | `memory = [scopes]` | The memory store. |
| `h7.on("memory_changed", fn)` | any memory scope | Told when a memory entry changes. |
| `h7.fs.read / write / list / exists` | `fs.read`, `fs.write` | Files under granted prefixes. |
| `h7.exec(program, args, opts)` | `exec = [programs]` | Runs a program: `{ code, stdout, stderr, truncated, timed_out }`. |
| `h7.after(ms, fn)`, `h7.every(ms, fn)` | none | Timers; the handle has `:cancel()`. |
| `h7.status_changed()` | none | Asks for the status segments to be recomputed. |
| `h7.setting(key, spec)`, `h7.settings.get(key)` | none | Settings (see Settings). |
| `h7.command(name, { description, args }, fn)` | none | Declared arguments (`path`, `enum`, `rest`, ...) with `complete = fn(prefix, ctx)`. |
| `h7.key(key, command, args)` | none | Binds a key in clients to a plugin command (at load time); not to the built-ins /help, /model, /permissions. |
| `h7.tool({ ..., timeout_ms }, fn(input, ctx))` | none | Tools get a `ctx` and a timeout up to 600 000 ms. |

**Granting a mode that never asks.** To let one plugin start sessions in
such a mode, and send into sessions that run in it, list the modes in its
table of `config.toml`, by hand:

```toml
[plugins.dispatch]
allow_modes = ["bypassPermissions"]
```

The grant is for that plugin only, by its name; `bypassPermissions` and
Codex's `full-access` grant each other. Each session started this way says
`dispatch started a session in bypass (granted in config.toml)` in its
transcript and in the server log, and carries the usual red `bypass` tag.
Only you can write the grant: no plugin can declare `allow_modes` as a
setting, and `h7 config set` refuses it.

> **Warning.** In these modes the agent edits files and runs commands
> without asking anyone. A granted plugin can start such agents in any
> folder and tell them what to do: grant it only to a plugin whose code you
> have read and trust as much as yourself, and remove the line when you no
> longer need it.

Examples, all from the test plugins:

```lua
-- ask: start a helper agent, relay a question, wait for its answer
local helper = h7.sessions.create({ backend = me.backend, cwd = me.cwd })
local turn = h7.sessions.send(helper, input.question, { from = ctx.session })
local done = h7.sessions.wait(helper, { turn = turn })
h7.sessions.close(helper)

-- notes-memory: project memory, shared by every session in the project
ctx.memory.set("project", "notes-memory/note/000001", "we use tabs")
for _, key in ctx.memory.list("project", "notes-memory/note/") do ... end

-- git-status: a timer refreshes a cache the fast status function reads
local out = h7.exec("git", { "rev-parse", "--abbrev-ref", "HEAD" }, { cwd = cwd, timeout = 2000 })
h7.every(200, refresh)

-- review: declared arguments and a key
h7.command("review", { args = { { name = "file", type = "path" } } }, function(args, ctx) ... end)
h7.key("ctrl+r", "review", "README.md bugs")
```

**Memory.** Three scopes: `global`, `project` (the project is the nearest
ancestor of the session's directory that holds a `.git`, else the directory
itself) and `session` (deleted when its session exits). A key is at most 256
bytes and a value at most 64 KiB of JSON; a scope holds at most 4 MiB (session:
1 MiB) and `list` returns at most 1000 keys. Scopes are shared between plugins,
so use a `<plugin>/...` key prefix. Files are under `<home>/memory/`.

**Cross-agent messages.** `h7.sessions.send(to, text, { from = id })` delivers
a message from one session to another and records a `relay` event in both
logs. A chain of relays stops after 4 hops; a user's message resets the count.
A send without `from` starts at hop 0 and is rate-limited instead (120 per
minute per plugin).

**Settings.** `[plugins.<name>]` in `config.toml`; `h7 config get|set|unset`.
`h7 config set` rewrites the file without its comments.

**`h7.exec`** kills the whole process tree on timeout, when the job's budget
ends or when the plugin stops. Each of stdout and stderr is capped at 1 MiB.

The protocol version is still 1: everything is an added method, field or
capability, and a plugin without `plugin.toml` behaves as before.

## What changed in milestone 7

Milestone 7 adds the building blocks plugins need to make sessions cooperate.
H7 still ships no plugin: everything below is proven by test-only plugins
under `crates/h7-plugin/tests/plugins/`, which H7 never installs or embeds.

- Sessions carry labels; the `role` label shows in the session switcher.
  Plugins set them with `h7.sessions.label(id, { role = "reviewer", other = false })`
  (needs `sessions = "drive"`; `false` removes a label) or at
  `h7.sessions.create({ ..., labels = { ... } })`. Limits: 16 labels, keys
  `[a-z][a-z0-9_.-]*` (at most 32 characters), values 1 to 64 characters.
  Labels live as long as the session, are visible in `session.list`
  (`SessionInfo.labels`, absent when empty), and mean nothing to the core
  besides `role` being shown.
- `h7.task`: background work beyond a command's 10 s.
  `h7.task.spawn(fn, { timeout, parent, finally, name })` returns a task with
  `join`, `cancel` and `status`; `h7.task.any` waits for the first of several.
  A task's budget is 30 minutes by default and 4 hours at most, never later
  than its parent's; `finally` gets 10 s; at most 64 tasks run at once.
  Cancelling is structural: a task's running children end first, then its
  `finally` runs. Everything ends with the plugin.
- H7's Luau standard library is embedded in the binary and loaded into every
  plugin as `h7.workflow` and `h7.mailbox`. It is library code, not plugins:
  it registers nothing and runs with your plugin's grants.
  `require("@h7/...")` is not needed and is refused.
- `h7.workflow.run(spec, input)` runs named steps in order (or `parallel`
  branches, failing fast) as one task. Each step gets `cx` with `session`,
  `ask`, `relay` and `label`; sessions it makes are labelled
  `workflow = <id>`. `cx.session` goes through `h7.sessions.create`, so it
  too refuses a mode in which the agent does not ask. The result is `{ status, output, error, steps, sessions }`.
  When a workflow ends other than `done`, its running sessions are
  interrupted; `close_sessions = true` closes them all, side by side and
  after `on_end` has run, so a backend slow to exit holds nothing up.
  `wf:cancel()`,
  `wf:wait()` and `wf:status()` control it. Example (a test fixture, from
  `crates/h7-plugin/tests/plugins/review-loop/init.luau`; H7 does not install
  it):

```lua
-- Test-only example (M7): implement in one session, review in another, hand
-- the findings back once. H7 does not ship or install it.
--
-- Three steps of one h7.workflow: an implementer session does the task; a
-- reviewer session gets the work as a relay (hop 1) and its findings go to
-- the implementer's inbox; the findings are taken from the inbox and relayed
-- back to the implementer once (hop 2), whose answer ends the loop.
local running = {}   -- origin session -> workflow

local function inbox(session)
    return h7.mailbox.open("review-loop", { scope = "project", session = session })
end

h7.command({
    name = "review-loop",
    description = "Implement a task, review it in another session, apply the findings once",
}, function(task, ctx)
    if task == "" then
        error({ code = "invalid_argument", message = "usage: /review-loop <task>" })
    end
    if running[ctx.session] then
        error({ code = "invalid_argument", message = "a review loop is already running for this session" })
    end
    local me = h7.sessions.get(ctx.session)
    local box = inbox(ctx.session)
    local wf = h7.workflow.run({
        name = "review-loop",
        steps = {
            { name = "implement", run = function(cx, input)
                local implementer = cx.session({ backend = me.backend, cwd = me.cwd, role = "implementer" })
                return { implementer = implementer, work = cx.ask(implementer, input) }
            end },
            { name = "review", run = function(cx, state)
                local reviewer = cx.session({ backend = me.backend, cwd = me.cwd, role = "reviewer" })
                local findings = cx.relay(state.implementer, reviewer,
                    "Review this work. List concrete findings, most important first:\n\n" .. state.work)
                box:post(state.implementer, { findings = findings }, { from = reviewer })
                return state
            end },
            { name = "fix", run = function(cx, state)
                local messages = box:take(state.implementer)
                if #messages ~= 1 then
                    error({ code = "failed", message = "expected one set of findings, found " .. #messages })
                end
                local m = messages[1]
                return cx.relay(m.from, state.implementer, "Apply these review findings:\n\n" .. m.body.findings)
            end },
        },
        on_end = function(result)
            running[ctx.session] = nil
            if result.status == "done" then
                ctx.notice("review-loop done: " .. result.output)
                return
            end
            local at = "?"
            for _, step in result.steps do
                if step.status ~= "done" then
                    at = step.name
                    break
                end
            end
            ctx.notice("review-loop " .. result.status .. " at " .. at, "warn")
        end,
    }, task)
    running[ctx.session] = wf
    ctx.notice("review-loop started: " .. wf.id)
end)

h7.command({ name = "review-stop", description = "Stop the review loop started from this session" }, function(_, ctx)
    local wf = running[ctx.session]
    if not wf then
        ctx.notice("no review loop is running for this session")
        return
    end
    wf:cancel()
    wf:wait()
end)

h7.command({ name = "review-inbox", description = "Count the findings waiting for a session" }, function(session, ctx)
    ctx.notice(inbox(ctx.session):count(session) .. " messages")
end)
```

- `h7.mailbox.open(name, opts)` gives an inbox per address with `post`,
  `take`, `peek`, `count` and `wait`. Inboxes are memory values, so they follow
  the memory scopes and limits of milestone 5.
- Current limits: workflows and tasks do not survive a plugin reload or a
  server restart; sessions a workflow made stay open unless `close_sessions`
  is set; relays between workflow sessions count hops like any other (at most
  4 per chain).

### Checked by hand

owner manual check: the real Claude CLI run of `/review-loop` and
`/review-stop` (two TUI sessions, relay lines in both transcripts, `h7 ls`
afterwards) needs a person at a terminal answering approvals, so it was not
run here. Against the fake backend the same flow is covered by
`crates/h7-plugin/tests/cooperation.rs`. Things to look at: that Claude's
answer to an interrupt ends the implementer's turn, and that the relay text
reaches Claude as one user message.

## What changed in milestone 9

- Profiles: `h7 profile init|status|clone|pull|push` keep the shareable files
  (`config.toml`, `plugins/`, `plugins.lock`, `registries.toml`) in a git
  repository at `<home>/profile`; machine-only state, approvals included,
  never travels.
- Plugin registries: `h7 registry add|remove|list|update|entry`; the default
  registry is the `h7-plugins/` folder of this repository (index files only).
- `h7 plugin search|install|update|remove|sync`: installs pinned to a commit
  and verified by checksum, recorded in `plugins.lock`, and approved again on
  every machine.
- The server writes a commented starter `config.toml` on first run.

## Current limits

- Registry indexes are not signed: trust is the registry's git host plus the
  pinned commit and checksum of every plugin.
- Plugin versions are `MAJOR.MINOR.PATCH` only: no pre-release versions.
- The server reads the profile location only at start (`h7 server restart`).

- Two real backends: Claude Code and Codex.
- No network API for plugins, and path grants are prefixes, not globs.
- The UI's command list refreshes on start, on `/help`, on Tab and when a
  plugin changes it.
- Enter, Esc, Ctrl+C, Tab, Shift+Tab, the arrows, PageUp/PageDown, Home, End,
  Backspace and Delete cannot be rebound.
- No syntax highlighting in code blocks or diffs.
- A transcript in the UI holds at most 10 000 items, and the UI has no key
  that jumps to its top: PageUp and the mouse wheel are the only way up.
- `h7 ls` does not show queued messages or pending approvals.
- Every session keeps its backend process running until it is closed (`/close`
  in the UI, `h7 close <id>`) or the server stops; nothing reaps idle
  sessions yet.
- `h7 server stop` suspends the sessions: the next server lists them as
  `suspended` and brings each back on its next message (Claude with
  `--resume`; `[sessions] resume = "eager"` respawns them all at start,
  `"off"` never). A turn the stop cut short ends in error; `/retry` sends it
  again. `h7 server stop --close` closes them for good, and `h7 ls --all`
  lists those too.
- The server's log is one file that is never rotated.
