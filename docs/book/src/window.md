# Using the window

Bare `h7` opens a full-screen terminal window. It attaches to the session
most recently created in the current directory that has not exited, or to
the one named with `--session`. With no such session it shows an empty
screen: type a message and press Enter to start one.

Like every command, the window starts the server if none is running.
Without a terminal (output to a pipe or a file) `h7` prints a pointer to
`h7 run` and exits with status 2.

## The screen

```text
 > user text
 assistant text, wrapped to the width
 ⏵ tool name (kind)  one-line summary of its input
 · notice (from H7 or a plugin)
 ✗ tool error, first line
 Allow shell: echo hi ?  [y] allow  [n] deny  [v] ...      (only while one is pending)
 › the input, 1 to 8 rows
 ● a1b2c3  claude · opus  running  +2 queued  1.2k↑ 3.4k↓ $0.04      2/3 sessions   F1 help
```

- The **transcript** fills the screen above the input.
- A **tool call** shows the agent's name for the tool and, in parentheses,
  its kind: `read`, `edit`, `shell`, `search`, `web` or `plugin`. A tool of
  kind `other` shows its name only.
- **Notices** come from H7 or a plugin: `info` and `warn` show as `·` lines,
  `error` as a `✗` line.
- The **status line** shows the session id, backend and model, its state,
  queued messages, tokens and cost so far, plugin status segments, and which
  of how many sessions this is. A message (a failed request, the `y/n`
  question of `/close`) takes its place while it is shown.

A terminal smaller than 40 columns by 8 rows shows only `terminal too small`.

## Keys

The defaults are few; the rest is a command or a key you bind yourself.

| Key | What it does |
|---|---|
| Enter | Send the input (starts a session if there is none). |
| Shift+Enter, Alt+Enter | New line in the input. |
| Esc | Interrupt the running turn; if idle, clear the input. |
| Ctrl+C | Interrupt the running turn; when idle, press twice within 2 s to quit. |
| PageUp, PageDown, mouse wheel | Scroll the transcript; End goes back to the bottom. |
| Up, Down | Input history (or the line above or below in a multi-line input). |
| Tab | Complete a `/command`, its argument or an `@file`. |
| Shift+Tab | Next permission mode, skipping bypass. |
| Ctrl+O | Open every tool call; again, back to the automatic folding. |
| F1 | Help: the keys in use and the commands, on screen. |

The window's own commands: `/sessions` (the session switcher), `/new` (a new
session in the current directory), `/close` (close this session, asks `y/n`),
`/panels` (focus the next plugin panel), `/jobs` (the plugins' durable jobs:
Enter shows one, `c` cancels it after `y/n`) and `/help`.

