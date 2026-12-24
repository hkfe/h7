# Changelog

All notable changes to H7 are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Breaking: plugin authors

- **0.5.0 is plugin API v2, and v1 plugins no longer load.** A plugin
  written for 0.4 (schema 1 or 2, `init.luau` with the `h7` table) shows
  in `/plugins` as `needs-migrate` with the problem `h7/needs_migrate`.
  Run **`h7 plugin migrate <folder>`**, finish its `-- TODO(migrate)`
  lines, then `h7 plugin check` and `h7 plugin test`. The guide is
  [Migrating from v1](docs/plugins/guide/migrating.md).
- **A plugin is a schema 3 folder**: `plugin.toml` with `[services]`
  (each service it uses, with scopes), `[load]`, `[keys.<action>]` and
  `[settings]`, and `src/init.luau` in `--!strict` Luau. Each plugin runs
  in its own VM; plugins share code through declared exports, not
  `h7.require`.
- **Folder plugins are gone.** H7 no longer loads `.h7/scripts` from a
  chat's folder, and the trust it kept for them is dropped. A folder can
  still recommend a plugin, which you install as your own.
- **Plugins install from the signed index** at h7.adam.lol/plugins, built
  from `plugins/` in hkfe/h7. The v1 indexes under `plugin-registry/`
  stay, frozen, for 0.4 clients.

### Upgrading

- **Plugin API v1 plugins no longer load.** A plugin whose manifest is
  schema 1 or 2 (or that has none), and a loose `.luau` script, is not
  loaded. `/plugins` lists it as `needs-migrate`, `h7 plugin list` marks
  it `needs migrate`, and one notice per plugin (also in `server.log`)
  names the problem `h7/needs_migrate` and the command to run:
  `h7 plugin migrate <folder>`. H7 starts as usual. See
  [Migrating from v1](docs/plugins/guide/migrating.md).
- A Codex thread is kept in two new files in the H7 home:
  `backend-threads.json` (which backend each thread runs on) and one
  `transcript-*.json` per thread. `threads.json` stays as it was, so an
  older H7 still reads it, but it ignores the new files: after a
  downgrade, Codex threads do not reopen.

- On the first start of 0.5.0, `~/.h7/scripts/` moves to
  `~/.h7/scripts.v1/`, untouched, and the new default plugins install
  into `~/.h7/plugins/`. A default you had edited is named in a notice;
  your copy stays in `scripts.v1/`. Settings under `[plugins.<name>]`
  keep their values where the setting kept its name; old top-level
  `[<name>]` tables are no longer read (one notice lists them).

### Added

- **The first start of 0.5.0 upgrades a 0.4 home.** Its plugins move
  from `scripts/` to `scripts.v1/`, untouched, and this H7's defaults
  are installed in their place; a default you removed stays removed.
  The first window hears which edited defaults and which of your own v1
  plugins were kept there. Your own v2 plugins stay. v1 store data and
  per-chat plugin meta stay where they were, for each plugin to take in
  through `Storage:Migrate(store, 0, fn)`. `trusted.json` drops the
  permissions of folder plugins and keeps the folders trusted for their
  Claude settings. It happens once. A `scripts/` that is a link is
  renamed itself, leaving what it links to alone; a missing or damaged
  `scripts/lock.json` no longer keeps the defaults away. No 0.4 release
  undoes the upgrade: to go back, stop H7, move `scripts.v1/` back to
  `scripts/`, delete `v2-home` and install 0.4.1 (see "Going back to
  0.4" in the migration guide).
- **H7 runs schema 3 plugins (plugin API v2).** Each loads in its own VM,
  at start (`eager = true`) or on a command or key it declares
  (`[load] on`). The UI service draws segments in the bars with the
  simple components, Input adds slash commands and key maps, and Log and
  Tasks work. Keys follow the same rules as v1's (`config.toml [keys]`
  rebinds them; H7's own keys stay H7's), in one map with v1's keys. A v2
  command that fails shows a short notice and is never sent to Claude;
  the error itself goes to `server.log`. A plugin that runs out of memory
  is restarted once, and one that keeps failing is turned off with one
  notice. A schema 3 folder H7 cannot load says so once. A v2 plugin
  wins over a v1 plugin of the same name. `h7 plugin check` reads
  schema 3: `[services]` with scopes and parameters, `[load]`,
  `[keys.<action>]`, and the `src/init.luau` layout.
