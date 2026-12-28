---
title: Your first thread
order: 2
description: Start H7, talk to Claude, answer approvals, and come back to a chat later.
---

In the folder you want to work in:

```commands
h7                 a new chat in this folder
h7 --continue      the newest chat in this folder (or -c)
h7 --resume        pick a chat (Claude Code's and H7's alike)
h7 --resume <id>   continue that chat
h7 stop            stop the server
```

![The H7 window after one turn. The top bar shows the chat's title, Refuse tokens at exp, and the git branch fix/token-expiry. Claude searches for payload.exp, reads src/auth/token.ts, changes the check from greater-than to greater-or-equal, adds a test, and runs bun test test/auth: 14 tests pass. At the bottom, the input box and the status line: accept edits, opus 5.5, 25% context, $0.38](../images/guide/chat.png "A chat after one turn: each tool call is one line with its result on the right, and every edit shows its diff.")

Type what you want done and press Enter. `/model` picks the model, and `/mode` how much Claude may do without asking. The line at the bottom shows the mode, the model, how full the context is and the cost. [Keys](keys.md) lists the rest.

## One server, many windows

The first `h7` starts `h7-server` in the background. It runs every chat and keeps going after windows close, until `h7 stop`. Close the terminal and the turn goes on; open the chat again, from any number of windows at once, and you see it live.

If the server crashes, open windows start it again and reopen their chats. A thread left idle with no window for 30 minutes goes dormant: its `claude` stops, it stays listed, and it resumes when used.

## Each thread's environment

Each thread runs Claude with the tools of the shell that opened it: its `PATH`, Python venv or conda env, Node version (nvm, Volta, fnm), and Go, Rust and Java settings. The thread keeps them while it sleeps and across server restarts, even if you change the Node version in that shell later.

- **To pass on more variables**, name them in `H7_ENV_ALLOW` before you start `h7`: `export H7_ENV_ALLOW=AWS_PROFILE,KUBECONFIG`.
- **Threads are not isolated from the server.** Every other variable comes from the shell that started the server, and reaches every thread. If that shell held a secret, all threads see it.
- `CLAUDE_CONFIG_DIR`, `HOME` and `USERPROFILE` are always the server's.

A folder can add to it in `.h7/env.toml`, read once you trust the folder (H7 asks):

```toml
path = ["node_modules/.bin"]   # first on PATH, from the folder

[vars]
RUST_LOG = "debug"
```

`/info` shows the thread, its folder and its environment.

## Nothing to migrate

H7 keeps no copy of your Claude chats. It lists Claude Code's own sessions, so `h7 --resume` opens any Claude Code chat and Claude Code's `/resume` sees H7's. Your settings, `CLAUDE.md`, MCP servers, slash commands and skills apply. (Codex threads are different: H7 keeps their transcripts in `~/.h7`.)

## Trusting a folder

Some folders bring their own Claude settings (`.claude/settings.json`, `.claude/settings.local.json` or `.mcp.json`), which can run programs. H7 asks whether to trust such a folder. Until you choose "Trust this folder", Claude runs there with only your user settings and no MCP servers.

## Approvals and questions

When Claude asks to run a tool, a box takes the input's place:

- `1` (or `y`) allows it, this once.
- When Claude offers it, the next options allow it and stop asking for that command: for this session, in this folder, or everywhere.
- The last option (or `n`, or Esc) says no. For the main agent's request it also stops the turn, so you can say what to do instead. For a subagent's request, only that request is refused.
- `e` edits the input first.
- Ctrl+O shows the whole input, when the box cannot.

![Claude has split a task across three agents. Agent 2, audit sessions, asks to run bun test. A box titled Bash command takes the input's place and offers five answers: Yes; Yes, and don't ask again for bun test this session, in this folder, or everywhere; and No, and tell it what to do differently. The status line counts 1 running and 1 waiting](../images/guide/approval.png "A subagent asks: the box names the agent, and the last answer, or Esc, says no.")

Questions use the same box: the options by number, `Other` to type your own answer, Tab and Shift+Tab between questions, then a review.

## Every thread

Ctrl+B lists every thread on the server, in any folder or window. This window's thread comes first, then the ones that wait for you with no window open, the longest wait first, then the rest by last activity. Dormant ones come last, dimmed. With threads from two or more repositories, each repository gets a heading (`/group` changes that).

Each thread's subagents sit under it, with what they ask or are doing. Enter opens a thread, or a subagent's transcript; Esc comes back.

When threads no window shows wait for you, the status line says `◆ 2 need you`, and Ctrl+N opens the one that has waited longest. H7 also sends a desktop notification when a thread has waited 15 seconds, or when a turn of 30 seconds or more ends out of your sight. Ctrl+T shows the thread's plan.

![The threads list. The chat Refuse tokens at exp, open here, asks to run Bash bun test. Under it, its subagents: audit sessions asks for the same command, audit webhooks is reading src/webhooks.ts, and 1 done](../images/guide/threads.png "The threads list: this window's chat is first, with its subagents under it.")
