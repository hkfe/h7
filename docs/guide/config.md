---
title: Configuration
order: 4
description: config.toml, the H7 home, and running a second, separate H7.
---

## The H7 home

H7 keeps its data in `~/.h7` (`%USERPROFILE%\.h7` on Windows), or in `H7_HOME`:

| File | What it holds |
| --- | --- |
| `config.toml` | your settings (below) |
| `chats.json` | chat names and pins |
| `threads.json` | the threads to hold again after a restart |
| `server.lock` | held by the running server |
| `server.log` | the server's log |
| `scripts/` | your scripts and plugins |

Each H7 home has its own server, so a second home is a second, separate H7:

```commands
set H7_HOME=%USERPROFILE%\.h7-test   in cmd.exe
export H7_HOME=~/.h7-test            in bash
```

## config.toml

```toml
# default: claude on the PATH
claude = 'C:\path\to\claude.exe'
# the model for new chats
model = "sonnet"
# or acceptEdits, plan, auto
permission_mode = "default"
# low, medium, high, xhigh or max
effort = "high"

[plugins]
# plugins to leave off
disabled = ["saver"]

[motion]
# no movement
reduced = true

[thinking]
# or model (Haiku writes it), off
summary = "visible"

[autotitle]
# turns between topic checks
every = 6
# the model that names chats
model = "haiku"

[hooks]
# passes Claude's hooks to plugins (below)
enabled = false
```

A plugin that asks a model (`autotitle`, `thinking` with `summary = "model"`) runs your own `claude` headless: no tools, at most $0.05 and 60 seconds a call. A plugin you install asks you once before it may, and your answer is kept under `[plugins.allowed]`.

With `[hooks] enabled = true`, each `claude` H7 starts afterwards registers
Claude's hooks (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop`,
`SubagentStop`, `PreCompact`, `SessionStart` and `Notification`). H7 answers each call at once, changing nothing, and tells plugins that
listen for its kind (`h7.on("claude.pre_tool_use", ...)`). It is off by
default: Claude's hook protocol is not a public contract yet. Your own hooks
in Claude's `settings.json` run either way.
