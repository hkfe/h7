---
title: Keys
order: 3
description: The keys of the input, the chat, approvals and the command menu.
---

`?` on an empty input shows the main keys. `/help` lists them all, with your plugins' keys.

## The input

| Key | What it does |
| --- | --- |
| Enter | send (while Claude works, the message is queued) |
| Ctrl+Enter | while Claude works: put the message first in the queue (some terminals cannot send this key) |
| Shift+Enter, Ctrl+J | a new line |
| Up, Down | recall what you sent, or pick a queued message |
| Esc | stop the turn |
| Ctrl+C | copy the selection, stop the turn, clear the input, or quit (press it twice) |
| Ctrl+D | quit, on an empty input |
| Ctrl+V (Alt+V on Windows) | paste the clipboard's image as an `[Image #1]` chip |
| `@` | complete paths in the folder |
| `/` | the command menu |

Pasting or dropping an image file adds it as a chip; any other file goes in as `@path`. Backspace removes a chip whole.

## Queued messages

Messages you send while Claude works wait above the input. Press Up on an empty input to pick one:

| Key | What it does |
| --- | --- |
| Enter | edit it |
| `s` | send it next |
| Shift+Up, Shift+Down | move it |
| Delete | remove it |
| Esc | leave the queue |

Stopping a turn with Esc pauses the queue.

## The chat

| Key | What it does |
| --- | --- |
| Ctrl+R | the chat list; type to filter it |
| Ctrl+B | the threads list |
| Ctrl+N | the thread that has waited longest for you |
| Ctrl+T | the plan |
| PageUp, PageDown, Ctrl+Up, Ctrl+Down, the wheel | scroll |
| Ctrl+Home, Ctrl+End | go to the top or the bottom |
| Ctrl+O | the newest tool's whole input and output (an approval's, when one waits); Left and Right step through the tools |
| Alt+O, a click | unfold tools |
| Esc, when idle with an empty input | move through the chat with `j` and `k`; Enter opens a row, Esc leaves |
| drag | select and copy chat text (Shift+drag: the terminal's own selection) |

On the home screen, Up, Down and Enter open a recent chat, and so do Alt+1, Alt+2 and so on.

After five idle minutes a screensaver fills the window; any key ends it. To move or remove a plugin's key, such as Ctrl+B, see [Configuration](config.md#keys).

## Approvals

| Key | What it does |
| --- | --- |
| `1` or `y` | allow, this once |
| `2` and up | the other answers, as numbered |
| `n`, Esc | say no |
| `e` | edit the input first |
| Up, Down, Enter | choose an answer |

## Commands

`/` opens the command menu. It lists H7's commands, your plugins', your Claude commands and skills, and Claude Code's own, such as `/compact`. Tab completes a name; Enter runs it.

| Command | What it does |
| --- | --- |
| `/clear` | start a new chat in this folder |
| `/resume` | open another chat |
| `/model`, `/mode` | choose the model and effort, or the permission mode |
| `/rename`, `/pin`, `/unpin` | name this chat, or keep it at the top of the chat list |
| `/fork` | branch this thread into a new chat |
| `/wt` | start a thread in a git worktree, or list and remove worktrees |
| `/group`, `/tag` | group the threads list, or tag this chat |
| `/backend` | choose the coding agent: [Codex](install.md#codex-experimental) and others |
| `/usage` | tokens, costs and your plan's limits |
| `/plugins` | see, update, and turn plugins on or off |
| `/dispatch` | report a problem and have an agent fix it (see [Troubleshooting](troubleshooting.md#reporting-a-problem)) |
| `/info` | this thread, its folder and its environment |
| `/version` | H7's version and details for a bug report |
| `/help`, `/quit` | the keys and commands; leave H7 |

When a plugin and Claude Code have a command of the same name, the plugin's runs. Claude Code's is still there as `/claude:name`: `/usage` shows H7's screen, and `/claude:usage` sends Claude `/usage`. H7's own `/help`, `/quit`, `/version`, `/info` and `/plugin` have no such twin.
