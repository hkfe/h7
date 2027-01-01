# Changelog

All notable changes to H7, by release and then by day (newest first).
Each release opens with an **Overall** summary; each entry says what
changed for users, a `Technical:` line when it matters to plugin or client
authors, and who did it. Releases follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html);
the headings follow [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

- **`Plugins:Registry` and `Plugins:Detail` work.** `Registry` lists
  each registry plugin at its newest version with the version installed
  here and its one-line note. `Detail` gives a plugin's README, text captures,
  permissions, the permission changes of an update and since the previous
  version, and the update's notes. A version other than the installed
  one is read from its checked build in the registry.
- **Plugins reads and writes another plugin's settings, keys and
  grants.** `Plugins:SettingsOf`, `SaveSettings`, `KeysOf`, `Rebind`,
  `Grants` and `Revoke` (the `manage` scope, official plugins only) now
  work in H7 instead of failing with `h7/unavailable`. They read and write
  `config.toml` (`[plugins.<name>]`, `[keys]` and `[approvals] allow`)
  with the same checks as the settings form. The `h7 plugin test` mock
  refuses and fails as H7 does, and one script checks both.
- **`H7_PLUGIN_INDEX`** points the server at another plugin index: a URL
  or a folder (a mirror).
### Upgrading

- Threads that changed their agent with `/backend` are kept in
  `backend-threads.json`. An older H7 does not list them; they are back
  after an update.

### Added

- **`/backend` changes the coding agent of a thread, in place.**
  `/backend codex` lets Codex take over the thread you are in, and
  `/backend claude` goes back. The thread keeps its history, title, folder
  and cost; the model and effort are reset, and so is a permission mode
  other than `default`, `acceptEdits` and `plan`. Your next message sends
  the earlier conversation, up to 60,000 characters, to the other
  provider: see [Backends](docs/backends.md#switch-backends). Only Claude
  Code and Codex can do this. Plugins get `Session:Swap(backend)`,
  with the new Sessions scope `swap`, which you approve when you install one.
- **At a usage limit, H7 offers the other agent.** When Claude Code or
  Codex has used 90% of its plan's 5-hour or weekly limit, and again when
  it reaches it, H7 offers to change the thread to the other one, once each
  until the limit resets, for all threads together. It says how much the
  other agent has left and to whom the conversation goes. There is no offer
  if that one is off or used up too, and nothing changes unless you choose
  it. Codex threads now show their usage limits as Claude's do, and wait
  for the reset the same way. Plugins get `Backends:Usage(id)`.

### Changed

- **`/backend <id> --new` opens a new thread on another coding agent**, as
  `/backend <id>` did in 0.5.0.

### Changed

- **The Plugins service is stable.** Every member works, which lifts the
  0.5.0 known limit "The Plugins service is a preview". A manage member
  still throws `h7/scope_denied` without the `manage` scope or for a
  plugin that is not official. `KeysOf` checks `win` but does not apply
  the folder's unbinds yet.
- **`h7 update` and `h7 plugin` failures carry an error code and exit
  with its class's status.** A failure line ends with its code, such as
  `h7/update_failed`, then the code's next step. Scripts that check for
  exit status 1 after a failure see other numbers now: a failed
  `h7 update` or `h7 plugin` run exits 5 instead of 1, `h7 update` on a
  managed install exits 5 instead of 0 or 2, and `h7 plugin migrate` and
  `h7 plugin reset-defaults` exit 2 instead of 1. Wrong usage still exits
  2, and Ctrl+C exits 130.

### Fixed

- **H7 0.6 no longer installs plugins built for H7 0.5.** agents,
  backend, groups, models, status and thinking use H7 0.5's services and
  do not start on 0.6. The registry marks them for H7 0.5 (`h7 = "<0.6.0"`
  in `plugins/registry.toml`): `h7 plugin search` says so, install on 0.6
  refuses them with the H7 they need, and the plugin library marks their
  pages. Their source stays.
- **autotitle no longer floods notices.** It caught up every open chat at
  once as it loaded, past H7's limit on model calls, and its 24-token cap
  failed on models that think. autotitle 0.5.3 asks for one title at a
  time with room to think, retries a failed one once, and shows at most
  one notice per run.
- **`/plugin` alone shows a short help, as one notice.** In a window it
  printed `h7 plugin`'s whole usage as about 55 notices, one per row,
  commands a window cannot run included. It now lists the commands a
  window runs and points to `h7 plugin --help`; any multi-line answer of
  `/plugin` stays one notice.
- **A plugin's small model calls no longer fail on models that think.**
  `Model:Complete`'s `MaxTokens` was the model's hard output cap, so a
  small one (autotitle asked for 24) failed with "exceeded the 24 output
  token maximum" and was still billed. The cap is now at least 4096, and
  `MaxTokens` only cuts the answer. A call past H7's 4 at once now waits
  up to 30 seconds for a place instead of failing at once with "too many
  model calls at once".

- **`/plugins` Profile works on H7 0.5.0.** Opening the Profile tab failed
  and turned the manager off, as 0.5.0's `Plugins:Costs` lacks the
  profiler's numbers. manager 0.6.1 shows those as unknown.
- **A closed thread stays closed after a crash.** `session.close` now
  answers only once `threads.json` no longer holds the thread, so a crash
  right after the answer cannot bring it back.
- **A failed turn's notice shows as an error.** The notices a coding agent
  or H7 itself sends about a thread now carry a level: a failed turn, a
  message that was not sent or a refused request is an error; a resume
  that could not happen, a denied tool call or a paused queue is a
  warning. The TUI marks them so, and plugins get the level in
  `Sessions.Notice` (it was always `info`), so the `notifications` plugin
  can name why a turn failed. News stays `info`.
- A plugin's `Then` on a Plugins Future (Reload, Health, Registry,
  Detail) ran only once something else woke the plugin; it now runs at
  the next tick.

## [0.5.0] - 2026-12-24

### Breaking: plugin authors

- **0.5.0 is plugin API v2, and v1 plugins no longer load.** A plugin
  written for 0.4 (schema 1 or 2, or no manifest, `init.luau` with the
  `h7` table) and a loose `.luau` script are not loaded. `/plugins` lists
  such a plugin as `needs-migrate`, `h7 plugin list` marks it
  `needs migrate`, and one notice per plugin (also in `server.log`) names
  the problem `h7/needs_migrate`. H7 starts as usual. Run
  **`h7 plugin migrate <folder>`**, finish its `-- TODO(migrate)` lines,
  then `h7 plugin check` and `h7 plugin test`. The guide is
  [Migrating from v1](docs/plugins/guide/migrating.md). No v1 code
  loads at all, H7's own included: every Official plugin is v2.
- **A plugin is a schema 3 folder**: `plugin.toml` with `[services]`
  (each service it uses, with scopes), `[load]`, `[keys.<action>]` and
  `[settings]`, and `src/init.luau` in `--!strict` Luau. Each plugin runs
  in its own VM; plugins share code through declared exports, not
  `h7.require`.
- **Folder plugins are gone.** H7 no longer loads `.h7/scripts` from a
  chat's folder, and the trust it kept for them is dropped. A folder can
  still recommend a plugin, which you install as your own.
- **Registry plugins are signed.** The index at h7.adam.lol/plugins and
  each build in it carry ed25519 signatures against the keys H7 ships. CI
  signs community and verified builds; Official builds are also
  counter-signed offline with the release key. An install from
  `/plugins`, `h7 plugin install` or `/plugin install` checks them. The
  v1 indexes under `plugin-registry/` stay, frozen, for 0.4 clients.

### Upgrading

- **The first start of 0.5.0 upgrades a 0.4 home, once.** `~/.h7/scripts/`
  moves to `~/.h7/scripts.v1/`, untouched, and this H7's default plugins
  are installed in a new `scripts/`; a default you removed stays removed.
  The first window hears which edited defaults and which of your own v1
  plugins were kept in `scripts.v1/`. Your own v2 plugins stay. Settings
  under `[plugins.<name>]` keep their values where the setting kept its
  name; old top-level `[<name>]` tables are no longer read (one notice
  lists them). `trusted.json` drops the permissions of folder plugins and
  keeps the folders trusted for their Claude settings. A `scripts/` that
  is a link is renamed itself, leaving what it links to alone; a missing
  or damaged `scripts/lock.json` no longer keeps the defaults away. An
  upgrade that fails part way puts everything back and tries again at the
  next start. `h7 update` and `h7 plugin` run `h7-server seed`, which
  upgrades the home the same way before it installs anything, so an
  update to 0.5.0 upgrades it too.
- **Going back to 0.4 is by hand**: no 0.4 release undoes the upgrade.
  Stop H7 (`h7 stop`), delete what is in `~/.h7/scripts/` and move what is
  in `~/.h7/scripts.v1/` back into it, delete `~/.h7/v2-home`, then
  install 0.4.1 (`h7 update --rollback`, or the 0.4.1 installer). Trust for
  folder plugins does not come back. See "Going back to 0.4" in
  [Migrating from v1](docs/plugins/guide/migrating.md).
- **Plugin data is kept.** v1 store data and per-chat plugin meta stay
  where they were, and each default takes its own in on its first load
  (`Storage:Migrate(store, 0, fn)`): `groups` keeps your tags and the
  grouping chosen with `/group by`, and `usage` keeps its thread costs.
- **`worktrees`, `dispatch` and `usage` are now defaults**, installed with
  the others on the first start.
- A Codex thread is kept in two new files in the H7 home:
  `backend-threads.json` (which backend each thread runs on) and one
  `transcript-*.json` per thread. `threads.json` stays as it was, so an
  older H7 still reads it, but it ignores the new files: after a
  downgrade, Codex threads do not reopen.

### Known limits in 0.5.0

- **Plugin Tools reach Claude Code threads only.** Codex and ACP threads
  do not get them yet, and `Tools.Called` does not fire yet.
- **Plugin Tools are not available yet.** A manifest that declares
  `[tools]` or the `tools` service is refused, so no plugin gives the
  agent tools in 0.5.0. Tools reach the agent over MCP in a 0.5.x update.
- **The Plugins service is a preview.** `All`, `Install`, `Update`,
  `Remove`, `Enable`, `Reload`, `Costs`, `Health` and `Log` work.
  `Registry`, `Detail`, `SettingsOf`, `SaveSettings`, `KeysOf`, `Rebind`,
  `Grants` and `Revoke` fail with `h7/unavailable`, and `Update` returns
  one job.
- **`/plugins` does not do everything 0.4's did yet.** Browse and Updates
  are not served: they point to `h7 plugin search` and
  `h7 plugin install` (and `u` and `U` still update). The detail page
  shows health, costs and the log, but not the README, permissions,
  settings or keys. Profile shows load time, memory, errors
  and per-entry costs, but not yet each plugin's calls, p95, total time
  or recomputes.

### Added

- **`Plugins:Costs` gives the profiler's numbers.** Each plugin's cost
  now has what loaded it (`Trigger`), its `Calls`, plugin-wide `P95Ms`,
  `TotalMs` and `RecomputesPerSec`, and each entry its `TotalMs`, as
  `Plugins.d.luau` declares, so `/plugins` Profile can show them.
- **Windows know their size, focus and idle time.** The window tells the
  server its size on start and on each resize, when the terminal gains or
  loses the focus, and when you last pressed a key or clicked (at most
  every two seconds while you type). Plugins read them with
  `Window.Size`, `Window.Focused`, `Window.IdleMs` and `Windows.Focused`,
  so `notifications` stays quiet while you look at the window. A terminal
  that does not report focus leaves the window counted as focused.
- **H7 runs schema 3 plugins (plugin API v2).** Each loads in its own VM,
  at start (`eager = true`) or on a command, key, event or file it
  declares (`[load] on`). A v2 command that fails shows a short notice
  and is never sent to Claude; the error itself goes to `server.log`. A
  plugin that runs out of memory is restarted once, and one that keeps
  failing is turned off with one notice. A schema 3 folder H7 cannot load
  says so once.
- **Services.** A plugin asks for what it uses, and the user grants it:
  UI, Input, Log, Tasks, Notify, Clipboard, Theme, Settings, Storage,
  Secrets, Net, Exec, Fs, Sessions, Windows, Chat, History, Agents,
  Approvals, Model, Backends, Git, Workspace, Presence, Plugins (preview)
  and Prompt (preview). Each is versioned on its own and typed in
  `apis/`; the reference is at
  [h7.adam.lol/docs/plugins/api](docs/plugins/api/index.md).
- **UI components and surfaces.** Plugins describe views as trees that
  the server diffs and the window draws: `Text`, `Row`, `Column`,
  `Stack`, `Box`, `Spacer`, `List`, `Table`, `Tree`, `Tabs`, `Progress`,
  `Spinner`, `Badge`, `KeyHint`, `Time`, `Markdown`, `Code`, `Diff`, and
  forms with `TextField`, `NumberField`, `Toggle` and `Select`. They
  show as bar segments, row decorations and custom transcript rows,
  splits, floats, full screens, toasts and notices (protocol 8; an older
  window gets a notice instead).
- **Keys are actions** named `<plugin>.<name>`, rebound in `[keys]`, with
  a leader key (`ctrl+space`), chords and a which-key hint. H7's own keys
  stay H7's.
- **Reactive values and signals** with batched updates, and a fault book
  and log ring per plugin.
- **Plugin tools for the agent.** A plugin declares tools in
  `[tools.<name>]` (with an inline JSON Schema `input`) and serves them
  with `Tools:Register`. Each Claude Code thread whose folder does not
  turn the plugin off (`.h7/config.toml [plugins] disabled`) gets them
  over MCP as `mcp__h7__<plugin>_<tool>`, listed before the plugin loads.
  The first call loads a lazy plugin. Every call goes through H7's
  approval gate like any tool: H7 never allows its own tools by itself.
  `h7 plugin new --with tools` makes one.
- **Context chips.** With Prompt, a plugin attaches context to a thread's
  next message, shown as a chip above the composer that you can open or
  remove.
- **Tooling:** `h7 plugin new`, `check [--fix]` (layout, H7 lints, strict
  types, StyLua and selene through a pinned toolchain), `test`, `dev`
  (reload on save), `play`, `pack`, `publish` and `migrate`.
- **`h7 plugin migrate [path]`** rewrites a v1 plugin for plugin API v2:
  the `src/` layout, a schema 3 manifest with `[services]`, and the calls
  that have a direct v2 form. The rest is marked `-- TODO(migrate): ...`
  and listed by file and line.
- **`h7 plugin test` runs schema 3 plugins in a fake H7.** Specs get
  `describe`, `it`, `beforeEach` and `expect` (with `.never` and
  snapshots in `tests/snapshots/`), and `H7Test.new()`: a mock for each
  declared service, a fake clock, and windows that render to text.
  `--update` rewrites snapshots and `-k <pattern>` picks cases.
- **The Official plugins are ported to API v2:** agents, status,
  approvals, git (with the pull request follower), notifications, chats,
  models, themes, motion, backend, dispatch, worktrees, fork, groups,
  usage, autotitle, thinking, working, saver, manager (`/plugins`), and
  discord (not a default). sparkle is folded into motion.
- **Signed plugin publishing.** After a merge to `staging`, CI signs new
  registry builds and the plugin index and serves them at
  h7.adam.lol/plugins/. Official builds wait for the offline
  counter-signature, and a plugin that needs a service version no stable
  H7 has yet waits for that release (`tools/sign_plugin.py`,
  `tools/plugin-keys-setup.ps1`).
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
- **Plugin model calls run on Claude Code.** `Model:Complete` uses the
  thread's backend when it can answer one-off questions (only Claude Code
  can today), else Claude Code, so automatic titles work on Codex threads
  too. A `Backend` named that cannot answer is refused. A Codex thread's
  effort is checked against Codex's own levels.
