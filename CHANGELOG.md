# Changelog

All notable changes to H7 are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

Everything below is planned to ship as **v1.0.0**, the first release. It covers
all the work merged into `staging` since `master` (milestones 3 to 10 and the
v1 core). The protocol version is still 1: every addition is an added method,
field, event or capability, so older clients keep working.

### Terminal UI

- A new window: the transcript reads like a log, with a small stack at the
  bottom (approval card, pickers, queued preview, status rule, input). No
  header or status line of its own; plugins fill those slots.
- Tool calls form a tree that folds itself (`● Worked` batches, failures stay
  open until a rerun passes, tinted diffs); `ctrl+o` opens everything;
  `[tools]` in `config.toml` sets the folding.
- Inline pickers for `/permissions`, `/model`, plugins' `h7.ui.pick` and the
  agent's `AskUserQuestion` (with typed `Other…` answers).
- Themes as TOML files in `<home>/themes/`, picked by `theme = "<name>"`,
  reloaded live; `h7 theme list|dump`. The built-in theme is `ember`.
- `[keys]` in `config.toml` binds actions to keys (`emacs = true` for the
  editing keys); F1 lists the keys in use.
- Built-in commands: `/help`, `/sessions`, `/new`, `/close`, `/panels`,
  `/model`, `/permissions`, `/retry`, `/tell`, `/inbox`, `/tunnel`, `/jobs`.
  There is no `/mode` and no `//` escape: a line that is not a known command
  goes to the agent unchanged.
- An idle screensaver (Game of Life), `h7 screensaver`, and `--dev` to restart
  the window when its binary is rebuilt.
- Plugin panels, overlays and toasts; plugin-formatted transcript items carry
  the plugin's name.

### Sessions and resume

- `h7 server stop` and `restart` suspend sessions instead of closing them.
  The next server lists them as suspended and brings each back on its next
  message: Claude with `--resume`, Codex with `thread/resume`. A turn cut short
  ends in error and `/retry` runs it again. A session whose agent lost the
  conversation starts fresh with a recap.
- `[sessions] resume = "lazy" | "eager" | "off"`; `h7 server stop --close`;
  `h7 ls --all`.
- The window shows suspended and resumed sessions and reconnects for 10
  seconds after a server restart.
- Session labels (a `role` shows in the switcher), attached context, session
  history and waits for plugins.

### AgentTunnel

- Cross-agent messaging is part of the core. Every session gets the agent
  tools `h7_sessions`, `h7_send`, `h7_ask`, `h7_reply`, `h7_wait` and
  `h7_inbox`, and is told at start that it runs inside H7.
- Turn and inbox delivery, batching at turn end, `on_done` notices, asks that
  are always answered (by the agent, by an auto-reply at turn end, or by
  expiry), deadlock refusal, a 4-hop limit, rate and size limits.
- `/tell`, `/inbox`, `/tunnel` and `/tunnel accept open|ask|closed` in the
  window; tunnel rows, statuses, the `waiting on` rule and switcher badges.
- `[tunnel] auto_approve = ["read", "send"]` and `trust_unasked` in
  `config.toml`; `tunnel.*` methods and `tunnel.activity` for windows.

### Permissions

- Plugins can only pick permission modes in which the agent asks, unless you
  grant a mode to a plugin with `[plugins.<name>] allow_modes` in
  `config.toml` (written by hand only).
- A message from a plugin or another session into a session that does not ask
  is held for your approval instead of failing, decided with the mode at
  dispatch and the session's provenance.
- Every plugin tool call from Codex asks for approval first; plugin tools run
  only for a session's own agent (a per-session bridge token).

### Live output and reasoning

- A live channel carries running tools' output and partial reasoning to
  windows; it is never recorded. Reasoning is recorded as its own event.
- Claude: partial messages and thinking blocks. Codex: command and file-change
  output, reasoning and reasoning summaries.
- `[tools] live_lines`, `[reasoning] show = "fold" | "full" | "hide"`, and
  `--reasoning` for `h7 run`, `attach` and `send`.

### Backends

- Every backend speaks one vocabulary: tool kinds (`read`, `edit`, `shell`,
  `search`, `web`, `plugin`, `tunnel`, `other`) and `notice` events; the server
  checks what each backend sends.
- Codex backend (`codex app-server`, 0.162.0 or newer): approvals, modes
  (`default`, `read-only`, `full-access`), models from `model/list`,
  persistent threads (`[backends.codex] ephemeral = true` to opt out).
  Resuming a Codex thread (`thread/resume`) follows the app-server schema and
  has not yet been checked against a real Codex.
- `/model` and `/permissions` switch the model and mode of Claude and Codex
  sessions.

### Plugins

- Luau plugins with a `plugin.toml` of permissions approved by the user:
  `fs`, `exec`, `sessions`, `memory`, and with `api = 2`, `net`, `notify`,
  `clipboard`, `plugins` and `[dependencies]`.
- API: events, commands with declared arguments and completion, tools, keys,
  settings in `config.toml`, memory scopes, files, programs, timers, tasks,
  workflows and mailboxes.
- Plugin API v2: `h7.process.spawn`, `h7.fs.watch`, `h7.http.request`,
  `h7.os.notify` and `h7.os.clipboard`, input hooks (`h7.mention`,
  `h7.input.on_submit`), plugin-to-plugin calls, events and libraries,
  `h7.tunnel`, `h7.ui.header`, `statusline`, `pick` (with typed input) and
  `prompt`, `h7.version`, `h7.platform`, `h7.home`, `h7.has`.
- Durable jobs (`h7.job`) that checkpoint and survive a reload and a restart;
  `h7 plugin jobs` and `/jobs`.
- The reload guard: a plugin with running tasks is not reloaded until they
  end, unless `h7 plugin reload --force`.
- Tooling: `h7 plugin dev`, `h7 plugin test`, `h7 plugin logs` and
  `h7 plugin types`.

### Profiles and registries

- `h7 profile init|status|clone|pull|push`: the shareable files in a git
  repository; approvals never travel.
- Plugin registries (`h7 registry add|remove|list|update|entry`) and
  `h7 plugin search|install|update|remove|sync`, pinned to a commit and
  checksum in `plugins.lock`.

### First-party plugins

H7 still ships no plugins. Seventeen first-party plugins are optional installs
from the default registry: `clip`, `dispatch`, `fanout`, `fetch`, `gh`, `git`,
`handoff`, `memory`, `notify`, `review`, `rules`, `snippets`, `tests`,
`themes`, `todo`, `usage` and `worktree`. `review`, `fanout`, `handoff`, `git`,
`tests`, `gh` and `dispatch` talk to sessions over AgentTunnel.

- `dispatch`: `/dispatch <issue>` (free text, `#123` or an issue URL) runs a
  numbered dispatch (`D1`, `D2`, ...) as a durable job: a fixer session in a
  fresh worktree, a reviewer loop over AgentTunnel (at most 3 rounds), then a
  PR opened with `gh` whose body starts "Received triage from internal
  dispatch". The fixer is told the outcome, and the sessions and the worktree
  are cleaned up. `/dispatch` lists the dispatches, with cancel.

### Project

- Release pipeline: `staging` and `master` branches, tagged GitHub Releases
  with prebuilt binaries; CI runs only the jobs a change needs.
- The user guide (an mdBook under `docs/book`) and the landing page; SECURITY,
  AGENTS and CONTRIBUTING guides.
