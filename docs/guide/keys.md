---
title: Keys
order: 3
description: The keys of the input, the chat, approvals and the command menu.
---

`?` on an empty input lists the keys.

## The input

| Key | What it does |
| --- | --- |
| Enter | send (while Claude works, it is queued) |
| Ctrl+Enter | steer: add it to the running turn while the main agent waits on an approval, where the CLI takes that; else it goes first in the queue. It needs a terminal that reports Ctrl+Enter apart from Enter (the kitty keyboard protocol); in one that does not, Ctrl+Enter makes a new line |
| Shift+Enter, Ctrl+J | a new line |
| Up, Down | recall what you sent |
| Esc | stop the turn |
| Ctrl+C | stop the turn, clear the input, or quit |
| Ctrl+V (Alt+V on Windows) | paste the clipboard's image as an `[Image #1]` chip |
| `@` | complete paths in the folder |
| `/` | the command menu |

Pasting or dropping an image file adds it as a chip; any other file goes in as `@path`. Backspace removes a chip whole, and a message recalled with Up keeps its images.

## The chat

| Key | What it does |
| --- | --- |
| Ctrl+R | the chat list |
| PageUp, PageDown, Ctrl+Up, Ctrl+Down, the wheel | scroll |
| Ctrl+End | back to the bottom |
| Ctrl+O, a click | unfold tools |
| drag | select and copy chat text (Shift+drag: the terminal's own selection) |
| Ctrl+B | the threads list |
| Ctrl+T | the plan |
| Ctrl+N | the thread that has waited longest for you |

On the home screen, Up, Down and Enter open a recent chat.

## Commands

`/` opens the command menu: H7's own (`/clear`, `/model <name>`, `/mode <mode>`, `/resume`, `/rename <name>`, `/pin`, `/unpin`, `/plugin`, `/help`, `/quit` and `/version`), your plugins', your Claude commands and skills, and the CLI's own, such as `/compact`. Anything H7 does not know goes to Claude as typed. When a plugin's command has the same name as a Claude command (a plugin's `/usage` and Claude Code's), the menu lists both: typed, the name runs the plugin's; pick Claude's row (with Enter, or Tab to add arguments) and it goes to Claude.

`/version` shows H7's version, the system and the chat's model, mode and state: paste it into a bug report.