Any other key is yours to bind, in a `[keys]` table of `config.toml` (see
[Configuration](configuration.md#keys)). A plugin's `h7.key` binding gets a key
only if your bindings and the defaults leave it free.

Pasted text goes into the input, line breaks included.

Quitting leaves the window's sessions running on the server. `h7`, `h7
attach` or another window in a second terminal picks them up again. Two
windows on the same session show the same transcript.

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

When the agent asks permission before it acts, the request shows as a bar
above the input:

```text
 Allow Write: notes.txt ?  [y] allow  [n] deny  [v] ...
```

| Key | Effect |
|---|---|
| `y` | Allow. |
| `n` or Esc | Deny. |
| `v` | Show or hide the request's whole input, pretty-printed. |

The bar is built so that typing cannot answer it by accident:

- **Enter never allows.** A message being typed when the bar appears cannot
  answer it.
- **A one-second guard.** `y`, `n`, Esc and `v` do nothing until one second
  has passed without typing since the request appeared. Letters typed
  meanwhile go into the input, so a `y` in the middle of a word never
  answers.
- Other typing and pastes go on into the input while the bar is up (Enter
  does not send meanwhile). PageUp/PageDown, and keys bound to `sessions`, still work.

The request reaches every client attached to the session. The first answer
wins, from any window or from `h7 approve`, and clears the bar everywhere.
Interrupting the turn, or the session exiting, denies every approval still
pending. See [Permissions and modes](permissions.md) for what each backend
asks about.

## Commands

Input that starts with `/` runs an H7 command, not a message.

| Command | What it does |
|---|---|
| `/help` | Shows the keys and every command available. |
| `/model [name]` | Switches the session's model. Without a name, lists the models the backend offers. |
| `/mode [name]` | Switches the session's permission mode. Without a name, lists the modes the backend offers. |
| `/<name> [args]` | A command a plugin added (see [Plugins](plugins/index.md)). |

`/help`, `/model` and `/mode` are built in; no plugin can take their names.
A switch does not restart the session. See [Backends](backends.md#switching-model-and-mode)
for what each backend offers, and [Permissions and modes](permissions.md)
before choosing a mode that never asks.

Tab completes a command's name, and its arguments where the command declares
them (models and modes for `/model` and `/mode`). A name that is not a command is an error
(`unknown command: /name`) and nothing reaches the agent, even with no
plugin installed.

To send a line that starts with a slash to the agent, such as the agent's
own `/compact`, type two: `//compact` sends `/compact` as it is. On a server
started with `H7_DISABLE_PLUGINS=1`, input goes to the agent unchanged,
slash and all.

## Plugin approvals and keys

A plugin that asks for permissions (see [plugin.toml and permissions](plugins/manifest.md))
does not run until you approve. While one is waiting, a bar shows the
plugin's name and what it asks for: `a` approves, `d` denies, `Esc` decides
later (`h7 plugin approve <name>` still works).

Plugins can bind keys to their own commands with `h7.key`: `ctrl+`, `alt+` or
`shift+` before a letter or digit, or `f1` to `f12`. Bound keys work in every
window, and the F1 help lists them. No key can be bound to `/help`, `/model`
or `/mode`.

## Plugin panels

Plugins can add panels to the window: a sidebar at the right edge (shown when
the terminal is at least 80 columns wide), rows above the input, overlays and
toasts. Every panel's title carries the name of the plugin that owns it, and
a plugin's own items in the transcript sit under a `[plugin/name]` line behind
a `│` gutter, so neither can pass for H7, you or the agent.

- **`/panels`** (or a key bound to `focus_panels`) focuses the next panel; Up, Down, PageUp, PageDown and Enter work in
  its list, picker or table; **Esc** returns to the input.
- An overlay takes the keys at once; Esc cancels it. **Ctrl+C** cancels it
  too and still interrupts the turn or quits, so an overlay can never keep
  you from either.

See [Plugin UI](plugins/ui.md).

## Session switcher

**`/sessions`** opens the list of sessions on the server. A session with a `role`
label (set by a plugin, for example `implementer` or `reviewer`) shows it in
the list.

| Key | Effect |
|---|---|
| Up/Down, `k`/`j` | Move the selection. |
| Enter | Switch to the selected session. |
| `n` | Start a new session. |
| `x` | Close the selected session. |
| Esc | Go back. |

## Idle screensaver

After `--idle-secs` seconds without input (300 by default; `0` turns it off)
the window shows the animated H7 logo in place of the transcript. Its colours
follow the time of day: indigo at night, rose and gold at dawn, cyan and mint
by day, pink and amber at dusk. Any key, mouse movement, paste or the
terminal regaining focus brings the window back; that key is not typed into
the input. Sessions keep running meanwhile, and the screensaver never starts
while an approval of the session on screen is waiting.

`h7 screensaver` runs the same animation on its own.

## Limits

- A transcript in the window keeps at most 10 000 items. Past that the
  oldest 1 000 are dropped and a line at the top says how many. The server's
  record is not cut: `h7 attach <id>` replays all of it.
- Text shows as plain wrapped text: no Markdown rendering, no syntax
  highlighting, no diffs (see below).
- If the server stops while the window is open, the transcript stays on
  screen with `server connection closed — press any key to quit`.

## The redesigned window

> **Coming in v0.** The window is being redesigned. What follows is the
> design, not current behaviour.

- **The conversation owns the screen.** No header bar; a small session card
  at the top of a transcript, and a bottom stack of a rule, the input and a
  footer.
- **One row per tool call**, with a state glyph (`✓` done, `✗` failed, `■`
  interrupted, a spinner while running), a verb from the tool's kind
  ("Running", "Ran", "Edited") and a right-aligned duration. Output is
  collapsed by default: **Ctrl+O** expands everything, a click opens one
  item (a key bound to `browse` selects them one by one).
- **Inline diffs** for edits, Markdown rendering, and the failure reason of a
  failed command on its own row.
- **An approval card** docked above the input, with key chips and a visible
  guard bar during the one-second guard. Every safety rule above stays.
- **A working indicator** inside the rule above the input, so nothing moves
  when a turn starts or ends.
- **A slash popup** with fuzzy matching and argument completion, history
  search and readline editing keys you can bind.
- **A time-of-day accent**: the accent colour follows the screensaver's
  palette, cyan at noon and coral at dusk. Every semantic colour (ok, warn,
  error) is fixed, and every state also has a glyph or a word, so
  `--no-color` loses nothing. An ASCII glyph set is used on terminals
  without Unicode.
