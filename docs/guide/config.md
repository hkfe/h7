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
| `accounts.toml` | the accounts you added, by name ([Several accounts](accounts.md)); no password or token |
| `accounts/` | a folder for each added account, with its login and chats |
| `server.lock` | held by the running server |
| `logs/server.log` | the server's log ([Debugging](debugging.md)) |
| `plugins/` | your installed plugins and their `lock.json` |
| `trusted-folders.toml` | what you accepted of each repo's `.h7/config.toml` `[settings]` ([Settings](settings.md)) and team pack ([Team packs](team-packs.md)) |

Each H7 home has its own server, so a second home is a second, separate H7:

```commands
set H7_HOME=%USERPROFILE%\.h7-test   in cmd.exe
export H7_HOME=~/.h7-test            in bash
```

## config.toml

```toml
# default: claude on the PATH; [backends.claude] program wins
claude = 'C:\path\to\claude.exe'
# the model for new chats
model = "sonnet"
# or acceptEdits, plan, auto
permission_mode = "default"
# low, medium, high, xhigh or max
effort = "high"

[plugins]
# plugins to leave off
disabled = ["usage"]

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

[git]
# co-author commits made in threads (below)
coauthor = true
coauthor_trailer = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"

[approvals]
# tool calls H7 allows without asking (below)
allow = ["run(cargo test)", "edit(src)", "git.status"]
```

A plugin that asks a model (`autotitle`, `thinking` with `summary = "model"`) runs your own `claude` headless: no tools, at most $0.05 and 60 seconds a call. A plugin that uses the Model service says so in its install prompt, as with every service ([Plugins](plugins.md#services-and-scopes)).

With `[hooks] enabled = true`, each `claude` H7 starts afterwards registers
Claude's hooks (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop`,
`SubagentStop`, `PreCompact`, `SessionStart` and `Notification`). H7 answers each call at once, changing nothing, and tells plugins that
listen on the Backends service's `Hook` signal, which needs its `hooks` scope
(`Backends.Hook:Connect(function(session, hook) ... end)`, where `hook.Name`
is the hook's name, such as `PreToolUse`, and `hook.Payload` what Claude
sent). It is off by
default: Claude's hook protocol is not a public contract yet. Your own hooks
in Claude's `settings.json` run either way.

`[approvals] allow` holds rules like those "don't ask again" keeps, and
they name what a call does, not what one backend calls its tool, so a rule
still holds after a thread moves from Claude to Codex: `run(cargo test)`
allows that program and subcommand in any shell, `edit(src)`, `create(src)`
and `look(src)` allow changing, writing or reading files in that folder,
`web(docs.rs)` fetching from that host, and `git.status` one plugin tool.
The deny and ask lists of the `approvals` plugin use the same kinds:
`run(git push*)`, `edit(**/.env)`. Rules written with a backend's tool
names still work, read as their kind: `Bash(x)` as `run(x)`, `Edit(x)` and
`Write(x)` as `edit(x)` plus `create(x)`, `Read(x)` as `look(x)`. A deny or
ask rule with any other tool name matches only that name, and H7 shows a
notice (`h7/thread_rule_backend_bound`) once.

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

## Keys

Actions have default keys. `[keys]` in your `config.toml` moves or removes
them:

```toml
[keys]
leader = "ctrl+g"                   # default: ctrl+space
"agents.threads" = "<leader>t"      # one key or chord
"git.status" = ["ctrl+b", "<leader>g s"]  # several keys
"agents.plan" = []                  # unbind
```

An action id is `actions.<name>` for one of H7's own (`actions.threads`) and
`<plugin>.<name>` for a plugin's `[keys.<name>]`. An id that names no
action is ignored, so copy it with care. Quotes around an id are optional:
`agents.threads = "<leader>t"` and a `[keys.agents]` table with
`threads = "<leader>t"` mean the same. A key that is not one chord or a list
of chords stops the server with `h7/config_invalid`, naming the key.

A chord is keys split by spaces; `<leader>` stands for the leader. A
folder's `.h7/config.toml` `[keys]` may only unbind (`[]`); it cannot set the
leader.

`[aliases]` gives a command another name, without the slash:

```toml
[aliases]
"r" = "review"
```

H7 0.6 read neither table before this release. It now checks both and lays
your `[keys]` over the plugins' default keys; the TUI's own keys, such as
Ctrl+B and Ctrl+T, and the leader do not move yet, a folder's unbinds are
not applied yet, and `/r` does not run `/review` yet.

Some keys are H7's and no action can take them. A chord in `[keys]` that
starts with one is left out, H7 shows `h7/config_key_reserved` once for it,
and the action keeps its other keys. The list is generated from `[reserved]` in the schema's
`actions.toml`:

<!-- reserved-keys: generated from [reserved] in server/services/schema/actions.toml; clients/tui/test/keymap_parity.test.ts checks it -->
- In every mode: `ctrl+c`, `ctrl+d`, `ctrl+r`, `ctrl+n`, `ctrl+j`, `ctrl+o`, `alt+o`, `ctrl+v`, `alt+v`, `alt+m`, `alt+e`, `alt+p`, `alt+s`, `alt+l`, `ctrl+w`, `ctrl+up`, `ctrl+down`, `ctrl+home`, `ctrl+end`.
- Outside a plugin's own screen, also: `enter`, `shift+enter`, `alt+enter`, `ctrl+enter`, `esc`, `tab`, `shift+tab`, `up`, `down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `backspace`, `delete`, and every plain character.
<!-- /reserved-keys -->

Esc cancels a chord and H7 acts on Ctrl+C first, so a chord with Esc or
Ctrl+C after its first key is never bound.

On the home screen, `alt+1` to `alt+9` open a recent chat, unless an action
is bound to that key.

Idle keys, such as the screensaver's, are not actions: `[keys]` cannot move
or unbind them. To turn the screensaver off, leave its plugin off with
`[plugins] disabled = ["saver"]` or remove it (`h7 plugin remove saver`).

## A repo's .h7/config.toml

A repo can hold its own `.h7/config.toml`. H7 reads it for each chat in
the repo:

| Table | What it does | Asks you first |
| --- | --- | --- |
| `[git]` | `coauthor = false` turns the co-author line off | no |
| `[keys]` | `[]` unbinds a key; nothing else | no |
| `[settings]` | sets plugin settings for the folder | yes, once per change ([Settings](settings.md)) |
| `[approvals]` | deny and ask rules for the folder | yes, once per change ([Team packs](team-packs.md)) |

A repo's `.h7/plugins.lock` lists plugins for it at fixed versions; H7
installs them only once you accept them ([Team packs](team-packs.md)).

`[git]` and `[keys]` can only turn something off, so they apply at once.
`[settings]` and `[approvals]` can change what a plugin or a chat does,
so they apply only after you accept them.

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
[Backends](https://github.com/hkfe/h7/blob/staging/docs/reference/backends.md#switch-backends).

Open a new thread after saving the configuration. Existing threads keep
their backend, including after H7 restarts, until you change it with `/backend`. Set `default_backend = "claude"`
(or remove it) to make new threads use Claude again. Disabling Codex leaves
saved Codex threads readable, but prevents starting their next process.

Codex uses its own model and effort defaults. The top-level `model` and
`effort` settings apply to Claude. `/model` lists the models Codex itself
reports, once a Codex chat has started. H7 stores backend identity in `backend-threads.json` and the displayed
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
The full list is under [Codex limitations](https://github.com/hkfe/h7/blob/staging/docs/reference/backends.md#codex-limitations).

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
