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
| `threads.json` | the Claude threads to hold again after a restart |
| `backend-threads.json`, `transcript-*.json` | the threads on other agents, and their conversations |
| `rules.json` | the approvals you said not to ask about again |
| `trusted.json` | the folders you trust |
| `consent.toml` | what you allowed each plugin |
| `secrets.toml` | plugin settings that are secret, such as a bot's token |
| `scripts/` | the plugins |
| `plugin-data/` | what plugins keep |
| `server.lock` | held by the running server |
| `server.log` | the server's log |

Each H7 home has its own server, so a second home is a second, separate H7:

```commands
set H7_HOME=%USERPROFILE%\.h7-test   in cmd.exe
export H7_HOME=~/.h7-test            in bash
```

## config.toml

Every setting is optional. The ones without a table header go first, before any `[table]`.

```toml
# default: claude on the PATH; [backends.claude] program wins
claude = 'C:\path\to\claude.exe'
# the model for new chats
model = "sonnet"
# or acceptEdits, plan, auto
permission_mode = "default"
# low, medium, high, xhigh or max
effort = "high"
# the agent for new threads (below)
default_backend = "claude"

[approvals]
# tool calls that never ask
allow = ["Bash(cargo test)", "Edit(src)", "WebFetch(docs.rs)"]

[plugins]
# plugins to leave off
disabled = ["saver"]

[hooks]
# passes Claude's hooks to plugins (below)
enabled = false

[git]
# co-author commits made in threads (below)
coauthor = true
coauthor_trailer = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
```

`claude`, `model`, `permission_mode` and `effort` are read when H7's server starts: run `h7 stop`, then `h7`, after changing them. Plugin settings, `[approvals]`, `[hooks]` and `[backends]` need no restart; the last two apply to agents started afterwards.

If you save a mistake in `config.toml` while H7 runs, H7 keeps the last good settings until you fix it. H7 does not start with a `config.toml` it cannot read.

## Plugin settings

Each plugin has its own table, `[plugins.<name>]`:

```toml
[plugins.motion]
# no movement
reduced = true

[plugins.themes]
# for a light terminal; the default is ember
palette = "ash"

[plugins.thinking]
# or model (a small model writes it), off
summary = "visible"

[plugins.autotitle]
# prompts and minutes between new titles
every_prompts = 6
every_minutes = 30
# the model that names chats
model = "haiku"
```

`/plugin settings <name>` shows the same settings as a form. Before 0.5.0 some of these tables had no `plugins.` in front, such as `[autotitle]`. H7 no longer reads those, apart from `reduced` under `[motion]`.

A plugin that asks a model (`autotitle`, or `thinking` with `summary = "model"`) runs your own `claude` in the background, with no tools. A call may take 60 seconds, or up to 10 minutes if the plugin asks for more. H7 sets no limit on its cost; `/usage` shows what each plugin spent, under Plugins. A plugin that uses the Model service says so in its install prompt ([Plugins](plugins.md#services-and-scopes)).

## Settings for one folder

A folder can have its own `.h7/config.toml`. It takes only a few settings:

```toml
[git]
# no co-author line on commits made here
coauthor = false

[plugins]
# the agent gets no tools from these plugins here
disabled = ["my-plugin"]

[plugins.git]
# a plugin's settings, where it allows them per folder
follow_pr = true
```

Of the default plugins, only `git` has settings a folder may change: `show_counts`, `show_ahead_behind`, `follow_pr` and `auto_send`. In a git repository, put the file at its root.

## Claude's hooks

With `[hooks] enabled = true`, each `claude` H7 starts afterwards registers
Claude's hooks (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop`,
`SubagentStop`, `PreCompact`, `SessionStart` and `Notification`). H7 answers each call at once, changing nothing, and tells plugins that
listen on the Backends service's `Hook` signal, which needs its `hooks` scope
(`Backends.Hook:Connect(function(session, hook) ... end)`, where `hook.Name`
is the hook's name, such as `PreToolUse`, and `hook.Payload` what Claude
sent). It is off by
default: Claude's hook protocol is not a public contract yet. Your own hooks
in Claude's `settings.json` run either way.

## The co-author line

Commits made in an H7 thread get the `[git] coauthor_trailer` line, once
(amends and rebases never add it twice). To turn it off everywhere, set
`coauthor = false` under `[git]`. A folder turns it off in its own
`.h7/config.toml`, and a shell with `H7_COAUTHOR=0`. Merge commits and
`fixup!`, `squash!` and `amend!` commits get none.

H7 points the thread's git at its
own hooks in `<home>/git-hooks` through `GIT_CONFIG_*` variables (git 2.31
or later); nothing is written to your repositories or your git config, and
commits from your own terminal are untouched. Each of those hooks first runs
your repository's own hook of the same name (from its `core.hooksPath`, or
`.git/hooks`), so husky, lefthook and pre-commit keep working. The trailer is
added in `prepare-commit-msg`, which `git commit --no-verify` still runs.
Commits made through a git library that skips hooks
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

