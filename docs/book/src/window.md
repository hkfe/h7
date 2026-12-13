# Using the window

Bare `h7` opens a full-screen terminal window. It attaches to the session
most recently created in the current directory that has not exited, or to
the one named with `--session`. With no such session it shows the start
screen: the H7 logo, the version, backend, model and directory, and four
keys. Type a message and press Enter to start a session in the current
directory.

Like every command, the window starts the server if none is running.
Without a terminal (output to a pipe or a file) `h7` prints a pointer to
`h7 run` and exits with status 2.

## The screen

```text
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
- **The transcript**. Your messages are a full-width band with `▌`; the
  agent's text has a `•` and is rendered as Markdown (headings, lists,
  quotes, tables, code blocks, links).
- **The approval card** (only while a request waits), the command popup, or
  an inline picker (`/permissions`, `/model`, a plugin's `h7.ui.pick`).
- **Queued messages**: up to two rows of what you sent that still waits
  behind the running turn.
- **The status rule**: always there. It shows what the agent is doing while
  a turn runs, `↓ N lines below` when you scrolled up, and `n/m sessions`.
  Messages (a failed request, the `y/n` of `/close`) take its right side for
  a few seconds.
- **The input**: 1 to 8 rows. While the session's mode is bypass, a red
  `bypass` tag sits at its right, whatever plugins draw.
- **The status line**: nothing, unless a plugin fills it
  (`h7.ui.statusline`).

The window is made for 80x24 and up. A terminal smaller than 40 columns by 8
rows shows only `terminal too small`.

## Tool calls

Tool calls are a tree that folds itself. Each call is one row, `● Verb
subject`, with its result at the right (`2 lines`, `+2 −1`, `604 passed`). A
running call is open: a spinner, its elapsed time and the last lines of its
output (see [Live tool output and reasoning](live.md)). When the next call
starts, a finished one closes to its row. When the agent writes again, the
batch folds into one `● Worked` line. A failure stays open until a later run
of the same command passes. A click on a row opens or closes it; `ctrl+o`
opens everything, and again goes back to the automatic folding. Diffs are a
tinted block with line numbers.

The folding is set in `config.toml`:

```toml
[tools]
close = "next"            # when a finished call closes: "next" | "reply" | "never"
fold_batches = true       # fold a finished batch into one `Worked` line
keep_failures_open = true # a failure stays open until a rerun passes
keep_edits_open = false   # edits stay open, showing their diff
live_lines = 3            # lines of live output under a running call

[reasoning]
show = "fold"             # "fold" | "full" | "hide"
```

## Keys

The defaults are few; the rest is a command or a key you bind yourself.

| Key | What it does |
|---|---|
| Enter | Send the input (starts a session if there is none; queues while a turn runs). |
| Shift+Enter, Alt+Enter | New line in the input. |
| Esc | Close the popup; leave browse; interrupt the running turn; else clear the input. |
| Ctrl+C | Interrupt the running turn; when idle, press twice within 2 s to quit. |
| Tab | Complete a `/command`, its argument, or an `@` mention. |
| Shift+Tab | Next permission mode, skipping bypass. |
| Up, Down | Input history (or the row above or below in a multi-line input). |
| PageUp, PageDown, mouse wheel | Scroll the transcript; End goes back to the bottom. |
| Ctrl+O | Open every tool call and `Worked` line; again, back to the automatic folding. |
| Mouse click | Open or close the call clicked. |
| F1 | Help: the keys in use and the commands. |

Any other key is yours to bind, in a `[keys]` table of `config.toml` (see
[Configuration](configuration.md#keys)). A plugin's `h7.key` binding gets a
key only if your bindings and the defaults leave it free.

The mouse is captured, so selecting text takes Shift in most terminals
(Option on macOS Terminal and iTerm2). A paste of more than 5 lines or 1000
characters shows as one token, `[paste 1 · 120 lines]`, that Backspace
deletes whole and that is sent in full.

Quitting leaves the window's sessions running on the server. `h7`, `h7
attach` or another window in a second terminal picks them up again. Two
windows on the same session show the same transcript.

## Commands

A line is an H7 command only when its first word is the full name of a
command H7 knows. Anything else, such as `/usr/bin is missing` or the
agent's own `/compact`, is sent to the agent unchanged; there is no `//`
escape. Tab completes a name, and Enter on a half-typed name sends the line
as a message.

