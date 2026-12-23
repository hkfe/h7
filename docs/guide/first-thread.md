---
title: Your first thread
order: 2
description: Start H7, talk to Claude, answer approvals, and come back to a chat later.
---

In the folder you want to work in:

```commands
h7                 a new chat in this folder
h7 --continue      the newest chat in this folder
h7 --resume        pick a chat (Claude Code's and H7's alike)
h7 --resume <id>   continue that chat
h7 stop            stop the server
```

![The H7 window after one turn. The top bar shows the chat's title, Refuse tokens at exp, and the git branch fix/token-expiry. Claude searches for payload.exp, reads src/auth/token.ts, changes the check from greater-than to greater-or-equal, adds a test, and runs bun test test/auth: 14 tests pass. At the bottom, the input box and the status line: accept edits, opus 5.5, 25% context, $0.38](../images/guide/chat.png "A chat after one turn: each tool call is one line with its result on the right, and every edit shows its diff.")

## One server, many windows

The first `h7` starts `h7-server`. It owns every chat and keeps running after windows close, until `h7 stop`. Close the terminal and the turn keeps going; open the chat again, from any number of windows at once, and you see it live.

Open windows ride out a restart or crash: they reconnect, starting the server again if needed, and reopen their chats. A thread left with no window for 30 minutes goes dormant: its `claude` stops, it stays listed, and it resumes when used.

## Each thread's environment

A thread runs Claude in the toolchain of the shell that opened it, not the one that started the server: its `PATH`, Python venv or conda env, Node version (nvm, Volta, fnm), and Go, Rust and Java settings. Nothing else of that shell is sent, so its secrets stay there; to keep more variables, name them in `H7_ENV_ALLOW` (`export H7_ENV_ALLOW=AWS_PROFILE,KUBECONFIG`). Threads are not isolated from the server, though: only the variables named here (and in `H7_ENV_ALLOW`) come from the thread's shell, and every other variable the server inherited from the window that started it reaches every thread. The thread keeps its environment while it sleeps and across server restarts, and background sessions and forks it starts get it too. `CLAUDE_CONFIG_DIR`, `HOME` and `USERPROFILE` always stay the server's, so Claude keeps its chats and login. The thread keeps the Node version the shell had when it opened the thread, even after `fnm use`, `nvm use` (nvm-windows) or a new Volta default (with its npm pin); a project that pins its Node for Volta gets that one.

A folder can add to it in `.h7/env.toml`, read once you trust the folder (H7 asks):

```toml
path = ["node_modules/.bin"]   # first on PATH, from the folder

[vars]
RUST_LOG = "debug"
```

`/info` shows the thread, its folder and its environment.

## Nothing to migrate

H7 keeps no copy of your chats, unless you let `/search` index them ([`/search purge`](plugins.md#search-and-its-index) deletes the index). It lists Claude Code's own sessions, so `h7 --resume` opens any Claude Code chat and Claude Code's `/resume` sees H7's. Your settings, `CLAUDE.md`, MCP servers, slash commands and skills apply.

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

`ctrl+b` lists every thread on the server: this window's, other windows', dormant ones and background ones. This window's thread comes first, then the ones waiting for an answer that no window shows, the longest wait first, then the rest by last activity; dormant ones come last, dimmed. Each thread's subagents sit under it, with what they ask or are doing. Enter opens a thread, or a subagent's transcript; Esc comes back. When threads no window shows wait for you, the status line says `◆ 2 need you` and `ctrl+n` opens the one that has waited longest. `ctrl+t` shows the plan.

![The threads list. The chat Refuse tokens at exp, open here, asks to run Bash bun test. Under it, its subagents: audit sessions asks for the same command, audit webhooks is reading src/webhooks.ts, and 1 done](../images/guide/threads.png "The threads list: this window's chat is first, with its subagents under it.")