- **`/backend` switches coding agents.** `/backend` lists Claude Code,
  Codex, Gemini, OpenCode and your ACP agents; `/backend <id>` opens a
  new thread on that agent in the same folder and switches the window to
  it. The previous thread stays in the threads list. An agent starts in
  `config.toml`'s `permission_mode` only if it offers that mode. Plugins
  get the same with `Window:SwitchBackend(session, backend, { Name })`
  (Windows, scope `drive`) and the agents with `Backends.All`.
- R7a: parse rate_limit_event into the plan's limits (#700)
- M1.1: land apis/ and type-check its bundle (#701)
- M7.2: h7-server mcp stdio shim (#703)
- R4: one pager for approval input and tool output (#704)
- R10: disk-full safe atomic writes (#707)
- `h7 update` tests a new build before it switches to it: `h7-server --version`, then a server in a temporary home that must listen. It also checks that `h7 --version` says the same version and that the build has h7up. A build that fails is refused, and H7 stays on the version it had. (#708)
- One `h7 update` (or `install.py`) runs at a time in an H7 home: another waits for it, up to 5 minutes, then stops and changes nothing. (#708)
- `h7 update` finishes a switch that was interrupted, and never replaces the previous version with a build that failed its self-test. Do not merge until the owner reviews. --- (#708)
- M2.4: Luau toolchain fetcher with pinned, hashed downloads (#709)
- R2a: persistent server-side queue with ids, revs and edits (#710)
- R11: Lock-hold timing per call site in h7 debug stats (#711)
- R6: Keep an environment per thread (#713)
- M2.1: Manifest schema 3 (#714)
- M5.1: Protocol 8 view messages (#715)
- M6.5: h7 plugin migrate codemod (#716)
- R5: crash and restart with receipts (#717)
- M0.2: golden captures of v1 for the refactors (#718)
- M7.3: MCP launch config, tokens and tool registry (#722)
- R7b: "resume at" after a usage limit (#725)
- M2.2: Plugin layout check and H7 lints (#726)
- M5.3: Generic TUI renderer for plugin view nodes (#727)
- `h7 update` waits until no thread runs a turn or waits for an answer before it switches, and lists what it waits for. Open windows show `update <version> ready, switches when idle`. `h7 update --now` switches at once. `h7 stop --when-idle` stops the server the same way. Do not merge until the owner reviews. --- (#728)
- R2b: Esc and failed turns pause the queue (#730)
- R12a: Co-author commits made in threads (#731)
- R2c: Queue above the composer, editable from any window (#732)
- M1.2: apigen reads apis/, --check and the semver gate (#733)
- M2.5: h7 plugin new and h7 plugin check (#734)
- M5.4: Components wave A and their prop schemas (#737)
- M1.3: apigen writes the registry, bundles, component schema and docs (#738)
- R2d: Steer into a running turn, behind a probe (#740)
- M5.5: Components wave B: List, Table, Tree and Tabs (#741)
- The entries are under Unreleased in CHANGELOG.md. (#742)
- M1.4: h7-api crate skeleton with Notify, Clipboard, Tasks and Log hosts (#743)
- M3.1: One Luau VM per plugin on a worker pool (#745)
- M5.6: Markdown, Code, Diff and form components (#746)
- M3.2: Signals runtime with deferred delivery (#747)
- M3.3: Reactive values with batching per entry (#750)
- M5.2: Server-side view trees and keyed differ (#759)
- M2.3: Per-plugin type generation for settings, stores and exports (#762)
- M4.1: Tasks and Log service hosts (#763)
- M4.3: Net, Exec, Fs and Secrets service hosts (#764)
- M5.12: Protocol-7 fallback notice for plugin UI (#765)
- M3.4: Cross-VM exports with Futures and value mirrors (#767)
- M5.7: Plugin segments in the bars (#770)
- /model lists the thread's agent's models, not a fixed list (#771)
- Switch coding agent with /backend (#774)
- M5.8: Row decorations, custom rows and transcript mode (#779)
- M2.6: Plugin test harness for schema 3 plugins (#781)
- M4.2: Settings and Storage hosts (#784)
- M4.4: Theme, Notify and Clipboard services (#786)
- M7.6: Codex and ACP agents get H7's MCP server (#787)
- M7.4: Tools service host with lazy tool triggers, budgets and output limits (#788)
- None (not wired to a user command yet). Stacked on h7-050/m6-1. Do not merge until the owner reviews. Codex review owed after Dec 26. (#789)
- M7.7: context chips for the next message (#790)
- M3.5: lazy triggers in the runtime (#791)
- M7.5: Approval gate for H7 tools and read-only install rules (#794)
- M3.6: Fault book, problems rate limit and log ring per plugin (#795)
- M5.9: Plugin splits, floats and screens (#796)
- M4.5: Sessions and Windows service hosts (#797)
- M4.7: Agents and Approvals service hosts (#798)
- M9.4: h7.dev/plugins library site (#799)
- None (not wired to a user command yet). Stacked on h7-050/m6-2. Do not merge until the owner reviews. Codex review owed after Dec 26. --- (#801)
- M4.8: Model and Backends service hosts (#802)
- M5.10: Key map registry, leader chords and which-key (#803)
- M4.6: Chat and History service hosts; delete h7-search (#804)
- M3.8: profile each plugin VM and time the startup budget in CI (#806)
- M4.9: Workspace and Git service hosts (#807)
- M8.5a: manager port, the /plugins lists and tabs (#810)
- M8.1: Port agents and status to the plugin API v2 (#811)
- M8.5: port chats, models, themes and motion to plugin API v2 (#812)
- M8.7: port usage, autotitle and thinking to plugin API v2 (#813)
- Added `h7 plugin dev` (load a plugin folder you work on, reloaded and checked on save) and `h7 plugin play` (try a plugin in a playground with scripted Claude scenarios). Stacked on h7-050/m6-3. Do not merge until the owner reviews. Codex review owed after Dec 26. (#814)
- M4.10: Presence and Plugins service hosts (#815)
- M8.5b: manager plugin detail page (#816)
- M6.6: h7 plugin pack and publish (#817)
- M8.5c: manager Profile and Logs tabs, dev plugins (#818)
- M9.3: Sign plugin builds and publish the index (#819)
- M3.1b: Run schema 3 plugins in the server (#825)
- M8.3: port discord and notifications to the plugin API v2 (#827)
- M8.2: Port approvals and git (with the PR follower) to plugin API v2 (#828)
- M8.4: Port dispatch to plugin API v2 (#830)
- `/model` lists the models Codex reports, with the efforts each one takes. (#831)
- `/model` lists the models Claude Code reports, with the efforts each one takes. (#832)
- Devbox: Terraform for the Azure VM and Tailscale (#836)
- Devbox: box scheduler and devbox-job (#837)
- M3.1c: wire the M4 services, consent and load triggers into v2 plugins (#838)
- Devbox: client CLI (#839)
- M8.10: upgrade a 0.4 home on the first start (#842)
- Devbox: NixOS flake for the box (#845)
- M3.1d: v2 runtime services for the M8 ports (#851)
- Devbox: lock provider checksums for Linux and macOS too (#853)
- Devbox deploy: a plan with changes is not a failure (#854)
- Devbox: seal box secrets to devbox-us-1 (#855)
- Devbox: client secrets for devbox-us-1 (#856)
- Devbox: a 128 GB data disk, with cleanup sized for it (#857)
- Devbox: unlock the data disk for one replace (#858)
- Devbox: lock the data disk again (#859)
- Devbox: a live dashboard page (#863)
- M8.8: port working and saver to plugin API v2 (#864)
- devbox ci: run the Linux CI jobs a change needs on the devbox (#866)
- Devbox: dashboard redesign and observability (#867)
- Harden: fuzz for 0.5.0 (#872)
- Harden: flake-lua-api for 0.5.0 (#873)
- Harden: upgrade-matrix for 0.5.0 (#875)
- Devbox: setup and doctor commands, a short onboarding guide and an admin guide (#882)
- M8: port /backend to plugin API v2 (#897)
- Rules: no rule for a drive spelled inside a path or a drive root (#930)
- Saver: the caption's twinkling star (P-MOTION-03 follow-up to #812) (#932)
- M8: port /plugins (manager) to plugin API v2; drop sparkle and the v1 allow-list (#939)

### Changed

- **`h7 plugin check` installs the Luau tools itself.** On first use it
  downloads the pinned luau-lsp, StyLua and selene into `~/.h7/tools`,
  checked against the SHA-256s H7 ships, as `h7 plugin tools` does. A tool
  it cannot install now fails its stage with an error that says why and
  how to install it by hand (`h7 plugin tools`, or `--offline <dir>`
  without network); it was only a warning. `--no-fetch` downloads nothing
  and skips those stages with a warning, as before. On a platform with no
  build of a tool, its stage is still skipped with a warning.
- **`h7 plugin install` and `h7 plugin update` check signatures.** They
  install from the signed index with the same code as `/plugins`: the
  index's signature, then each build's hash, signature and tier, against
  the keys H7 ships. A build that fails is refused (`h7/signature`) and
  nothing is installed. When the signed index cannot be read (not
  published yet, or offline), nothing is installed either: H7 never falls
  back to unsigned files. A default plugin you removed still comes back
  from H7 itself. `/plugin install` and `/plugin update` in a window do
  the same; one that asks for permissions needs `--yes` there, or
  `h7 plugin install` in a terminal. `--registry` now names a mirror of
  the signed index (a folder or a URL); `--ref` and `--force` are no
  longer accepted by install and update.
- **`/plugins` is the plugin API v2 manager.** A full screen with the
  tabs Installed, Browse, Updates, Profile and Logs, and a detail page
  per plugin; `d`, `u`, `U`, `x`, `r` and `i` act on the selected
  plugin. Every default H7 ships is plugin API v2 code now, so H7 0.5
  loads no v1 plugin at all. On 0.5.0 Browse, Updates and parts of the
  detail page say they are not available yet.
- **`/plugins` Updates marks an update that asks for new permissions.**
  The row says what it adds (`permissions: + Net (api.example.com)  H7
  asks on update`), and the band says `confirming: answer H7's prompt`
  while H7 asks. The manager is 0.6.0.
- **H7 asks before a plugin install or update from `/plugins` adds
  permissions.** The question is H7's own pick-list, in every window and
  over the manager: it lists what the build asks for (an update: what it
  adds and removes), and `Install` or `Update` allows it while esc
  changes nothing. With no window open, such a change is declined.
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
- **A Claude command a plugin's shadows has a name of its own.** When a
  plugin's command takes the name of a Claude command (a plugin's
  `/usage` over Claude Code's), the `/` menu lists Claude's as
  `/claude:usage`. Picked, typed or recalled, the server sends `/usage`
  to Claude, so the row you pick is the one that runs. When
  `/claude:usage` is already another command's name, Claude's row is
  picked to run, as before. A shadowed row that cannot be reached is no
  longer picked. (#684)
- **Discord: the plugin passes your app id.** H7 no longer reads
  `[plugins.discord] client_id` itself; the `discord` plugin passes it
  with each update.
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
- M0.5: Provider-neutral presence; the app id comes from the plugin (#712)
- M0.4: h7-core builds no driver (BackendFactory in h7-server) (#719)
- M0.7: One service registry for plugin permissions (#721)
- M0.6: canonical ToolView for every backend, on the wire (#729)
- M9.1: Move plugins to plugins/ with registry.toml and a built index (#772)
- M8.6: port worktrees, fork and groups to plugin API v2 (#826)
- M9.6: ship dispatch and usage as defaults; check the 0.5 plugin list (#847)
- **Breaking:** Plugins: plugin API v1 code stops loading (spec 20.1) (#893)

### Removed

- **The sparkle plugin is gone.** Its effects are motion's presets now
  (`twinkle`, `pulse`, `sparkle_text` and `sparkle_star`). It stays in
  git history.
- **The search, timeline and celebrate plugins are gone.** `/search`,
  `/timeline` and `/celebrate` are free for other plugins. They stay in
  git history. The chat search index they used
  (`<H7 home>/index/chats.sqlite`) is deleted on the first start, with
  one line in `server.log`.
- **Breaking:** Plugin manifests may no longer ask for the `context`, `prompt`, `alter` or `steer` permissions, which never granted anything; a manifest that does is refused. To upgrade, delete these names from `[permissions]` in `plugin.toml` and from the script's `--! permissions:` header. (#699)
- M3.7: delete folder runtimes and .h7/scripts loading (#800)
- M8.9: Delete search, timeline and celebrate; purge the old index (#809)

### Fixed

- **autotitle keeps a name you gave.** If the model answered after the
  chat's thread closed, autotitle could replace a name set with
  `/rename`. It now reads the name from the chat, not its thread.
- **`h7 plugin test`'s UI mock refuses what H7 refuses.** `UI:Segment`,
  `Decorate`, `InsertRow`, `Float`, `Screen`, `Split`, `Toast` and
  `Notice` check their arguments as the server does (a bar, a place, row
  and tool kinds, ids, levels, sessions), with the same messages, so a
  spec no longer passes on a call H7 would refuse. A decoration's row
  carries `Tool`, `Result` and `Thinking` only with `sessions.read`, as
  in H7.
- **`/dispatch` works on a real server.** `/dispatch <message>`,
  `/dispatch status` and `/dispatch clean` waited on Git and the model
  inside the command's `Run`, which H7 refuses with `h7/not_async`; the
  test mock let it pass. dispatch 0.5.3 runs that work in a task.
- **The idle action cannot read the clipboard.** `Clipboard:Read` gave
  an `IdleSpec.Run` the clipboard, though nobody pressed a key. Only a
  key or command the user invokes reads it now, as the contract says.
- **`h7 plugin test` mocks Secrets and the clipboard as H7 does.**
  `H7TestHarness:SetSecret` sets a secret setting, `Secrets:Get` then
  gives a Secret, and the Net mock sends it only as H7 would (its hosts,
  set, the plugin's own). The clipboard answers later, as a window does,
  and a key's or command's `Run` cannot `Await` a service's answer, so
  a spec no longer passes on code H7 refuses with `h7/not_async`.
- R1b: /clear opens the new chat in the thread's folder (#693)
- R8: launch hygiene for claude (#694)
- R1a: a draft per thread; a failed send returns to its thread (#696)
- R9: Stop a turn that ignores an interrupt (#702)
- R1c: a shadowed Claude command runs as /claude:name (#705)
- Make Codex threads safer and closer to Claude, keeping Claude the default (#782)
- A server started right after `h7 stop` no longer gives up while the last one is still stopping. (#829)
- H7 asks whether to trust a folder when Codex, or another agent that needs it, is sent a message there. (#835)
- Devbox deploy: fix the ssh-to-age download and the OIDC subject (#852)
- Devbox: fix the first NixOS boot on Azure v6 (#860)
- Harden: flake-backends for 0.5.0 (#868)
- QA: svc-notify fixes for 0.5.0 (#869)
- QA: svc-git fixes for 0.5.0 (#870)
- QA: svc-exec fixes for 0.5.0 (#871)
- QA: svc-approvals fixes for 0.5.0 (#874)
- QA: svc-clipboard fixes for 0.5.0 (#876)
- Harden: perf for 0.5.0 (#877)
- Devbox: a full disk can no longer leak build slots (#883)
- QA: svc-theme fixes for 0.5.0 (#885)
- QA: svc-log fixes for 0.5.0 (#888)
- QA: svc-input fixes for 0.5.0 (#891)
- QA: svc-plugins fixes for 0.5.0 (#892)
- QA: svc-backends fixes for 0.5.0 (#894)
- Harden: release-build for 0.5.0 (#895)
- Harden: flake-core for 0.5.0 (#896)
- QA: svc-net fixes for 0.5.0 (#898)
- QA: svc-secrets fixes for 0.5.0 (#899)
- Devbox: heal a broken git mirror and slot checkout (#900)
- QA: svc-settings fixes for 0.5.0 (#901)
- Harden: flake-server for 0.5.0 (#902)
- QA: svc-prompt fixes for 0.5.0 (#903)
- Harden: stress for 0.5.0 (#905)
- QA: svc-model fixes for 0.5.0 (#906)
- QA: svc-workspace fixes for 0.5.0 (#907)
- QA: svc-storage fixes for 0.5.0 (#908)
- QA: svc-chat fixes for 0.5.0 (#909)
- QA: svc-sessions fixes for 0.5.0 (#910)
- Harden: soak for 0.5.0 (#911)
- QA: svc-history fixes for 0.5.0 (#912)
- QA: svc-tools fixes for 0.5.0 (#913)
- QA: svc-windows fixes for 0.5.0 (#914)
- QA: svc-tasks fixes for 0.5.0 (#915)
- QA: svc-agents fixes for 0.5.0 (#916)
- QA: svc-ui fixes for 0.5.0 (#918)
- QA: r-track fixes for 0.5.0 (#919)
- QA: protocol-fallback fixes for 0.5.0 (#920)
- QA: install-package fixes for 0.5.0 (#921)
- QA: migrate fixes for 0.5.0 (#922)
- QA: authoring-cli fixes for 0.5.0 (#923)
- Fix: test the Tools host with Tools read as served; keep the 0.5.0 fence (#925)
- QA: svc-storage, move thread stores after chats.json (#926)
- Harden: plugins lock unlocks before its file closes (#927)
- QA: Presence and Approvals harness mocks answer as H7 does (#928)
- QA: groups takes in the tags and grouping a 0.4 home kept (#929)
- QA: usage keeps the thread costs a 0.4 home kept (#931)
- M8.10: h7-server seed upgrades a 0.4 home before seeding (#933)
- QA: tui fixes for 0.5.0 (#934)
- QA: e2e-golden fixes for 0.5.0 (#935)
- QA: rust-core fixes for 0.5.0 (#936)
- QA: plan-gap-audit fixes for 0.5.0 (#937)
- QA: parity-ledger fixes for 0.5.0 (#938)
- QA: plugins fixes for 0.5.0 (#940)

### Security

- Harden: security-fuzz-sandbox for 0.5.0 (#886)
- QA: svc-fs fixes for 0.5.0 (#887)
- QA: security-sandbox fixes for 0.5.0 (#941)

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
