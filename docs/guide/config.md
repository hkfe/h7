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

## Experimental Codex sessions

Codex support is experimental, and Claude Code remains the default. To use
the installed, signed-in Codex CLI for new interactive threads, put this in
your H7 home's `config.toml`. The top-level setting belongs before any table
headers.

```toml
default_backend = "codex"

[backends.codex]
enabled = true
```

With no `program`, H7 finds `codex` on your `PATH` (`codex.cmd` on Windows).
To use another one, give its full path, on Windows as a literal TOML string
such as `program = 'C:\tools\codex.cmd'`. A bare name is run as written,
which on Windows misses npm's `codex.cmd`, so leave `program` out rather
than writing `program = "codex"`.
Install and sign in to Codex separately: see [Install](install.md#codex-experimental).
A missing executable produces an error identifying the program and the
configuration setting to check.

If `default_backend` names a backend H7 cannot use (a typo, an unknown id,
a backend that is not enabled, a `[backends.*]` table H7 cannot read, or a
value that is not a string), new threads open on Claude Code instead. Each
new thread shows a warning that names the setting to fix, and
`server.log` records it once.

To try Codex without changing the default, enable it and type
`/backend codex --new`: H7 opens a Codex thread in the same folder and keeps
the previous one in the threads list. `/backend codex` without `--new` lets
Codex take over the thread you are in: your next message then sends the
conversation so far to OpenAI. See
[Backends](https://github.com/hkfe/h7/blob/staging/docs/backends.md#switch-backends).

Open a new thread after saving the configuration. Existing threads keep
their backend, including after H7 restarts, until you change it with `/backend`. Set `default_backend = "claude"`
(or remove it) to make new threads use Claude again. Disabling Codex leaves
saved Codex threads readable, but prevents starting their next process.

Codex uses its own model and effort defaults. The top-level `model` and
`effort` settings apply to Claude. H7 stores backend identity in `backend-threads.json` and the displayed
transcript in a separate `transcript-*.json` file per thread. Claude metadata
continues to use `threads.json`. Older versions never read the other backend
records, so downgrading cannot resume their IDs through Claude. Treat the
transcript files as conversation data. H7 resumes Codex using its saved thread ID.

The existing approval interface works with Codex, but its modes and
remembered rules differ from Claude's: a file-change approval can be
remembered only for the thread or the folder holding the changed files
(never everywhere, and not at all for `.git`, `.claude` or `.h7`), and a
permissions escalation is never remembered. Forking Codex threads is not
supported. Plugin-created background agents still use Claude. Plugin model calls
made from an event or command of a Codex thread are refused, so it gets no
automatic title. Claude history search does not index Codex transcripts.
The full list is under [Codex limitations](https://github.com/hkfe/h7/blob/staging/docs/backends.md#codex-limitations).

`default_backend` also accepts enabled Gemini, OpenCode, and custom ACP
backend IDs from the backend registry. Existing sessions retain the executable
they were created with. Enable checks run before sending through the server.

While H7 is running, malformed or unreadable configuration edits retain the
last valid backend settings and produce a server-log warning. Explicit changes
in a valid configuration still apply. An invalid configuration at initial
startup remains an error.

Threads whose backend is unavailable, or whose saved transcript cannot be
read, are retained for recovery on a later restart. Their notices explain the
failure. Newer metadata fields are preserved. Transcript snapshots are written
before their metadata pointers, outside the session hub lock; obsolete snapshots
are removed only after metadata is successfully saved.
