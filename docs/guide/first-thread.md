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
