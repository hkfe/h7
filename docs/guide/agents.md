---
title: Agents
order: 4
description: The coding agents H7 can run, how to turn one on, and what each provider gets.
---

An agent is the program that does the work in a thread. H7 does not include one: it runs the agent you have installed, with your own account.

## Which agents

| Agent | Id | Status |
| --- | --- | --- |
| Claude Code | `claude` | the default, always on |
| Codex | `codex` | experimental, off |
| Gemini CLI | `gemini` | experimental, off |
| OpenCode | `opencode` | experimental, off |
| Any agent that speaks the Agent Client Protocol (ACP) | a name you choose | experimental, off |

Experimental means tested only against imitations of each program, not the real one. Expect rough edges, and keep Claude Code for anything important. Codex has had the most work.

## Turn one on

1. Install the agent and sign in to it on its own first. For Codex, see [Install](install.md#codex-experimental).
2. Add it to `~/.h7/config.toml`:

```toml
[backends.codex]
enabled = true
```

Use `gemini` or `opencode` in place of `codex` for those. For another ACP agent, give the command that starts it:

```toml
[backends.my-agent]
kind = "acp"
name = "My agent"
command = ["my-agent", "--acp"]
enabled = true
```

An experimental agent runs only in a folder you trust, because it reads settings from that folder. H7 asks when you send the first message there.

To start every new thread on it, put `default_backend = "codex"` at the top of the file, before any `[table]`. Without that, new threads stay on Claude Code. [Configuration](config.md#experimental-codex-sessions) has the details.

## Use another agent

Type `/backend` in a thread to see the agents and choose one, or name it: `/backend codex`. In 0.5.0 this opens a new, empty thread on that agent in the same folder. Your earlier thread stays in the threads list (`ctrl+b`) and keeps working if it was busy.

In the nightly builds; not in 0.5.0:

- `/backend codex` lets Codex take over the thread you are in, and `/backend claude` goes back. The thread keeps its history, title and folder. The model and effort go back to the new agent's own defaults.
- `/backend codex --new` opens a new, empty thread instead.
- Only Claude Code and Codex can take over from each other. For the other agents, use `--new`.
- When Claude Code or Codex has used 90% of a usage limit, and again when it reaches it, H7 offers to change to the other one, if that one is on. Nothing changes unless you choose it.

## What each provider gets

- Each agent uses its own sign-in and its own plan or API key. What you write in a thread goes to that agent's provider, such as Anthropic for Claude Code and OpenAI for Codex.
- A new thread starts empty: H7 does not add anything from your other threads.
- **A thread that changes its agent is different.** Your next message also sends the earlier conversation, up to 60,000 characters, to the new provider: your messages, the answers, and the tool calls with a short part of their results, which can quote your files. If the other provider must not see it, use `--new`. In the nightly builds; not in 0.5.0.
- Plugins that ask a model use Claude, also in a thread on another agent. Such a plugin can send Anthropic what it read in that thread.

## What only Claude Code does

- Forking a thread, and automatic titles.
- `/resume`. Find the threads of other agents in the threads list.
- Background agents that plugins start.

[Backends](https://github.com/hkfe/h7/blob/staging/docs/backends.md) on GitHub has the rest, with each agent's settings and limits. For problems, see [Troubleshooting](troubleshooting.md#codex).
