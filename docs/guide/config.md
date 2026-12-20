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

```
set H7_HOME=%USERPROFILE%\.h7-test      (cmd.exe)
export H7_HOME=~/.h7-test               (bash)
```

## config.toml

```toml
claude = 'C:\path\to\claude.exe'   # default: claude on the PATH
model = "sonnet"                    # model for new chats
permission_mode = "default"         # or acceptEdits, plan, auto
effort = "high"                     # low, medium, high, xhigh or max

[plugins]
disabled = ["saver"]                # plugins to leave off

[motion]
reduced = true                      # no movement

[thinking]
summary = "visible"                 # or "model" (Haiku writes it), "off"

[autotitle]
every = 6                           # turns between topic checks
model = "haiku"                     # the model that names chats

[hooks]
enabled = false                     # register Claude's hooks (see below)
```

A plugin that asks a model (`autotitle`, `thinking` with `summary = "model"`) runs your own `claude` headless: no tools, at most $0.05 and 60 seconds a call. A plugin you install asks you once before it may, and your answer is kept under `[plugins.allowed]`.

With `[hooks] enabled = true`, each `claude` H7 starts afterwards registers
Claude's hooks (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop`,
`SubagentStop`, `PreCompact`, `SessionStart` and `Notification`). H7 answers each call at once, changing nothing, and tells plugins that
listen for its kind (`h7.on("claude.pre_tool_use", ...)`). It is off by
default: Claude's hook protocol is not a public contract yet. Your own hooks
in Claude's `settings.json` run either way.

## Experimental Codex sessions

Claude Code remains the default. To use the installed, signed-in Codex CLI
for new interactive threads, put this in your H7 home's `config.toml`.
The top-level setting belongs before any table headers.

```toml
default_backend = "codex"

[backends.codex]
enabled = true
program = "codex" # optional; a full executable path also works
```

On Windows, a full path can use a literal TOML string such as
`program = 'C:\tools\codex.cmd'`. Install and sign in to Codex separately.
A missing executable produces an error identifying the program and the
configuration setting to check.

Open a new thread after saving the configuration. Existing threads keep
their backend, including after H7 restarts. Set `default_backend = "claude"`
(or remove it) to make new threads use Claude again. Disabling Codex leaves
saved Codex threads readable, but prevents starting their next process.

Codex uses its own model and effort defaults. The top-level `model` and
`effort` settings apply to Claude. H7 stores Codex's displayed transcript
and backend identity in `threads.json`, and resumes the conversation with
Codex's saved thread ID. Treat this file as conversation data. Downgrading
to an H7 version without Codex session support does not preserve this behavior.

The existing approval interface works with Codex. Forking Codex threads is
not supported. Plugin-created background agents and one-off model calls
still use Claude, and Claude history search does not index Codex transcripts.
The existing Codex driver remains experimental.
