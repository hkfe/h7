# Changelog

All notable changes to H7 are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-18

### Changed

- The source tree is reorganised: `protocol/`, `server/`, `clients/tui/`,
  `devtools/`. `h7 update` from a source install handles the move.
  Afterwards you may delete the leftover `tui/` folder in your clone (it
  holds only `node_modules` and `dist`).
- CI: test timing, coverage on staging, a weekly CI report, cache tuning (#463)
- CI: every push to staging and master gets its own run (#465)
- Release: bump the default plugins with H7's version (#466)
- Release: commit the plugin bump and work with either layout (#468)
- Docs: what is core and what is a plugin (#469)
- CI: upgrade smoke test from the last release (#470)
- Docs: plugin API contract shared with the manifest and approvals (#471)
- h7-lua: error values, h7.error, and a strict JSON codec (#472)
- Repo: move to layout C (protocol/, server/, clients/tui, devtools/) (#473)
- CI: scripts/check-deps.py enforces the layout and dependency rules (#476)
- h7-lua: entry points run as tasks; futures, :await and h7.spawn (#477)
- Docs: h7.dev/docs (guide, plugin directory, search and keys) (#478)
- Server: refuse to start when the thread epoch cannot be written (#479)
- Core: shell rules check the command as sent; saved rules that skip the floor allow nothing (#480)
- Devtools: h7-snap, cell diffs drawn as PNGs (#482)
- Plugins: notify, history and index permissions (#483)
- Plugins: a command that times out is an error, never a prompt to Claude (#484)
- Protocol: protocol/client, the Rust client (h7-client) (#485)
- Core: approval gate types and compose (#486)
- Plugins: h7.fs.find_up and h7.fs.exists (#487)
- Protocol and TUI: open a chat by id from a plugin (#488)
- Plugins: shared semver cases and a Cargo-compatible semver for h7pkg (#489)
- Core: run approvals through an async gate (#490)
- Plugins: h7-manifest reads and checks plugin.toml (#491)
- h7-lua: h7.api.version and h7.api.has (#492)
- QA: the h7-qa skill (#493)
- Plugins: h7.approvals.on_request (#494)
- Registry: schema-2 manifests are checked by h7-manifest (#495)
- Plugins: default trust follows the code that loads; /plugins stays global (#497)
- Plugins: event times, history times and turn facts (#498)
- Protocol 7: the hello negotiates 6 to 7 and a client declares who it is (#499)
- TUI: says protocol 7 and who it is, and falls back to 6 (#501)
- Plugins: per-plugin chat meta (#502)
- Plugins: lockfile version 2 with merged entries and pinned defaults (#503)
- Plugin: approvals (default), deny and ask lists (#504)
- History: incremental scan of all Claude chats, h7.history.scan (#505)
- Core: h7.scrub, the scrubber every part of H7 can use (#506)
- Core: a config.toml writer by key that keeps the file's formatting (#507)
- CI: the index job builds h7-manifest (#508)
- Test: properties of the Claude line parser (#509)
- h7-lua: h7.d.luau for today's plugin API, with drift tests (#510)
- Approvals: rules kept for a folder, everywhere and in config.toml (#511)
- h7-lua: h7.on returns a subscription; h7.chats groups the chat functions (#512)
- Docs: plugin directory from index.json (#513)
- Docs: search, keys, and the landing page links to /docs (#514)
- Test: request lines survive any split and any bytes (#515)
- QA: h7-qa runs TOML scenarios against a real server (#516)
- Repo: the release skill (#517)
- TUI: property tests for the line reader and encoder (#518)
- Plugins: /plugin passes arguments as JSON and runs listed commands only (#519)
- Plugins and /version see the clients (#520)
- Server: a testkit feature for chaos tests (#521)
- Test: properties of the approval rules and their floor (#522)
- Threads: fork a thread (#523)
- Protocol: typed errors with retry hints (#524)
- Plugin: fork (default), /fork [name] (#525)
- Plugins: h7.settings from the manifest, with settings_changed (#526)
- History: token usage from Claude's chats, h7.history.usage (#527)
- Test: the commands fixture is a repository of its own (#528)
- h7-lua: h7.store, a key-value store per plugin (#529)
- h7-lua: an event bus within a runtime: h7.emit (#530)
- Tests: every harness gets its own lock dir and Claude dir (#531)
- Plugins: H7 shares the plugin folder lock with h7pkg (#532)
- fake-claude: a chaos script and its pid file (#533)
- h7-lua: a plugin test kit: h7-server plugin-test (#534)
- h7-qa repl: drive a server from one shell command (#535)
- Approvals: choose where "don't ask again" applies (#537)
- Docs: a plugin API reference made from the editor definitions (#538)
- Devtools: a shape fingerprint of Claude's stream-json and a parser replay (#539)
- Server: private crash records for panics (#540)
- Server: Discord behind a cargo feature (#541)
- TUI: snapshot scenes and the .snap writer (#542)
- Devtools: fuzz targets, seeds and regression replay (#543)
- CI: before/after/diff photos in a sticky PR comment (#544)
- Test: persistence survives a kill inside a write and a full disk (#545)
- Test: a claude that dies or garbles mid-turn (#546)
- Types: session:fork, and meta on chats and sessions (#547)
- TUI: crash records for errors nobody caught (#548)
- CI: a qa job runs the conformance and smoke scenarios (#549)
- Server: notice an unclean exit at the next start (#550)
- Plugins: ctx.problem and h7.fail raise declared problems (#551)
- Plugins: permissions from the manifest, with the reason in the question (#552)
- Plugins: each runtime's plugins are checked together and load after what they need (#553)
- Tests: the bundled plugins load with their manifests (#554)
- List piece: a bar cell (#555)
- Discord: settings under [plugins.discord], the old table still counting (#556)
- Backends: the seam crate h7-backend holds events, answers and process trees (#557)
- Test: call every plugin API function with anything (#558)
- h7pkg: h7 plugin new, test and types (#559)
- Backends: the Backend and Driver traits, caps and catalogs; Claude implements them (#560)
- Backends: a session runs on any Backend through its Driver (#561)
- Backends: a JSON-RPC peer for agent CLIs over stdio (#562)
- Plugin: usage (opt-in), /usage by day and model (#563)
- Backends: an experimental ACP driver for the Gemini CLI, OpenCode and any ACP agent (#564)
- h7 bug: a scrubbed local report (#565)
- Backends: an experimental Codex CLI driver over its app-server (#566)
- h7pkg: remove keeps a plugin's data; --purge deletes it (#567)
- Backends: a registry of the agent CLIs a thread can run on (#568)
- Types: at_ms on every event and history entry, a turn's facts (#570)
- Plugin: timeline (opt-in), /timeline of a thread (#571)
- Plugins: a stats book of load and entry times, overruns, errors and a log (#572)
- Plugins: a plugin's health at the end of /plugin info (#573)
- Protocol 7: backends.list (#574)
- CI: say when a new Claude CLI is out (#575)
- Devtools: record the real Claude CLI and report drift (owner-run) (#576)
- Plugins: an install journal; an install that stops part-way is undone (#577)
- h7-claude: control replies are never dropped; initialize behind a flag (#578)
- Docs: backends (#579)
- h7 bug --issue: file it, after you say yes (#580)
- CI: the manifest crate's users are tested with it (#582)
- h7-lua: the bus across runtimes, with origin rules (#584)
- CI: stop queueing stale staging runs (#585)
- Skills: h7-chaos, h7-drift, h7-bug (#586)
- CI: snapshot check and pictures of the change (#587)
- Plugins: a timer or task health() leaves is dropped (#588)
- CI: quality nightly (fuzzing and deep property tests) (#589)
- Skills: h7-snap (#590)
- h7pkg: recovery no longer blocks every plugin command after an early kill (#591)
- h7.store: a pending purge is done before the store is read (#592)
- Manifest: a schema-2 plugin may ask for history (#593)
- Scrubber: a secret inside another key's value is redacted (#594)
- Approvals: a v0.2 window's "don't ask again" no longer strands the call (#595)
- /plugin: options before reset-defaults are read as options (#596)
- Snap: the folder compares with / on Windows too (#598)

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
