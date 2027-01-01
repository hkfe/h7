# Changelog

All notable changes to H7, by release and then by day (newest first).
Each release opens with an **Overall** summary; each entry says what
changed for users, a `Technical:` line when it matters to plugin or client
authors, and who did it. Releases follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html);
the headings follow [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [0.6.0] - 2027-01-01

**Overall:** H7 0.6.0 runs on a rebuilt core: a new server and protocol that the TUI talks to through one client SDK, and your 0.5 threads, approvals and plugins carry over on first start. Threads move between Claude Code, Codex, other agents and your accounts with their history, every error says what went wrong and what to do, and h7.adam.lol is redesigned with a plugin library and a changelog. Plugin API 3 lets plugins hook into prompts and tool calls, give tools to your agents and report their health, and you can pin a plugin, roll it back, or have a bad version switched off from the registry; the desktop app is not released yet.

### 1 January 2027

- **Errors say what went wrong and what to do.** Every failure carries a
  code, a class and a next step, and says who can fix it: you, the plugin's
  author or H7. The TUI shows each error by its class, and `/explain <code>`
  tells you more.
  Technical: plugins declare their error codes; `present()` in `@h7/client`.
  Done by: Adam Bell (@hkfe)
- **Plugins can hook into prompts, tool calls and turns.** A plugin can look
  at a message before it is sent, check a tool call in the approval gate, or
  continue a turn when it stops. The approvals plugin now runs this way, and
  approval rules are kept per kind of tool, so one rule holds on every agent.
  Technical: `Hooks:On` and a `[hooks.<point>]` manifest table, with the
  points `prompt.before_send`, `tool.check` and `turn.on_stop`.
  Done by: Adam Bell (@hkfe)
- **Plugin tools reach your agents.** A plugin's tools are listed from the
  start, answered by its Luau handler, and offered to Claude Code, Codex and
  ACP agents through one H7 MCP endpoint per thread, behind the approval
  gate. A tool that runs past its timeout is stopped.
  Technical: `[tools.<name>]` plus `Tools:Handle(name, fn)`; agents call
  `mcp__h7__<plugin>_<tool>`.
  Done by: Adam Bell (@hkfe)
- **The status line is a plugin** again, showing context, cost and limits
  per thread.
  Done by: Adam Bell (@hkfe)
- **Safer plugin updates, and more for plugin authors.** An update shows
  every permission it adds or drops, and plugin commands complete their
  arguments as you type.
  Technical: command args and aliases with `plugin.complete`, typed thread
  events, named interfaces, live values across plugins, folder and file
  triggers, enforced API levels and `deprecate()`.
  Done by: Adam Bell (@hkfe)
- **A redesigned website.** h7.adam.lol has a new design.
  Done by: Adam Bell (@hkfe)
- **Desktop: a problem shows its details and what can be done about it.**
  Done by: Ultan Breslin (@Bressie10)

### 31 December 2026

- **Plugin API 3.** Permissions and the consent questions now come from one
  service schema, and every default plugin declares the scopes it uses.
  Technical: `PLUGIN_API` 3.0.0, `plugin.toml` schema 4 with one version per
  service, setting ids are namespaced, and moving a thread to another account
  needs the new `thread:account` scope.
  Upgrading: run `h7-server plugin migrate` on a schema 3 plugin to move it
  to schema 4.
  Done by: Adam Bell (@hkfe)
- **Switching model or agent keeps the conversation tidy.** A switch sends the
  new model only what it has not seen, or the whole history when it needs it,
  and a history too long for it is summarised by the model you leave. A mode
  the agent reports reaches the thread again.
  Done by: Adam Bell (@hkfe)
- **Problems are said once and logged in full.** A plugin's output and whole
  errors go to its log, and a refused call or name clash is reported once.
  `h7 bug` can attach the last 10 minutes of redacted records if you agree.
  Done by: Adam Bell (@hkfe)
- **Desktop: chats say what they run on.** A chat shows when it moves to
  another agent, model or account and who wrote each answer; the app asks
  before any agent's looser mode, runs `/model`, `/effort` and `/quit` as
  typed, and its agents timeline stays clear over New Year.
  Done by: Ultan Breslin (@Bressie10)

### 30 December 2026

- **`/model` and `/backend` move a thread across providers.** Pick a model of
  another provider and the thread moves there, keeping its history; the
  change applies when the current turn ends.
  Done by: Adam Bell (@hkfe)
- **`h7 update` and `h7 plugin` failures carry an error code.** A failure
  line ends with its code, such as `h7/update_failed`, and the next step.
  `h7 explain <code>` says what any code means, with no server running, and
  the docs list every code.
  Upgrading: scripts that check for exit status 1 see other numbers now. A
  failed `h7 update` or `h7 plugin` exits 5, `h7 update` on a managed install
  exits 5, and `h7 plugin migrate` and `h7 plugin reset-defaults` exit 2.
  Wrong usage still exits 2, and Ctrl+C 130.
  Done by: Adam Bell (@hkfe)
- **H7 0.6 no longer installs plugins built for H7 0.5.** agents, backend,
  groups, models, status and thinking need 0.5's services. `h7 plugin search`
  says so, install refuses them with the H7 they need, and from 31 December
  they are hidden.
  Technical: `h7 = "<0.6.0"` in `plugins/registry.toml`.
  Done by: Adam Bell (@hkfe)
- **Plugins talk to the window through intents.** A plugin can open and
  close any view, ask a question and reply under the input, in every window.
  Technical: the intents service and `IntentSurface` in `@h7/client`.
  Done by: Adam Bell (@hkfe)
- **Plugin dev folders reload on save.** Folders listed in `[plugins] dev` in
  `config.toml` load as dev plugins and reload shortly after their files stop
  changing. A reload leaves nothing behind.
  Done by: Adam Bell (@hkfe)
- **The plugin registry checks more.** Each version is scanned and has
  provenance and a quality level, and a signed feed can revoke a bad one.
  Done by: Adam Bell (@hkfe)
- **"Don't ask again", notices and agent changes work again on 0.6.** A
  kept approval rule holds again, notices show at once, a plugin's "stopped"
  warning clears once it runs again, and changing a chat's agent keeps the
  whole conversation. Background agents show as stopped when their session
  ends, and a stored chat opens as a thread.
  Done by: Ultan Breslin (@Bressie10)
- **Fixes on the new core.** The working line ends with the turn, and a
  subagent keeps its state when events arrive late.
  Done by: Adam Bell (@hkfe)
- **Desktop catches up with 0.6.** Waiting messages, chat rename, pin and
  fork, subagents, limits, a settings page, working plugin screens and "don't
  ask again". The desktop app is not released yet.
  Done by: Ultan Breslin (@Bressie10)

### 29 December 2026

- **Plugins live in `~/.h7/plugins`, and the registry is one
  `marketplace.json`.** Fifteen plugins are installed by default.
  Technical: the index is published as `marketplace.json` (and the same
  bytes as `index.json`), and `plugin-registry/` is gone.
  Upgrading: H7 0.4 can no longer read the plugin registry.
  Done by: Adam Bell (@hkfe)

### 28 December 2026

- **H7 runs on a new core.** The server is rebuilt from the ground up, and
  the TUI and desktop app talk to it through one client SDK. Your threads,
  their queues, context chips, approvals and plugins carry on as before.
  Technical: a new server and protocol; windows from 0.5 are refused and
  asked to update.
  Upgrading: the first start of 0.6 backs up a 0.5 home in
  `<home>/backup-0.5-<time>/` and imports its threads and plugin secrets.
  Done by: Adam Bell (@hkfe), Ultan Breslin (@Bressie10)
- **The TUI does more itself.** The threads list, plan and agent cards
  (grouped by folder), the status line, and `/model`, `/mode`, `/effort`,
  `/backend`, `/clear` and `/resume` are built in. agents, status, models,
  backend, groups and thinking are no longer default plugins.
  Done by: Adam Bell (@hkfe)
- **Plugin UI in every part of the window.** Plugin views take keys, scroll
  and animate (`motion.reduced` holds them still). The git plugin shows each
  thread's branch, and `/wt` puts worktrees in `<repo>/.worktrees`.
  Done by: Adam Bell (@hkfe)
- **An opt-in token count.** The new `telemetry` plugin shares an anonymous
  count of the tokens H7 processes, and asks before it sends anything.
  Done by: Adam Bell (@hkfe)
- **Clearer terminal output.** `h7 update` and the installers show numbered
  steps, and `h7 stop` and errors use symbols.
  Done by: Adam Bell (@hkfe)
- **Desktop on the new core,** with a redesigned window, agents on a
  timeline and safety prompts. Not released yet.
  Done by: Ultan Breslin (@Bressie10), Adam Bell (@hkfe)

### 27 December 2026

- **Fix the 0.5 diff for an echoed control request id.**
  Done by: Adam Bell (@hkfe)
- **Fix the server-06 test build without tokio test-util.**
  Done by: Adam Bell (@hkfe)
- **Add the backend catalog and Claude history adapters.**
  Done by: Adam Bell (@hkfe)
- **Retry a second flaky 0.5 receipts test.**
  Done by: Adam Bell (@hkfe)
- **Ignore a busy for a copy that was resent since.**
  Done by: Adam Bell (@hkfe)
- **Fix where the planted code test puts its codes.**
  Done by: Adam Bell (@hkfe)
- **Run the App tests on an in-memory mock server.**
  Done by: Adam Bell (@hkfe)
- **Make /log need its own logs:read tool.**
  Done by: Adam Bell (@hkfe)
- **Answer free-text prompts in a question card.**
  Done by: Adam Bell (@hkfe)
- **Back up a 0.5 home on first start.**
  Done by: Adam Bell (@hkfe)
- **Host the catalog and offer each backend's provider.**
  Done by: Adam Bell (@hkfe)
- **Add --self-test for the updater.**
  Done by: Adam Bell (@hkfe)
- **Retry two known-flaky 0.5 server tests.**
  Done by: Adam Bell (@hkfe)
- **Show subagents live from the tree's Agent nodes.**
  Done by: Adam Bell (@hkfe)
- **Keep model ids with brackets in the catalog.**
  Done by: Adam Bell (@hkfe)
- **Fix the nightly crash image and hash chain tests.**
  Done by: Adam Bell (@hkfe)
- **Stop only the 0.6 server from h7 stop.**
  Done by: Adam Bell (@hkfe)
- **Stop running h7-server seed.**
  Done by: Adam Bell (@hkfe)
- **Fix the delivery simulator's tick order.**
  Done by: Adam Bell (@hkfe)
- **Say what the TUI's thread rename, pin and fork gaps need.**
  Done by: Adam Bell (@hkfe)
- **Add the secrets service.**
  Done by: Adam Bell (@hkfe)
- **Show a notice the server removes as resolved.**
  Done by: Adam Bell (@hkfe)
- **Fix the scrub property test's word filter.**
  Done by: Adam Bell (@hkfe)
- **Mark the fake CLI helper test as a nightly test.**
  Done by: Adam Bell (@hkfe)
- **Fix the 0.5 model for an update without options.**
  Done by: Adam Bell (@hkfe)
- **Test that a client can attach again after a relink.**
  Done by: Adam Bell (@hkfe)
- **Free disk space for the deep suite build.**
  Done by: Adam Bell (@hkfe)
- **Add the backends service.**
  Done by: Adam Bell (@hkfe)
- **Test services through the router's Warden gate.**
  Done by: Adam Bell (@hkfe)
- **Add the plugins system and start the plugin host.**
  Done by: Adam Bell (@hkfe)
- **Add the threads system on the one kernel.**
  Done by: Adam Bell (@hkfe)
- **Add the threads service.**
  Done by: Adam Bell (@hkfe)
- **Add the plugin host and the plugins service.**
  Done by: Adam Bell (@hkfe)
- **Test a Codex session end to end with fake codex.**
  Done by: Adam Bell (@hkfe)
- **Add the git service.**
  Done by: Adam Bell (@hkfe)
- **Add the Codex driver for the backend runtime.**
  Done by: Adam Bell (@hkfe)
- **Add the notify and activity services.**
  Done by: Adam Bell (@hkfe)
- **Add the approvals service.**
  Done by: Adam Bell (@hkfe)
- **Add the usage service.**
  Done by: Adam Bell (@hkfe)
- **Add the files service.**
  Done by: Adam Bell (@hkfe)
- **Add the storage service.**
  Done by: Adam Bell (@hkfe)
- **Check process liveness with ps in the launch test.**
  Done by: Adam Bell (@hkfe)
- **Add the services system for the merged services.**
  Done by: Adam Bell (@hkfe)
- **Add one supervised actor per plugin.**
  Done by: Adam Bell (@hkfe)
- **Test a Claude session end to end with fake-claude.**
  Done by: Adam Bell (@hkfe)
- **Add the search service.**
  Done by: Adam Bell (@hkfe)
- **Fix the nightly diff and fuzz the Claude 0.6 parser.**
  Done by: Adam Bell (@hkfe)
- **Add serve to wire and run the whole server.**
  Done by: Adam Bell (@hkfe)
- **Add the history service.**
  Done by: Adam Bell (@hkfe)
- **Add the schema codec for thread logs.**
  Done by: Adam Bell (@hkfe)
- **Add the config service.**
  Done by: Adam Bell (@hkfe)
- **Add the tools service.**
  Done by: Adam Bell (@hkfe)
- **Add the ACP driver for the backend runtime.**
  Done by: Adam Bell (@hkfe)
- **Add the gateway's client links to the server.**
  Done by: Adam Bell (@hkfe)
- **Remove devbox-eu-1.**
  Done by: Adam Bell (@hkfe)
- **Add the systems seam and the commands system.**
  Done by: Adam Bell (@hkfe)
- **Add registry install, update and remove with consent.**
  Done by: Adam Bell (@hkfe)
- **Add the net service.**
  Done by: Adam Bell (@hkfe)
- **Scan whole files and check that codes are unique.**
  Done by: Adam Bell (@hkfe)
- **Bring protocol.ts up to date.**
  Done by: Adam Bell (@hkfe)
- **Test the SDK against the real gateway.**
  Done by: Adam Bell (@hkfe)
- **Add the thread system wiring.**
  Done by: Adam Bell (@hkfe)
- **Add the workspace service and book.**
  Done by: Adam Bell (@hkfe)
- **Remove duplicate tests and check layering in check-deps.**
  Done by: Adam Bell (@hkfe)
- **Add the service catalog, plugin grants and h7 helpers.**
  Done by: Adam Bell (@hkfe)
- **Add the exec service and its run engine.**
  Done by: Adam Bell (@hkfe)
- **Add child spawns and mirrored subagents.**
  Done by: Adam Bell (@hkfe)
- **Test the gateway end to end over h7-wire.**
  Done by: Adam Bell (@hkfe)
- **Run the contract suite on the Claude parser.**
  Done by: Adam Bell (@hkfe)
- **Add the approval flow to the thread actor.**
  Done by: Adam Bell (@hkfe)
- The TUI's model, effort and mode pickers (alt+m, alt+e, alt+p), settings form (alt+s) and `/` menu come from the server's catalog.
  Done by: Adam Bell (@hkfe)
- **Add the backend host.**
  Done by: Adam Bell (@hkfe)
- **Drop the devbox-eu-1 tailnet rules.**
  Done by: Adam Bell (@hkfe)
- **Test node kinds and the prompt model by behaviour.**
  Done by: Adam Bell (@hkfe)
- **Add the notices service and the kernel notice sink.**
  Done by: Adam Bell (@hkfe)
- **Add the limits keeper.**
  Done by: Adam Bell (@hkfe)
- **Test the parser against 0.5.**
  Done by: Adam Bell (@hkfe)
- **Test blank lines and the codex collab stream.**
  Done by: Adam Bell (@hkfe)
- **Add the thread actor.**
  Done by: Adam Bell (@hkfe)
- **Add UI view trees, Input and the loader.**
  Done by: Adam Bell (@hkfe)
- **Add client sessions, the prompt desk and supervision.**
  Done by: Adam Bell (@hkfe)
- **Tell the node's owner when a peer's link goes down.**
  Done by: Adam Bell (@hkfe)
- **Test schema and lock rules at PR-gate counts.**
  Done by: Adam Bell (@hkfe)
- **Add the registry index, keys, tarballs and lockfile.**
  Done by: Adam Bell (@hkfe)
- **Add Tasks timers to the plugin VM.**
  Done by: Adam Bell (@hkfe)
- **Add per-client grant templates for paired clients.**
  Done by: Adam Bell (@hkfe)

### 26 December 2026

- **`/usage` and `/model` ask the agent.** `/usage` opens at once and its
  Limits tab asks Claude Code how much of the plan is used. `/model` lists
  every model Claude Code offers, Fable included.
  Done by: Ultan Breslin (@Bressie10)
- **Subagents show workflows and who started them.** A workflow Claude runs,
  and the agents it starts, show among the thread's subagents. The threads
  list says which agent a thread runs on when it is not Claude Code.
  Done by: Ultan Breslin (@Bressie10)
- **Fewer surprises on a busy machine.** Plugins stay on when the computer is
  busy, approvals no longer runs out of memory in long chats, and trusting a
  folder while moving a thread to Codex finishes the move.
  Done by: Ultan Breslin (@Bressie10)
- **The desktop app takes shape.** Live threads, approvals, the model picker
  and installers for Windows, macOS, Debian and Ubuntu. Not released yet.
  Done by: Ultan Breslin (@Bressie10)

### 25 December 2026

- **The Plugins service is stable.** Every member works, which lifts the
  0.5.0 limit "The Plugins service is a preview".
  Technical: a manage member still throws `h7/scope_denied` without the
  `manage` scope or for a plugin that is not official.
  Done by: Adam Bell (@hkfe)
- **Chats keep getting titles.** autotitle asks for one title at a time with
  room to think and shows at most one notice per run. A plugin task that runs
  too long no longer takes the plugin's other tasks with it.
  Done by: Adam Bell (@hkfe), Ultan Breslin (@Bressie10)
- **`/usage` counts the first turn** after H7 starts, and opens again right
  after you close it.
  Done by: Ultan Breslin (@Bressie10)

### 24 December 2026

- **`/backend` changes a thread's coding agent in place.** `/backend codex`
  lets Codex take over the thread you are in, with its history, title, folder
  and cost, and `/backend claude` goes back. `/backend <id> --new` opens a new
  thread instead.
  Technical: `Session:Swap(backend)` with the new Sessions scope `swap`.
  Upgrading: switched threads are kept in `backend-threads.json`; an older H7
  does not list them.
  Done by: Ultan Breslin (@Bressie10)
- **At a usage limit, H7 offers the other agent.** At 90% of Claude Code's or
  Codex's 5-hour or weekly limit, and again at the limit, H7 offers to move
  the thread to the other one. Codex threads show their limits as Claude's
  do.
  Technical: `Backends:Usage(id)`.
  Done by: Ultan Breslin (@Bressie10)
- **Plugin installs are signed and ask first.** `h7 plugin install` and
  `update` check the signed index and each build, and never fall back to
  unsigned files. H7 asks before an install or update adds permissions, and
  `/plugins` Updates marks such an update.
  Technical: `--ref` and `--force` are gone; `H7_PLUGIN_INDEX` names a mirror.
  Done by: Adam Bell (@hkfe)
- **The Plugins service does more.** `Registry`, `Detail`, settings, keys
  and grants of other plugins, and the profiler's numbers in `Plugins:Costs`.
  Done by: Adam Bell (@hkfe)
- **Windows know their size, focus and idle time,** so `notifications` stays
  quiet while you look at the window.
  Done by: Adam Bell (@hkfe)
- **A failed turn's notice shows as an error.** Notices carry a level, and
  plugins get it in `Sessions.Notice`. A closed thread stays closed after a
  crash.
  Done by: Adam Bell (@hkfe)
- **Plugin fixes.** Small model calls no longer fail on models that think,
  and `/dispatch` works.
  Done by: Adam Bell (@hkfe)
- **Window fixes.** Tool results fit narrow windows, `/fork` works on a busy
  machine, and an automatic title no longer replaces a name you gave.
  Done by: Ultan Breslin (@Bressie10)

## [0.5.0] - 2026-12-24

**Overall:** 0.5.0 rebuilds plugins from the ground up: each plugin runs in
its own sandbox, asks for exactly the services it uses, draws real UI, and
installs signed from the registry. Every official plugin moved to the new
API, a message queue survives crashes, and Codex joins Claude Code as an
experimental coding agent.

### 24 December 2026

- **Plugin API v2, and v1 plugins no longer load.** A plugin written for 0.4
  is listed as `needs-migrate` and H7 starts as usual.
  Upgrading: run `h7 plugin migrate <folder>`, finish its `TODO(migrate)`
  lines, then `h7 plugin check` and `h7 plugin test`. See
  [Migrating from v1](docs/plugins/guide/migrating.md).
  Done by: Adam Bell (@hkfe)
- **Every official plugin is ported.** agents, status, approvals, git,
  notifications, chats, models, themes, motion, backend, dispatch, worktrees,
  fork, groups, usage, autotitle, thinking, working, saver, discord and the
  `/plugins` manager run on the new API; sparkle is folded into motion.
  worktrees, dispatch and usage are now defaults.
  Done by: Adam Bell (@hkfe)
- **The first start upgrades a 0.4 home, once.** Your old plugins move to
  `~/.h7/scripts.v1/` untouched, the defaults are installed fresh, and
  plugin data such as tags, grouping and thread costs is kept.
  Upgrading: going back to 0.4 is by hand; see "Going back to 0.4" in
  [Migrating from v1](docs/plugins/guide/migrating.md).
  Done by: Adam Bell (@hkfe)
- **Known limits in 0.5.0.** Plugin tools are not available yet, and the
  Plugins service and `/plugins` Browse and Updates are previews.
  Done by: Adam Bell (@hkfe)

### 23 December 2026

- **H7 runs the new plugins.** Each plugin runs in its own VM, loads at start
  or on a command, key, event or file, and asks for the services it uses:
  UI, Storage, Net, Exec, Sessions, Model, Git and more. Plugins draw bar
  segments, rows, splits, floats, screens, toasts and forms, and bind keys
  with a leader and chords.
  Technical: schema 3 `plugin.toml` with `[services]`, strict Luau in
  `src/init.luau`; see the [API reference](docs/plugins/api/index.md).
  Done by: Adam Bell (@hkfe)
- **Tools for plugin authors.** `h7 plugin new`, `check`, `test`, `dev`,
  `play`, `pack`, `publish` and `migrate`, and signed registry builds.
  Done by: Adam Bell (@hkfe)
- **A message queue that survives a crash.** Messages wait above the composer
  where any window can edit them, pause on Esc or a failed turn, and come
  back after a restart.
  Done by: Adam Bell (@hkfe)
- **`/model` lists the models the agent reports,** with the efforts each
  takes, for Claude Code and Codex. H7 asks to trust a folder before Codex
  works there.
  Done by: Ultan Breslin (@Bressie10)
- **Removed: folder plugins, and the search, timeline and celebrate
  plugins.** A folder can still recommend a plugin you install as your own.
  Upgrading: delete `context`, `prompt`, `alter` and `steer` from a
  manifest's permissions; they never granted anything and are now refused.
  Done by: Adam Bell (@hkfe)

### 22 December 2026

- **`h7 update` tests a new build before it switches,** waits for idle
  threads (`--now` switches at once), and runs one at a time.
  Done by: Adam Bell (@hkfe)
- **Usage limits you can wait out.** Claude's plan limits are read, and a
  thread can resume at the reset time.
  Done by: Adam Bell (@hkfe)
- **A sturdier server and window.** A turn that ignores an interrupt is
  stopped, writes are safe on a full disk, each thread keeps its own draft,
  and a Claude command a plugin shadows runs as `/claude:<name>`.
  Done by: Adam Bell (@hkfe)
- **Context chips.** A plugin can attach context to your next message, shown
  as a chip you can open or remove.
  Done by: Adam Bell (@hkfe)
- **A server started right after `h7 stop` waits for the old one** instead of
  giving up.
  Done by: Ultan Breslin (@Bressie10)

### 21 December 2026

- **Codex threads (experimental), and `/backend`.** With
  `[backends.codex] enabled = true`, threads can run on the Codex CLI, with
  modes and approvals that match Claude's meaning. `/backend` lists Claude
  Code, Codex, Gemini, OpenCode and your ACP agents and opens a thread on
  one. Claude Code stays the default.
  Done by: Ultan Breslin (@Bressie10)

### 19 December 2026

- **Homebrew and Scoop install from hkfe/h7,** and the installers check the
  PATH new terminals get and say what to restart.
  Upgrading: on a tap from the archived `hkfe/homebrew-h7`, run
  `brew untap --force hkfe/h7` and tap again.
  Done by: Adam Bell (@hkfe)

## [0.4.1] - 2026-12-21

**Overall:** A small fix release. The site, docs and install scripts moved
to h7.adam.lol, so the one-line installs keep working.

### 21 December 2026

- **The site and docs are served at https://h7.adam.lol,** and the install
  commands use https://h7.adam.lol/install.sh and /install.ps1.
  Done by: Adam Bell (@hkfe)

## [0.4.0] - 2026-12-19

**Overall:** 0.4.0 brings a plugin manager, settings forms and lazy loading,
notifications, chat search, worktrees and per-thread costs. It also adds
developer tools for watching the server, a nightly channel, and builds and
packages for more platforms.

### 19 December 2026

- **`/plugins`, the plugin manager.** Every plugin with its state, version
  and load time, problems first; browse the registry and updates with their
  notes, open a plugin's log, health or settings. `/plugin settings <name>`
  opens a form that saves to `config.toml`.
  Upgrading: on 0.3.0, run `h7 update` once to move to 0.4.0; the new
  default plugins need its installer.
  Done by: Adam Bell (@hkfe)
- **New plugin powers.** Lazy loading, `h7.http` for declared hosts,
  secrets, exports between plugins and OS notifications.
  Done by: Adam Bell (@hkfe)
- **Notifications, search, groups and worktrees.** The `notifications`
  plugin tells you when a thread needs you, finishes or fails. `/search`
  finds any Claude chat, threads group by repository or folder, and `/wt`
  starts a thread in its own git worktree. `/usage` shows real costs per
  thread.
  Done by: Adam Bell (@hkfe)
- **Auto mode, and bypass mid-chat.** A permission mode matching Claude
  Code's auto mode, and bypass permissions can be turned on without a
  restart.
  Done by: Adam Bell (@hkfe)
- **`h7 debug` and `h7 dev`.** Watch and record what the server does, and
  run a checkout that reloads as you edit.
  Done by: Adam Bell (@hkfe)
- **Nightly builds, previews and more platforms.** `h7 update --channel
  nightly` and `--pr N`; builds for Linux arm64 and Windows on Arm; Linux
  builds for glibc 2.28; a Docker server image; Homebrew, Scoop, winget and
  .deb packages with every release.
  Done by: Adam Bell (@hkfe)
- **Fixes.** No more spurious "needs input", and the TUI gives up on a server
  that never answers after 15 seconds.
  Done by: Adam Bell (@hkfe)

## [0.3.0] - 2026-12-18

**Overall:** 0.3.0 lets threads run on agent CLIs other than Claude Code,
adds `/fork` and "don't ask again" rules you can scope, and gives plugins
manifests, a store, events and health reports.

### 18 December 2026

- **Backends (experimental).** Threads can run on the Gemini CLI, OpenCode
  or any ACP agent, and on the Codex CLI.
  Technical: protocol 7 adds `backends.list`; the window falls back to
  protocol 6 against an older server.
  Done by: Adam Bell (@hkfe)
- **Fork a thread** with `/fork [name]`.
  Done by: Adam Bell (@hkfe)
- **"Don't ask again" where you choose.** A rule can apply to the session,
  the folder or everywhere and is kept in `config.toml`; the approvals
  plugin adds deny and ask lists.
  Done by: Adam Bell (@hkfe)
- **`h7 bug`** writes a scrubbed local bug report, and `--issue` files it
  after you say yes.
  Done by: Adam Bell (@hkfe)
- **Plugin manifests and more plugin API.** `plugin.toml` declares settings
  and permissions, and plugins get a store, events, tasks and health reports.
  Done by: Adam Bell (@hkfe)
- **Safer approvals.** Shell rules check the command as sent, and a
  timed-out plugin command is never sent to Claude.
  Upgrading: the source tree moved to `protocol/`, `server/`, `clients/tui/`
  and `devtools/`; after `h7 update` you may delete a leftover `tui/` folder.
  Done by: Adam Bell (@hkfe)

## [0.2.1] - 2026-12-18

**Overall:** 0.2.1 adds the threads list and the plan view. H7 now installs
in one line and updates itself from GitHub Releases.

### 18 December 2026

- **The threads list (Ctrl+B) and the plan (Ctrl+T).** Every live thread on
  the server, those that need you first, with subagents under each; the
  plan shows each todo with the agent that took it.
  Done by: Adam Bell (@hkfe)
- **Install in one line, update from releases.**
  `curl -fsSL https://h7.dev/install.sh | sh` or
  `irm https://h7.dev/install.ps1 | iex`, and `h7 update` checks and
  switches release builds, with `--rollback` and `--pre`.
  Upgrading: windows and servers from 0.2.0 do not mix; update both.
  Done by: Adam Bell (@hkfe)
- **`/version`, and dispatch approve-to-merge.** An approval on a dispatch
  pull request merges it once CI passes, crediting each approver.
  Done by: Adam Bell (@hkfe)

## [0.2.0] - 2026-12-18

**Overall:** The first release of H7 as it is today: a full-screen terminal
app for Claude Code, with one server per machine, any number of windows, and
Luau plugins. It works on Claude Code's own chats, so you can move between
the two freely.

### 17 December 2026

- **Threads that outlive windows and the server.** Closing a window does
  not stop its chat, approvals wait for the next window, a dropped window
  reconnects, and idle chats sleep and resume with `claude --resume`.
  Done by: Adam Bell (@hkfe)
- **Plugins and the registry.** Sandboxed Luau plugins add commands, keys
  and screens, and `h7 plugin` installs them from the registry.
  Done by: Adam Bell (@hkfe)
- **Install and update from source** with `install.py` and `h7 update`, and
  release archives for Windows, Linux and macOS.
  Done by: Adam Bell (@hkfe)
- **Security review.** 343 problems found and almost all fixed, among them
  "don't ask again" approving chained commands.
  Done by: Adam Bell (@hkfe)
- **Known limits.** Claude Code is the only backend, and "don't ask again"
  rules are not saved to Claude Code's settings.
  Done by: Adam Bell (@hkfe)

### 16 December 2026

- **The conversation and approvals.** Streaming answers, one line per tool
  call, diffs, and approvals in place of the composer.
  Done by: Adam Bell (@hkfe)

### 13 December 2026

- **A server and windows for Claude Code's own chats.** One `h7-server` runs
  every chat and the `h7` window is a client of it. H7 keeps no copy of your
  chats, so your settings, `CLAUDE.md`, MCP servers and skills apply.
  Done by: Adam Bell (@hkfe)
