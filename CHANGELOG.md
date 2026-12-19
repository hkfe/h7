# Changelog

All notable changes to H7 are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0] - 2026-12-19

### Added

- **Plugin registry.** `index.v2.json` lists each plugin's versions, builds,
  release notes and reasons for yanking a version. `/plugin install` and
  `/plugin update` read it, so schema-2 plugins install from the registry.
- **Settings forms.** `/plugin settings <name>` opens a schema-2 plugin's
  settings as a form: typed fields, errors next to each one, `ctrl+s`
  saves to `[plugins.<name>]` in `config.toml`, and a save from a second
  window that would overwrite the first is refused.
- **`/plugins`, the plugin manager** (a default plugin). It lists every
  plugin with its state, version and load time, problems first; `tab`
  shows the registry's plugins (`enter` composes the install), the
  updates with their release notes, what each costs (`o` sorts), then what
  is wrong; `enter` opens a plugin's log, `h` its health; `d` turns a
  plugin on or off; `s` opens its settings.
- **`h7.plugins` for plugin managers.** A plugin with the `manage`
  permission lists every plugin and its state, reads each one's costs,
  log and health, reads what the registry has (`h7.plugins.registry`),
  looks up an error code, and turns plugins on or off.
- **Lazy plugins.** A schema-2 plugin with `[load] lazy = true` loads on
  first use: one of its declared commands or keys, an event in
  `load.events`, a session opening in a folder matching `load.files`, or
  `h7.require`. Its commands and keys are listed before it loads.
- Server: requests run in lanes, with admission limits (#569)
- [Dispatch #601] Feature: Add an auto permission mode matching Claude Code's auto mode (#607)
- `h7 update --channel nightly` follows nightly builds of staging, and `h7 update --pr N` tries a pull request's preview build; `h7 update --channel stable` goes back. (#611)
- h7-server: the network core for h7.http (allowlist, address pinning, limits) (#612)
- Plugins can show OS notifications (h7.os.notify, permission notify) (#613)
- Plugins: a lazy plugin loads on first use (#614)
- h7-lua: exports between plugins (h7.provide, h7.use) that run as the caller (#615)
- Plugins can search every Claude chat (h7.history.index, search, purge) --- (#618)
- Release builds for Linux arm64 and Windows on Arm; Linux builds run on glibc 2.28 and newer. (#619)
- Registry: index.v2.json lists every version, its builds and notes (#620)
- Server: a debug tap of what the server does, bounded and redacted (#621)
- A server image, `ghcr.io/hkfe/h7-server`, and a server-only archive with a systemd user unit, in every release. (#622)
- h7-lua: h7.http for plugins that declare network hosts (#623)
- Threads list: threads grouped by repository (worktrees included) or folder, with `/group by` and `/tag`. --- (#624)
- h7 debug: watch, filter and record what the server does (#625)
- Every release carries a Homebrew formula, a Scoop manifest, winget manifests and .deb packages; `h7 update` defers to the package manager that installed H7. (#626)
- Protocol: a form piece and ui.form.reply, behind ui.form (#627)
- h7 dev: run a checkout in a dev home and reload it as you edit (#628)
- `/usage`: a by-thread tab with the real per-turn costs Claude reports. --- (#629)
- Claude hooks: observe hook calls from plugins (off by default) (#631)
- CI: keep and summarise the evidence of failed server tests (#632)
- New plugin `worktrees`: `/wt new <branch> <task>` starts a thread in its own git worktree; `/wt list`, `/wt rm`, `/wt prune`. --- (#633)
- The installers take `--channel nightly` (`-Channel nightly` on Windows) to install the nightly build of staging. (#634)
- Discord 0.3.0: settings declared in plugin.toml (schema 2) (#635)
- h7 debug stats: request times, errors and unanswered requests in a recording (#636)
- h7-qa: expect_tap, and a scenario where one client watches another (#637)
- `/search <words>`: find any Claude chat on this computer; enter opens it. (#638)
- New default plugin `notifications`: OS notifications when a thread needs you, finishes a long turn while you are away, or fails. (#639)
- TUI: settings forms (#640)
- Plugins: /plugin settings opens a plugin's settings form (#641)
- Plugins: the installer reads index.v2.json (#643)
- Plugins: h7.plugins for plugin managers (#644)
- Plugins: /plugins, the plugin manager (#645)
- Server: H7_TRACE_DIR writes every tap record to a file; failed tests keep it (#646)
- h7-lua: secrets as handles bound to hosts (#647)
- h7 debug --kind claude: the tap shows each claude process's stdin, stdout and stderr (#650)
- h7 plugin check: a plugin folder's manifest checked without running it (#651)
- Plugins: the manager's Browse and Updates, from the registry (#653)
- h7-qa: requests in flight with as, await and before (#655)
- Plugins: working, status, saver, git and themes move to schema 2 (#656)
- h7 debug --kind plugin: each plugin entry, its time, errors and overruns (#657)
- h7 debug chrome: a recording as a Chrome trace for Perfetto (#658)
- TUI: a dev window shows a dev <branch>@<commit> badge and says so to the server (#659)
- h7-qa record: what one client did in a recording becomes a scenario (#660)
- h7 debug stats: each plugin's entries, times, errors and overruns (#661)
- TUI: a dev window restarted by a saved file goes back to its chat (#662)
- Plugins: /plugins finds plugins by their words (#664)

### Changed

- **discord 0.3.0** declares its settings in `plugin.toml` (schema 2):
  they are checked, shown in `/plugin info discord`, and editable with
  `/plugin settings discord`.

### Fixed

- [Dispatch #604] Fix: Threads show spurious 'needs input' and skip deep research (#605)
- [Dispatch #603] Fix: Plugin reload replaces home screen with mplugin reloaded in all windows (#606)
- [Dispatch #602] Fix: Bypass permissions unavailable until H7 restarts with it enabled (#608)
- Usage and timeline: need H7 0.3.0 --- (#609)
- Dispatch: the App opens the pull request so the filer can review it (#610)
- h7.store: exact numbers, long names, durable syncs, library timers, safer shutdown and purge (#617)
- h7.store: purges with ids, safe while H7 runs (#642)
- Registry: index.v2.json lists the plugins added since it landed (#648)
- Tests: the 13 MB question test waits up to 60 s for the question (#649)
- TUI: give up on a server that never answers hello, after 15 s (#652)
- Docs: the plugin directory reads index.v2.json too (#654)
- None (worktrees is new since 0.3.0) (#667)
- None (the nightly channel is new since 0.3.0) (#668)
- None (settings forms are new since 0.3.0) (#669)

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
