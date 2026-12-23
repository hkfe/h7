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
claude = 'C:\path\to\claude.exe'   # default: claude on the PATH; [backends.claude] program wins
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

[git]
coauthor = true                     # co-author commits made in threads (see below)
coauthor_trailer = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
```

A plugin that asks a model (`autotitle`, `thinking` with `summary = "model"`) runs your own `claude` headless: no tools, at most $0.05 and 60 seconds a call. A plugin you install asks you once before it may, and your answer is kept under `[plugins.allowed]`.

With `[hooks] enabled = true`, each `claude` H7 starts afterwards registers
Claude's hooks (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop`,
`SubagentStop`, `PreCompact`, `SessionStart` and `Notification`). H7 answers each call at once, changing nothing, and tells plugins that
listen for its kind (`h7.on("claude.pre_tool_use", ...)`). It is off by
default: Claude's hook protocol is not a public contract yet. Your own hooks
in Claude's `settings.json` run either way.

Commits made in an H7 thread get the `[git] coauthor_trailer` line, once
(amends and rebases never add it twice). H7 points the thread's git at its
own hooks in `<home>/git-hooks` through `GIT_CONFIG_*` variables (git 2.31
or later); nothing is written to your repositories or your git config, and
commits from your own terminal are untouched. Each of those hooks first runs
your repository's own hook of the same name (from its `core.hooksPath`, or
`.git/hooks`), so husky, lefthook and pre-commit keep working. The trailer is
added in `prepare-commit-msg`, which `git commit --no-verify` still runs.
Merge commits and `fixup!`/`squash!` commits get none. A folder turns it off
with `coauthor = false` under `[git]` in its `.h7/config.toml`, and a shell
with `H7_COAUTHOR=0`. Commits made through a git library that skips hooks
(libgit2, JGit) get no trailer, and a repository hook that itself sets
`core.hooksPath` is not supported. Your repository's `reference-transaction`,
`post-index-change` and `push-to-checkout` hooks do not run in a thread: git
runs the first two on every ref update and index write, and a wrapper there
would make everyday git much slower.

Inside a thread, `git rev-parse --git-path hooks` names H7's hook folder,
not your repository's. Install hooks (`git lfs install`, `lefthook
install`, an `npm install` that runs one) from your own terminal: in a
thread they usually fail, since H7's hooks are read-only, though a tool can
still move one of them aside. If one changes,
threads started afterwards do not use the folder until the server's next start
writes it again; threads already running keep it, so restart them.
