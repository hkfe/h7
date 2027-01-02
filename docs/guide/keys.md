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
| Ctrl+C | copy the selection, stop the turn, clear the input, or quit (press it twice) |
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
| Ctrl+O | the newest tool's whole input and output in the pager (an approval's, when one waits); Left and Right step through the tools |
| Alt+O, a click | unfold tools |
| drag | select and copy chat text (Shift+drag: the terminal's own selection) |
| Ctrl+B | the threads list (the action `actions.threads`) |
| Ctrl+T | the plan (the action `actions.plan`) |
| Ctrl+N | the thread that has waited longest for you |

On the home screen, Up, Down and Enter open a recent chat.

A plugin's keys (its `[keys.<name>]`) work in the chat and the input. A plugin key that one of H7's keys already has, Ctrl+B and Ctrl+T included, does nothing: H7's key wins. `/help` lists the plugins' keys under H7's.

`[keys]` in your `config.toml` moves or removes a plugin's keys, and a key you bind there wins over a plugin's default. A chord that starts with a key H7 keeps is left out: [Configuration](config.md#keys) lists those keys.

## Commands

`/` opens the command menu: H7's own (`/clear`, `/model <name>`, `/mode <mode>`, `/resume`, `/settings`, `/rename <name>`, `/pin`, `/unpin`, `/plugin`, `/help`, `/quit` and `/version`), your plugins', your Claude commands and skills, and the CLI's own, such as `/compact`. A name H7 and your plugins do not have goes to Claude. When one of H7's or a plugin's commands has the same name as a Claude command (`/clear`, a plugin's `/usage`), the menu lists Claude's as `/claude:name`: typed, `/usage` runs the plugin's, and `/claude:usage` sends Claude `/usage`. `/claude:name` works for any Claude command, typed or picked, arguments included, unless something is itself named `claude:name` (a skill, say): then that runs, and Claude's row is listed as `/name`, to pick. H7's `/help`, `/quit`, `/version` and `/plugin` stand in for Claude's: `/claude:help` and the like are refused, not sent.

`/settings` (or `alt+s`) opens the settings: H7's own (thinking summary, reduced motion, history sent on a move) and every installed plugin's. With a thread open, `ctrl+t` saves an edit for that chat only; `ctrl+s` saves it everywhere.

With an older h7-server, which gives no `claude:` names, Claude's row is listed under the plugin's with the same name: pick it (with Enter, or Tab to add arguments) and it goes to Claude.

`/version` shows H7's version, the system and the chat's model, mode and state: paste it into a bug report.