- **Signed plugin publishing.** After a merge to `staging`, CI signs new
  registry builds and the plugin index and serves them at
  h7.adam.lol/plugins/. Official builds are counter-signed offline, and a
  plugin that needs a service version no stable H7 has yet waits for
  that release (`tools/sign_plugin.py`).
- **`h7 plugin migrate [path]`** rewrites a v1 plugin for plugin API v2
  (H7 0.5.0): the `src/` layout, a schema 3 manifest with `[services]`,
  and the calls that have a direct v2 form. The rest is marked
  `-- TODO(migrate): ...` and listed by file and line.
- **`h7 plugin test` runs schema 3 plugins in a fake H7.** Specs get
  `describe`, `it`, `beforeEach` and `expect` (with `.never` and
  snapshots in `tests/snapshots/`), and `H7Test.new()`: a mock for each
  declared service, a fake clock, and windows that render to text.
  `--update` rewrites snapshots and `-k <pattern>` picks cases.
  `h.Plugins` fakes the plugin list, the registry and install, update
  and remove jobs; `win:Type` types into a surface's text field; and
  windows draw `Table`, `Tabs` and `TextField` as the TUI lays them out.
  `h.Plugins` also fakes detail pages, health checks, costs, logs,
  settings forms, key bindings and install grants; `win:Fill` sets a
  form field and `win:Submit` submits a form.
- **Services.** A plugin asks for what it uses, and the user grants it:
  UI, Input, Log, Tasks, Notify, Clipboard, Theme, Settings, Storage,
  Secrets, Net, Exec, Fs, Tools, Sessions, Windows, Chat, History,
  Agents, Approvals, Model, Backends, Git, Workspace, Presence, Plugins
  and Prompt. Each is versioned on its own and typed in `apis/`; the
  reference is at [h7.adam.lol/docs/plugins/api](docs/plugins/api/index.md).
- **UI components and surfaces.** Plugins describe views as trees that
  the server diffs and the window draws: `Text`, `Row`, `Column`,
  `Stack`, `Box`, `Spacer`, `List`, `Table`, `Tree`, `Tabs`, `Progress`,
  `Spinner`, `Badge`, `KeyHint`, `Time`, `Markdown`, `Code`, `Diff`, and
  forms with `TextField`, `NumberField`, `Toggle` and `Select`. They
  show as bar segments, row decorations and custom transcript rows,
  splits, floats, full screens, toasts and notices (protocol 8; an older
  window gets a notice instead).
- **Keys are actions** named `<plugin>.<name>`, rebound in `[keys]`, with
  a leader key (`ctrl+space`), chords and a which-key hint.
- **Reactive values and signals** with batched updates, lazy loading on a
  plugin's commands, keys, events or files, a fault book and log ring per
  plugin, and a load-time and memory profile in `/plugins`, Profile.
- **Tooling:** `h7 plugin new`, `check [--fix]` (layout, H7 lints, strict
  types, StyLua and selene through a pinned toolchain), `test`, `dev`
  (reload on save), `play`, `pack` and `publish`, and `migrate`.
- **The default plugins are ported to API v2:** agents, status,
  approvals, git (with the pull request follower), discord,
  notifications, chats, models, themes, motion, manager (the `/plugins`
  lists, tabs and detail page), dispatch, worktrees, fork, groups,
  usage, autotitle, thinking, working and saver.
