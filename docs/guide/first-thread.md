---
title: Your first thread
order: 2
description: Start H7, talk to your agent, answer approvals, and come back to a chat later.
---

First sign in to your agent CLI once, in its own terminal: for Claude Code, run `claude` and follow its sign-in. H7 uses that login; there are no H7 accounts to make first ([Several accounts](accounts.md) is only for a second login).

In the folder you want to work in:

```commands
h7                 a new chat in this folder
h7 --continue      the newest chat in this folder
h7 --resume        pick a chat (Claude Code's and H7's alike)
h7 --resume <id>   continue that chat
h7 stop            stop the server
```

![The H7 window after one turn. The top bar shows the chat's title, Refuse tokens at exp, and the git branch fix/token-expiry. Claude searches for payload.exp, reads src/auth/token.ts, changes the check from greater-than to greater-or-equal, adds a test, and runs bun test test/auth: 14 tests pass. At the bottom, the input box and the status line: accept edits, opus 5.5, 25% context, $0.38](../images/guide/chat.png "A chat after one turn: each tool call is one line with its result on the right, and every edit shows its diff.")

If the agent cannot start (its CLI is not installed, is too old, or is turned off), the start screen says so, with the server's reason and what to do, before you type; `/model` says the same when there are no models to choose. [Troubleshooting](troubleshooting.md) has each message.

## One server, many windows

The first `h7` starts `h7-server`. It owns every chat and keeps running after windows close, until `h7 stop`. Close the terminal and the turn keeps going; open the chat again, from any number of windows at once, and you see it live.

Open windows ride out a restart or crash: they reconnect, starting the server again if needed, and reopen their chats. A thread left with no window for 30 minutes goes dormant: its `claude` stops, it stays listed, and it resumes when used.

## Each thread's environment

In H7 0.6 a thread runs with the server's environment, which the server inherits from the shell that started it: that shell's `PATH`, Python venv or conda env, Node version and every other variable reach every thread. The window that opens a thread sends none of its own, and `H7_ENV_ALLOW` and `.h7/env.toml` are not read. To give threads a different toolchain or more variables, stop the server (`h7 stop`) and run `h7` again from a shell that has them.

## Nothing to migrate

H7 keeps no copy of your chats. It lists Claude Code's own sessions, so `h7 --resume` opens any Claude Code chat and Claude Code's `/resume` sees H7's. Your settings, `CLAUDE.md`, MCP servers, slash commands and skills apply.

H7 runs Claude non-interactively, which skips Claude Code's own "Do you trust this folder?" check, so H7 asks instead. Until you trust a folder that has its own `.claude/settings.json`, `.claude/settings.local.json` or `.mcp.json`, Claude runs there with only your user settings and no MCP servers.

## Approvals and questions

When Claude asks to run a tool, a box takes the input's place:

- `1` (or `y`) allows, this once;
- when Claude offers it, the next options allow and stop asking for that command: for this session, in this folder, or everywhere;
- the last option (or `n`, or Esc) says no. For the main agent's own request it stops the turn, so you can say what to do instead; a subagent's no stops nothing else, and the turn and the other subagents go on;
- `e` edits the input first.

![Claude has split a task across three agents. Agent 2, audit sessions, asks to run bun test. A box titled Bash command takes the input's place and offers five answers: Yes; Yes, and don't ask again for bun test this session, in this folder, or everywhere; and No, and tell it what to do differently. The status line counts 1 running and 1 waiting](../images/guide/approval.png "A subagent asks: the box names the agent, and the last answer, or Esc, says no.")

Questions use the same box: the options by number, `Other` to type your own answer, Tab and Shift+Tab between questions, then a review.

## Every thread

`ctrl+b` opens the Threads list, full window: every thread on the server, this window's, other windows', dormant ones and background ones, under their folders. Each row says in words what the thread is doing (`working`, `waiting on you`, `idle`, `asleep`), the coding agent when it is not Claude Code, `here` for this window's, and how long ago it last moved. This window's thread comes first, then the ones waiting for an answer that no window shows, the longest wait first, then the rest by last activity; dormant ones come last, dimmed. Each thread's subagents sit indented under it, with what they ask or are doing; finished ones fold into one row that Enter unfolds. Enter opens a thread, or a subagent's transcript; Esc comes back. When threads no window shows wait for you, the status line says `◆ 2 need you` and `ctrl+n` opens the one that has waited longest.

![The threads list. The chat Refuse tokens at exp, open here, asks to run Bash bun test. Under it, its subagents: audit sessions asks for the same command, audit webhooks is reading src/webhooks.ts, and 1 done](../images/guide/threads.png "The threads list: this window's chat is first, with its subagents under it.")