## Keys

Plugins bind keys to actions. `[keys]` in your H7 home's `config.toml` moves or removes them:

```toml
[keys]
leader = "ctrl+g"                             # default: ctrl+space
"agents.threads" = ["ctrl+b", "<leader>t"]    # several keys
"agents.plan" = []                            # unbind
```

An action id is the plugin's name, a dot, and the action's name. The default
plugins have two: `agents.threads` (the threads list, `ctrl+b`) and
`agents.plan` (the plan, `ctrl+t`). Another plugin's actions are the
`[keys.<action>]` tables in its `plugin.toml`.
An id that names no action is ignored, so copy it with care. Quotes around
an id are optional: `agents.threads = "<leader>t"` and a `[keys.agents]`
table with `threads = "<leader>t"` mean the same.

A chord is keys split by spaces; `<leader>` stands for the leader.

Some keys are H7's and no action can take them: `ctrl+c`, `ctrl+d`, `ctrl+r`,
`ctrl+n`, `ctrl+j`, `ctrl+o`, `alt+o`, `ctrl+v`, `alt+v`, `ctrl+w`, `ctrl+up`,
`ctrl+down`, `ctrl+home` and `ctrl+end`. Outside a plugin's own screen, plain characters,
Enter (also with Shift, Alt or Ctrl), Esc, Tab, Shift+Tab, the arrows, Home, End, Page Up, Page Down, Backspace and
Delete are taken too. Esc cancels a chord and H7 acts on Ctrl+C first, so a
chord with Esc or Ctrl+C after its first key is never bound.

On the home screen, `alt+1` to `alt+4` open a recent chat, unless an action
is bound to that key.

Idle keys, such as the screensaver's, are not actions: `[keys]` cannot move
or unbind them. To turn the screensaver off, leave its plugin off with
`[plugins] disabled = ["saver"]`.

## Experimental Codex sessions

Claude Code is the default agent. H7 can also run threads on Codex, which is
experimental and off until you turn it on. [Agents](agents.md) explains what
that means and which other agents there are. Install and sign in to Codex
first: see [Install](install.md#codex-experimental).

```toml
# new threads use Codex; leave this out to pick it per thread
default_backend = "codex"

[backends.codex]
enabled = true
```

H7 finds `codex` on your `PATH`. To use another one, add its full path under
`[backends.codex]`, on Windows in single quotes, such as
`program = 'C:\tools\codex.cmd'`.

If `default_backend` names an agent H7 cannot use (a typo, an unknown id,
one that is not enabled, a `[backends.*]` table H7 cannot read, or a
value that is not a string), new threads open on Claude Code instead. Each
new thread shows a warning that names the setting to fix, and
`server.log` records it once.

A change applies to threads you open afterwards. Existing threads keep
their agent, also after H7 restarts. Set `default_backend = "claude"`
(or remove it) to make new threads use Claude again. If you turn Codex off,
you can still read its saved threads but not continue them.

- The top-level `model` and `effort` apply to Claude only. Codex uses its own defaults, and `/model` lists its models once a Codex chat has started.
- Codex threads get no automatic title, and searching past chats does not find them.
- A plugin that asks a model uses Claude, also in a Codex thread.
- H7 keeps the conversation of a Codex thread itself, in a `transcript-*.json` file in the H7 home. Treat those files as private.

The full list is under [Codex limitations](https://github.com/hkfe/h7/blob/staging/docs/backends.md#codex-limitations).

## Environment variables

Set these before H7's server starts, except `H7_COAUTHOR`:

| Variable | What it does |
| --- | --- |
| `H7_HOME` | the H7 home to use instead of `~/.h7` |
| `H7_COAUTHOR=0` | in a shell: no co-author line on commits made there |
| `H7_CLAUDE_INITIALIZE=0` | H7 does not ask Claude Code for its models, so `/model` shows H7's own list |
| `H7_PLUGIN_INDEX` | another plugin library, as a URL or a folder. In the nightly builds; not in 0.5.0. |
