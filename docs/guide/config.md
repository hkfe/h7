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
```

A plugin that asks a model (`autotitle`, `thinking` with `summary = "model"`) runs your own `claude` headless: no tools, at most $0.05 and 60 seconds a call. A plugin you install asks you once before it may, and your answer is kept under `[plugins.allowed]`.