- **H7's tools for agents.** `h7-server mcp` serves plugin tools to
  Claude, Codex and ACP agents, behind the approval gate, with budgets
  and output limits; context chips attach to the next message.
- **A message queue per thread that survives a crash.** Messages get ids
  and receipts, sit above the composer where any window can edit them,
  pause on Esc or a failed turn, and come back after a restart. A draft
  is kept per thread, a failed send returns to its thread, and a message
  can steer a running turn.
- **Each thread keeps its environment**, and commits made in a thread
  carry the `h7-agent` co-author line (`[git] coauthor`).
- **Usage limits:** Claude's `rate_limit_event` is read into the plan's
  limits, and a thread can resume at the reset time.
- **`h7 update` self-tests a new build** before it switches, and waits for
  idle threads (`--now` switches at once).
- **`/clear` opens the new chat in the thread's folder.**
- **A sturdier server:** a turn that ignores an interrupt is stopped,
  writes are atomic and safe on a full disk, `claude` starts with a clean
  launch environment, and `h7 debug stats` shows lock-hold times per
  call site.
- **Codex threads (experimental).** With `default_backend = "codex"` and
  `[backends.codex] enabled = true` in `config.toml`, new interactive
  threads run on the OpenAI Codex CLI (tested with 0.178.0). Claude Code
  stays the default: with no `default_backend`, new threads start on
  Claude, and one H7 cannot use (a typo, an unknown or disabled backend,
  a broken `[backends.codex]` table) leaves new threads on Claude with a
  warning naming it, logged once to `server.log`. Existing threads keep
  their backend, and plugin sessions, background agents and forks of
  Claude threads stay on Claude. Codex, like an ACP agent, starts only in
  a folder you trust, as it reads the folder's own settings. What Codex
  cannot do yet is listed under
  [Codex limitations](docs/backends.md#codex-limitations); setup is in
  [Install](docs/guide/install.md#codex-experimental).
- **Codex modes match Claude's meaning.** `default` asks on request in a
  read-only sandbox, so every write asks; `acceptEdits` asks on request
  with workspace write access; `plan` is read-only and
  `bypassPermissions` never asks. Codex offers no `auto` mode, and
  switching a Codex thread to it is refused. A Codex app-server that stops
  reading its input or answering H7's requests is stopped and its thread
  ended, as a stuck Claude is.
- **Codex approvals remember only what they can scope.** A Codex
  file-change approval can be kept for the thread or for the folder that
  holds every changed file, never everywhere, and a change touching
  `.git`, `.claude` or `.h7` offers no rule. A permissions escalation is
  never remembered. A whole-tool file-change or permissions rule saved by
  an earlier build is dropped. The `approvals` plugin's `Edit`, `Write`,
  `MultiEdit` and `Patch` path patterns now cover every path of a Codex
  file change.
- **Plugin model calls are refused on threads that are not on Claude.**
  From an event or command of such a thread, `h7.complete` returns an
  error, and automatic titles are skipped. A Codex thread's effort is
  checked against Codex's own levels.
- **`/backend` switches coding agents.** `/backend` lists Claude Code,
  Codex, Gemini, OpenCode and your ACP agents; `/backend <id>` opens a
  new thread on that agent in the same folder and switches the window to
  it. The previous thread stays in the threads list. An agent starts in
  `config.toml`'s `permission_mode` only if it offers that mode. Plugins
  get `session:new_thread({ backend, name })` and `h7.backends()`.

### Changed

- **Plugins moved from `plugin-registry/` to `plugins/`.** What a plugin's
  author does not set (tier, `verified`, `default`, yanked versions) is in
  `plugins/registry.toml`, and `devtools/registry/build_index.py` builds
  `plugins/index.json` from the folders and that file. The v1 indexes
  that 0.4 clients read stay at `plugin-registry/index.json` and
  `index.v2.json`, unchanged, until 0.6.0.
- **Pull requests to `plugins/` run the publish gates.** For each changed
  plugin CI checks its specs, README, screenshots, version bump and
  changelog entry, and runs `h7 plugin check` and `h7 plugin test`. A
  first publish or a new service or scope is labelled `needs-review` and
  waits for a maintainer's approval. A change to `plugins/` alone no
  longer runs the Rust, TUI and e2e jobs.
- **Ctrl+O opens the newest tool whole, in the pager; Alt+O unfolds
  tools.** Left and Right in the pager step through the tools. Alt+O is
  no longer kept from plugins.
- **A plugin's `tool_output` event is what the tool added.** Its `text`
  is the output since the last event, which may end mid-line; the next
  event goes on with that line. For an ACP agent it was the whole output
  so far, and each of Claude's progress lines now ends with a newline.
- **A Claude command a plugin's shadows has a name of its own.** When a
  plugin's command takes the name of a Claude command (a plugin's
  `/usage` over Claude Code's), the `/` menu lists Claude's as
  `/claude:usage`. Picked, typed or recalled, the server sends `/usage`
  to Claude, so the row you pick is the one that runs. When
  `/claude:usage` is already another command's name, Claude's row is
  picked to run, as before. A shadowed row that cannot be reached is no
  longer picked. (#684)
- **Discord: the plugin passes your app id.** H7 no longer reads
  `[plugins.discord] client_id` itself; the `discord` plugin 0.3.1 passes
  it with each update. With an older `discord` plugin, a custom
  `client_id` shows as the `h7.dev` app until you run
  `h7 plugin update discord`; `/plugin info discord` and `server.log` say
  so.
- **Schema-1 plugins: names H7 does not take are left out, and said so.**
  A `--! permissions:` name the service registry does not back (`index`,
  `network`) and a `--! run:` name that is not a bare program name (one
  that starts with `-`, such as `-helper`) are left out, with a notice
  when the plugin loads. In a schema-2 `[permissions] run` such a name
  is an error, and the manifest is refused. Header names are split on
  commas and any ASCII whitespace, tabs too, and nothing else: other
  Unicode whitespace (such as U+3000 after `git`) is no longer trimmed,
  so it stays part of the name and the name is left out. The registry
  check now reads the `--!` lines of every `.luau` file of a plugin, not
  just `init.luau`, and reads a lone carriage return as H7 does. See
  [Program names](docs/plugins/contract.md#program-names).
- **Homebrew and Scoop install from hkfe/h7.** The formula is
  `HomebrewFormula/h7.rb` and the Scoop manifest
  `packaging/scoop/h7.json`, next to the winget manifests in
  `packaging/winget/`. Install with
  `brew tap hkfe/h7 https://github.com/hkfe/h7` and
  `brew install hkfe/h7/h7`, or
  `scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json`.
  The old `hkfe/homebrew-h7` and `hkfe/scoop-h7` repositories are
  archived; on a tap from them, run `brew untap --force hkfe/h7` and tap
  again.

### Removed

- **The search, timeline and celebrate plugins are gone.** `/search`,
  `/timeline` and `/celebrate` are free for other plugins. They stay in
  git history. The chat search index they used
  (`<H7 home>/index/chats.sqlite`) is deleted on the first start, with
  one line in `server.log`.

### Fixed

- **autotitle keeps a name you gave.** If the model answered after the
  chat's thread closed, autotitle could replace a name set with
  `/rename`. It now reads the name from the chat, not its thread.

## [0.4.1] - 2026-12-21

### Fixed

- The site and docs are served at https://h7.adam.lol, and the install commands use https://h7.adam.lol/install.sh and /install.ps1. (#776)

## [0.4.0] - 2026-12-19

### Upgrading from 0.3.0

- On a 0.3.0 install, run `h7 update` once to move to 0.4.0. The default
  plugins `working`, `status`, `saver`, `git`, `themes` and `discord`
  moved to the new plugin format (schema 2), and only the installer that
  ships with 0.4.0 can install them.

### Added

**Plugins**

- **`/plugins`, the plugin manager.** Lists every plugin with its state,
  version and load time, problems first. `tab` browses the registry and
  the available updates with their release notes; `enter` opens a
  plugin's log, `h` its health, `d` turns it on or off, `s` opens its
  settings. Typing filters by name and keywords.
- **Settings forms.** `/plugin settings <name>` opens a plugin's settings
  as a form with typed fields and errors next to each one; `ctrl+s` saves
  to `[plugins.<name>]` in `config.toml`.
- **Lazy loading.** A plugin with `[load] lazy = true` loads on first use
  (one of its commands or keys, an event, a matching folder, or
  `h7.require`). Its commands and keys are listed before it loads.
- **Registry v2.** `index.v2.json` lists every version of each plugin,
  its builds, release notes and why a version was yanked. `/plugin
  install` and `/plugin update` read it.
- **New plugin APIs.** `h7.http` for plugins that declare the hosts they
  call (with an allowlist, address pinning and limits); secrets as
  handles bound to hosts; exports between plugins (`h7.provide`,
  `h7.use`); OS notifications (`h7.os.notify`); search over every Claude
  chat (`h7.history`); and `h7.plugins` for plugin managers.
- **Claude hooks, observe-only.** Plugins can watch Claude's hook calls.
  Off by default.
- `h7 plugin check` checks a plugin folder's manifest without running it.

**Chats and threads**

- **Notifications.** The new default plugin `notifications` shows an OS
  notification when a thread needs you, finishes a long turn while you
  are away, or fails.
- **`/search <words>`** finds any Claude chat on this computer; `enter`
  opens it.
- **Groups and tags.** The threads list groups threads by repository
  (worktrees included) or folder; `/group by` and `/tag` change it.
- **`/wt` worktrees.** The new plugin `worktrees`: `/wt new <branch>
  <task>` starts a thread in its own git worktree; `/wt list`, `/wt rm`
  and `/wt prune` manage them.
- **Per-thread usage.** `/usage` has a by-thread tab with the real
  per-turn costs Claude reports.
- **Auto mode**, a permission mode matching Claude Code's auto mode.

**Tools for developers**

- **`h7 debug`** watches, filters and records what the server does: each
  Claude process's input and output, each plugin's entries, times and
  errors, request timings (`h7 debug stats`), and a Chrome trace for
  Perfetto (`h7 debug chrome`).
- **`h7 dev`** runs a checkout in a separate dev home and reloads it as
  you edit; its window shows a `dev <branch>@<commit>` badge.
- **Request lanes.** The server runs requests in lanes, with admission
  limits.

**Releases and installs**

- **Nightly channel.** `h7 update --channel nightly` (or the installers'
  `--channel nightly` / `-Channel nightly`) follows a nightly build of
  staging; `h7 update --channel stable` goes back.
- **Pull request previews.** `h7 update --pr N` tries a pull request's
  preview build.
- **More platforms.** Builds for Linux arm64 and Windows on Arm. Linux
  builds are made against glibc 2.28, so they run on Debian 10, RHEL 8,
  Ubuntu 20.04 and newer.
- **Docker server image** `ghcr.io/hkfe/h7-server`, and a server-only
  archive with a systemd user unit.
- **Package recipes.** Every release carries a Homebrew formula, a Scoop
  manifest, winget manifests and .deb packages. `h7 update` defers to the
  package manager that installed H7.

### Changed

- The default plugins `working`, `status`, `saver`, `git`, `themes` and
  `discord` use the new plugin format: their settings are checked, shown
  in `/plugin info` and editable with `/plugin settings`.
- Bypass permissions can be turned on in the middle of a chat, without
  restarting H7.
- Dispatch: the bot opens the pull request for a dispatch, so whoever
  filed it can review it.

### Fixed

- Threads no longer show a spurious "needs input" or skip deep research.
- Reloading a plugin no longer replaces the home screen in every window.
- `h7.store`: exact numbers, long names, durable syncs, timers in
  libraries, a safer shutdown, and purges that are safe while H7 runs.
- The TUI gives up on a server that never answers, after 15 seconds,
  instead of waiting forever.
- The usage and timeline views say they need H7 0.3.0 or newer when the
  server is older.
- The registry lists every plugin added since it landed.

## [0.3.0] - 2026-12-18

### Added

- **Backends (experimental).** A thread can run on agent CLIs other than
  Claude Code: an ACP driver for the Gemini CLI, OpenCode and any ACP
  agent, and a Codex CLI driver over its app-server. A registry lists the
  agent CLIs a thread can run on; protocol 7 adds `backends.list`.
- **Fork a thread.** `/fork [name]` (the default `fork` plugin) starts a
  new thread from the one you are in.
- **"Don't ask again" where you choose.** An approval rule can apply to the
  session, the folder or everywhere, and is kept in `config.toml`. The
  default `approvals` plugin adds deny and ask lists.
- **`h7 bug`.** Writes a scrubbed local bug report; `h7 bug --issue` files
  it on GitHub after you say yes. The server and the window keep private
  crash records, and the server notices an unclean exit at the next start.
- **Plugin manifests (schema 2).** `plugin.toml` declares a plugin's
  settings (`h7.settings`, `settings_changed`), its permissions (the
  question shows the reason), what it needs, and the problems it can raise
  (`ctx.problem`, `h7.fail`). A runtime's plugins are checked together and
  load after what they need.
- **More plugin API.** `h7.store` (a key-value store per plugin); `h7.emit`,
  an event bus across runtimes; entry points run as tasks, with futures,
  `:await` and `h7.spawn`; `h7.error` and a strict JSON codec;
  `h7.api.version` and `h7.api.has`; `h7.fs.find_up` and `h7.fs.exists`;
  `h7.scrub`; `h7.history.scan` and `h7.history.usage`;
  `h7.approvals.on_request`; per-plugin chat meta; times on every event
  and history entry. Plugins can open a chat by id, put a bar cell in a
  list piece, and see the connected clients (so does `/version`).
- **Plugin tools.** `h7 plugin new`, `test` and `types`;
  `h7-server plugin-test`; `h7.d.luau` type definitions. An install that
  stops part-way is undone. `h7pkg remove` keeps a plugin's data
  (`--purge` deletes it). Lockfile version 2.
- **Plugin health.** Load and entry times, overruns, errors and a log per
  plugin, shown at the end of `/plugin info`.
- **Two opt-in plugins:** `usage` (`/usage` by day and model) and
  `timeline` (`/timeline` of a thread).
- **Protocol 7.** The hello negotiates 6 to 7 and a client says who it is;
  errors are typed, with retry hints. The window falls back to protocol 6
  against an older server. `h7-client` is a Rust client for the protocol.
- **h7.dev/docs:** a guide, the plugin directory, search, and a plugin API
  reference.

### Changed

- The source tree is reorganised: `protocol/`, `server/`, `clients/tui/`,
  `devtools/`. `h7 update` from a source install handles the move.
  Afterwards you may delete the leftover `tui/` folder in your clone (it
  holds only `node_modules` and `dist`).
- Discord is behind a cargo feature. Its settings move to
  `[plugins.discord]`; the old table still counts.
- `/plugin` passes arguments as JSON and runs only the commands a plugin
  lists.
- Default plugin trust follows the code that loads; `/plugins` stays
  global.
- H7 and h7pkg share the plugin folder lock.
- `config.toml` is written key by key and keeps its formatting.

### Fixed

- Shell approval rules check the command as sent, and a saved rule that
  skips the floor allows nothing.
- The server refuses to start when it cannot write the thread epoch.
- A plugin command that times out is an error, never a prompt to Claude.
- Control replies from Claude are never dropped.
- A timer or task that a plugin's `health()` leaves behind is dropped.
- h7pkg recovery no longer blocks every plugin command after an early kill.
- `h7.store` finishes a pending purge before the store is read.
- A schema-2 plugin may ask for history.
- The scrubber redacts a secret inside another key's value.
- A "don't ask again" from a v0.2 window no longer strands the call.
- `/plugin`: options before `reset-defaults` are read as options.

## [0.2.1] - 2026-12-18

### Added

- **The threads list (Ctrl+B).** Every live thread on the server: the one
  you are in, other windows' threads and background ones such as
  `/dispatch`'s agent. Threads that need you come first, each thread's
  subagents sit under it, and Enter opens any thread or agent (Esc goes
  back). The status line's "N need you" names the key.
- **The plan (Ctrl+T).** The todo list, with each agent under the todo it
  took.
- **`h7 update` for release installs.** An H7 unpacked from a release
  archive updates itself from GitHub Releases: it downloads this
  platform's archive, checks it against `SHA256SUMS`, installs it into
  `~/.h7/versions/` and switches `~/.h7/bin`, leaving the unpacked folder
  as it is. `--check`, `--rollback`, `--pre` (take pre-releases) and
  `--path` (put `~/.h7/bin` on the PATH).
- **Install in one line.** `curl -fsSL https://h7.dev/install.sh | sh` or
  `irm https://h7.dev/install.ps1 | iex`: asks for a release or a build
  from source and the folder, verifies the download, and sets up
  `h7 update`. Needs Python 3.9 or newer.
- **`/version`** shows H7's version and debug details.
- **Dispatch approve-to-merge.** The person who filed a dispatch is asked
  to review its pull request; an approval from someone with write access,
  or a `/approve` comment, merges it once CI passes, crediting each
  approver with a `Co-authored-by` line.
- **h7.dev** is a terminal-first page that plays an H7 session.

### Changed

- Plugin views are per window: a screen or popup one window opens no
  longer opens in the others.
- Background threads never vanish silently; a thread that cannot reopen
  after a restart is reported.
- Resumed chats keep their real times.
- Protocol 6 (the list piece, what a thread asks, which todo an agent
  took). Windows and server from 0.2.0 do not mix: update both, which
  `h7 update` does.
- Development moved to `staging`. CI runs only the jobs a change needs,
  behind one `ci` check, and reports flaky tests.

## [0.2.0] - 2026-12-18

Iteration 02: a new start. H7 is now a full-screen terminal app for Claude
Code, with a Rust server, a TypeScript window and Luau plugins. Iteration 01
(version 0.1.0, a Rust window for Claude Code and Codex) was never
released; its code stays in the git history only.

### Added

- **Server and windows.** One `h7-server` per machine (per H7 home) runs
  every chat. The `h7` window is a client: it starts the server when needed,
  and any number of windows can be open, on the same chat or on different
  ones. Closing a window does not stop its chat, and approvals wait for the
  next window. A window that loses the server reconnects and reopens its
  chat. Chats nobody has open go to sleep after 30 minutes and resume with
  `claude --resume` when used, also after a server restart. `h7 stop` stops
  the server.
- **Claude Code's own chats.** H7 keeps no copy of your chats: it lists
  Claude Code's sessions, so any Claude Code chat can be resumed in H7 and
  the other way round. Your settings, `CLAUDE.md`, MCP servers, slash
  commands and skills apply. Ctrl+R opens the chat list; the home screen
  shows this folder's recent chats. Chats can be renamed and pinned, and are
  named from what they are about.
- **The conversation.** Streaming answers, Markdown with tables, one line
  per tool call, batches folded by kind, inline diffs and short thinking
  summaries. Pasted images become chips, dropped files go in as `@path`,
  and `@` completes paths. `/model` (with effort) and `/mode` change only
  once Claude confirms.
- **Approvals and questions.** A card takes the input's place: allow, allow
  and don't ask again for the session, deny, or edit the input first.
  Answer keys are ignored for one second after a card appears. An approval
  is answered once, in every window. Claude's questions use the same card.
  The status line counts other chats that wait for you, and Ctrl+N opens
  the one that has waited longest.
- **Subagents and todos.** The status line counts agents by state. Ctrl+B
  opens a dashboard of every agent with its tool calls, tokens and
  transcript; you can switch into one. Ctrl+T shows the todo lists.
  Subagents ask for approval in the main chat.
- **Plugins.** Luau scripts run by the server, each in its own sandbox with
  time budgets; one that keeps failing is turned off. They add commands,
  keys, screens, popups, status segments and event hooks, and animate on a
  shared frame clock. Plugins that ask a model, run programs, start
  background agents, show Discord presence or turn approvals off must say
  so, and H7 asks you once. A folder's own plugins load only after you
  trust the folder.
- **Plugin API.** Plugins can reach threads by id (`h7.session`, `h7.with`,
  `h7.chat`), set timers (`h7.after`, `h7.every`) and follow subagent
  events. Driving a thread other than the one a plugin was called for needs
  the `sessions` permission. Permissions are kept per plugin and per folder:
  a folder plugin with the same name as one you allowed is asked again, and
  an edited default plugin is asked once.
- **Eleven default plugins** make up H7's own look: `motion`, `themes`,
  `status`, `agents`, `thinking`, `git`, `chats`, `models`, `working`,
  `saver` and `autotitle`. You can edit, turn off or remove each one.
- **The plugin registry** in `plugin-registry/`, checked against content
  hashes, with `h7 plugin` and `/plugin` to search, install, update and
  remove (needs Python). Optional plugins include `discord` (Rich Presence)
  and `dispatch` (`/dispatch` files an issue from your report and has a
  local agent open a pull request).
- **Install and update from source:** `install.py` builds H7 into
  `~/.h7/versions/`, and `h7 update` fetches, builds and switches to the new
  version, with `--rollback`.
- **Builds and releases:** `scripts/build` puts `h7` and `h7-server` in
  `dist/`. CI tests Rust, the TUI, the end-to-end path and the Python tools
  on Windows and Linux, and builds release archives for Windows, Linux and
  macOS (Apple Silicon and Intel).
- MIT licence.

### Security and fixes

Before this release, an adversarial review of the whole code base confirmed
343 problems. Almost all are fixed; about a dozen larger ones are left as
follow-ups. The main fixes:

- "Don't ask again" no longer approves chained or hidden commands (`a & b`,
  `(...)`, `$(...)`, line breaks), wrapper programs (`env`, `timeout`,
  shells, `git -C`), any file outside the approved folder, or any web host
  other than the approved one. Plan approvals never get a rule.
- On Windows, only you can open the server's pipe, and the window checks
  that the server it talks to is yours.
- The plugin installer rejects unsafe plugin names, so a registry entry can
  never delete folders outside your plugins.
- A folder's `.claude` hooks and MCP servers do not run until you trust the
  folder.
- `/dispatch` never reads public issue comments, publishes no chat content,
  and scrubs more kinds of secrets from what it files.
- Plugin permission questions no longer preselect Allow, show their full
  text, and name every program they allow.
- Large pastes and many images are refused with a reason instead of
  dropping the window's connection; messages starting with `<` stay in the
  transcript; long code lines no longer slow the window down.

### Known limits

- Claude Code is the only backend.
- "Don't ask again" rules belong to the chat in H7 (kept across restarts);
  they are not saved to Claude Code's settings.
- A `claude` still running outside H7 is not shown as live, and resuming its
  chat in H7 at the same time splits it.
