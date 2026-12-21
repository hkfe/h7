---
title: Your first thread
order: 2
description: Start H7, talk to Claude, answer approvals, and come back to a chat later.
---

In the folder you want to work in:

```
h7                 a new chat in this folder
h7 --continue      the newest chat in this folder
h7 --resume        pick a chat (Claude Code's and H7's alike)
h7 --resume <id>   continue that chat
h7 stop            stop the server
```

## One server, many windows

The first `h7` starts `h7-server`. It owns every chat and keeps running after windows close, until `h7 stop`. Close the terminal and the turn keeps going; open the chat again, from any number of windows at once, and you see it live.

Open windows ride out a restart or crash: they reconnect, starting the server again if needed, and reopen their chats. A thread left with no window for 30 minutes goes dormant: its `claude` stops, it stays listed, and it resumes when used.

## In a browser

`h7 web` serves the web client on this machine and prints its link:

```
h7 web             prints H7 web: http://127.0.0.1:7700/#token=...
h7 web --open      opens the link in your browser too
h7 web --port N    listens on N (by default 7700, else the first free of 7701 to 7709)
```

The page is one more window on the same server: the same chats, live, in your H7 theme. New chats start in the folder you ran `h7 web` in. It listens on 127.0.0.1 only, and the token in the link is made for this run: anyone with the link can use your H7, so keep it to yourself. A new `h7 web` makes a new one. Ctrl+C stops it; the server and its chats keep running.

## Nothing to migrate

H7 keeps no copy of your chats. It lists Claude Code's own sessions, so `h7 --resume` opens any Claude Code chat and Claude Code's `/resume` sees H7's. Your settings, `CLAUDE.md`, MCP servers, slash commands and skills apply.

H7 runs Claude non-interactively, which skips Claude Code's own "Do you trust this folder?" check, so H7 asks instead. Until you trust a folder that has its own `.claude/settings.json`, `.claude/settings.local.json` or `.mcp.json`, Claude runs there with only your user settings and no MCP servers.

## Approvals and questions

When Claude asks to run a tool, a box takes the input's place:

- `1` (or `y`) allows;
- `2` allows and stops asking for the rest of the session, when Claude offers it;
- the last option (or `n`, or Esc) says no and stops the turn, so you can say what to do instead;
- `e` edits the input first.

Questions use the same box: the options by number, `Other` to type your own answer, Tab and Shift+Tab between questions, then a review.

## Every thread

`ctrl+b` lists every thread on the server: this window's, other windows', dormant ones and background ones. The ones that need you come first, with what they ask, and each thread's subagents sit under it. Enter opens a thread, or a subagent's transcript; Esc comes back. When threads no window shows wait for you, the status line says `◆ 2 need you` and `ctrl+n` opens the one that has waited longest. `ctrl+t` shows the plan.