| Command | What it does |
|---|---|
| `/help` | The keys and every command available. |
| `/model [name]` | Switches the model. Without a name, an inline picker of the backend's models. |
| `/permissions [mode]` | Switches the permission mode. Without a name, an inline picker of the backend's modes. |
| `/retry` | Sends the last message that ended in error again (see [Resume](resume.md)). |
| `/sessions` | The session switcher. |
| `/new` | A new session in the current directory. |
| `/close` | Closes this session (asks `y/n`). |
| `/panels` | Focuses the next plugin panel; Esc returns to the input. |
| `/jobs` | The plugins' durable jobs, with state, plugin and age; Enter shows one, `c` cancels it after `y/n` (see [Long work](plugins/jobs.md)). |
| `/plugins` | Manages plugins in two tabs (Tab switches). **Installed**: each plugin with its state (loaded, needs approval, disabled, failed and why), version, commands and an available update; Enter shows its details (description, permissions in plain words, commands, tools, source), `a` approves after showing every permission and asking `y/n`, `e`/`d` enable or disable, `u` updates (new permissions ask again), `r` removes after `y/n`. **Browse**: the plugins of your registries, installed ones marked; `/` filters, Enter shows details, `i` installs and then asks for the approval. `R` fetches the registries again. See [Managing plugins](plugins/writing.md#managing-plugins). |
| `/tell <session\|@role> <text>` | Sends a message to another session (see [AgentTunnel](tunnel.md)). |
| `/inbox` | The messages waiting in this session. |
| `/tunnel` | Recent messages between sessions; `/tunnel accept open\|ask\|closed` sets this session's policy. |
| `/<name> [args]` | A command a plugin added (see [Plugins](plugins/index.md)). |

`/model`, `/permissions` and `/retry` are the server's built-ins and `/help`
is built in too: no plugin can take their names. A switch does not restart
the session. See [Backends](backends.md#switching-model-and-mode), and
[Permissions and modes](permissions.md) before choosing a mode that never
asks. On a server started with `H7_DISABLE_PLUGINS=1`, input goes to the
agent unchanged, slash and all.

Typing `@` completes a file under the session's directory, and items from
plugins' mention providers (see [Input hooks](plugins/input.md)).

## Sending while the agent works

A session works on one message at a time. Every message, from any window or
from `h7 send`, gets a turn number and is answered in order. A message sent
while a turn is running waits on the server, so Enter never has to wait for
the agent.

- The session counts as `running` until its queue is empty.
- Esc or Ctrl+C interrupts the turn in progress only; queued messages stay
  queued and run next.
- If the session exits, the running turn and every queued one end in error
  with `session exited`.

## Approvals

When the agent asks permission before it acts, a card shows above the input
(`Permission needed`, then `Allow Claude to run ls?`):

| Key | Effect |
|---|---|
| `y` | Allow. |
| `n` or Esc | Deny. |
| `v` | Show or hide the request's whole input, pretty-printed. |

The card is built so that typing cannot answer it by accident:

- **Enter never allows.** A message being typed when the card appears cannot
  answer it.
- **A one-second guard.** `y`, `n`, Esc and `v` do nothing until one second
  has passed without typing since the request appeared; a bar shows the
  time left. Letters typed meanwhile go into the input.
- Other typing and pastes go on into the input while the card is up (Enter
  does not send meanwhile). PageUp/PageDown, and keys bound to `sessions`,
  still work.

The request reaches every client attached to the session. The first answer
wins, from any window or from `h7 approve`, and clears the card everywhere.
Interrupting the turn, or the session exiting, denies every approval still
pending. See [Permissions and modes](permissions.md).

When the agent asks you a question (Claude Code's `AskUserQuestion`), an
inline picker opens instead: the question, its options and `Other…` for a
typed answer.

## Plugin approvals and keys

A plugin that asks for permissions (see [plugin.toml and permissions](plugins/manifest.md))
does not run until you approve. While one is waiting, a card shows the
plugin's name and what it asks for: `a` approves, `d` denies, `Esc` decides
later (`h7 plugin approve <name>` still works).

Plugins can bind keys to their own commands with `h7.key`. Bound keys work
in every window, and the F1 help lists them. No key can be bound to a
built-in command.

## Plugin panels

Plugins can add a sidebar at the right edge (shown when the terminal is at
least 80 columns wide), rows above the input, overlays, toasts, the top bar
and the status line. Every panel's title carries the name of the plugin that
owns it, and a plugin's own items in the transcript sit under a
`[plugin/name]` line behind a `│` gutter, so neither can pass for H7, you or
the agent. An overlay takes the keys at once; Esc cancels it, and **Ctrl+C**
cancels it too and still interrupts the turn or quits. See
[Plugin UI](plugins/ui.md).

## Session switcher

**`/sessions`** opens the list of sessions on the server. A session with a
`role` label shows it; a suspended session shows `⏸ suspended`; unread
AgentTunnel messages show as `✉2` and a session waiting on another as
`→3f2a`.

| Key | Effect |
|---|---|
| Up/Down, `k`/`j` | Move the selection. |
| Enter | Switch to the selected session. |
| `/` | Filter by id, directory or model. |
| `n` | Start a new session. |
| `x` | Close the selected session. |
| Esc | Go back (it clears a filter first). |

## Themes and glyphs

Colours come in a dark and a light variant, chosen by `--theme dark|light`,
else `H7_THEME`, else `COLORFGBG`, else dark. Themes are TOML files,
`<home>/themes/<name>.toml`, picked by `theme = "<name>"` at the top of
`config.toml`; the built-in `ember` is the default. `h7 theme list` lists
them and `h7 theme dump [NAME]` prints every token, ready to edit. The window
reloads a theme file or `config.toml` when it changes. With `--no-color` or
`NO_COLOR` nothing is coloured.

Every glyph is one cell wide and has an ASCII form, used with `--ascii`,
`H7_ASCII=1` or `TERM=linux`.

## Idle screensaver

After `--idle-secs` seconds without input (300 by default; `0` turns it off)
the window shows Conway's Game of Life over the whole screen, with one
caption: how many sessions there are, and how many are at work or waiting
for an approval, kept up to date while it shows. Any key, mouse movement,
paste or the terminal regaining focus brings the window back; that key is
not typed into the input. Sessions keep running meanwhile, and the screensaver never
starts while an approval of the session on screen is waiting.

`h7 screensaver` runs the same animation on its own.

## Limits

- A transcript in the window keeps at most 10 000 items. Past that the
  oldest 1 000 are dropped and a line at the top says how many. The server's
  record is not cut: `h7 attach <id>` replays all of it.
- No syntax highlighting in code blocks or diffs.
- If the server stops while the window is open, the window tries to
  reconnect for 10 s (`reconnecting` in the status rule), then shows `server
  connection closed — press any key to quit`.
