# H7 — simple architecture

Status: proposal, replaces the larger "architecture v2" draft for the next two
milestones. Version 1 (`2026-12-06-h7-architecture-design.md`) still describes
what M1 and M2 built.

## 1. Goal

A working H7 that you can extend with Luau, built in two small milestones on
top of what exists. Keep the parts that make the design sound; cut everything
else until it is needed.

## 2. The four rules

These do not bend. Everything else in this document may.

1. **The server owns all state; windows only display it.** Sessions, their
   history, approvals and plugins live in the one server per machine. A
   client window can be closed and reopened without losing anything.
2. **Every agent speaks one shared language inside H7.** A backend is a
   translator between one agent CLI and H7's events and commands. Nothing
   outside `crates/h7-server/src/backend/` knows which agent is running.
3. **Everything passes through one event bus.** Every event from an agent and
   every message to it goes through the bus before it is recorded. Plugins
   hook in there and nowhere else.
4. **Plugins run in a sandbox.** One thread and one Luau state per plugin,
   memory and time limits, no native code, no bytecode. A plugin that fails
   is stopped; it cannot take the server down.

## 3. Shape

```
windows (h7 client, today's Rust UI)
        │  local pipe / socket, JSON-RPC
   h7 server
     ├─ sessions + numbered history   (built, M1-M2)
     ├─ event bus                     (exists; plugin hooks in M4)
     ├─ plugin host (Luau)            (sandbox built; host in M4)
     └─ backends: claude, fake        (translators; shared language in M3)
        │  the agent's own protocol      ▲ MCP, for plugin tools (M4)
   claude CLI ───────────────────────────┘
```

Crates: `h7-protocol` (wire and shared types), `h7-server`, `h7-client`,
`h7-plugin` (new, the Luau host; never linked by anything but `h7-server`
and the binary's wiring), `h7-profile` (M9: profiles, registries,
installs; never linked by the server), `h7` (the binary and the TUI).

## 4. What stays as it is

- Server per machine, auto-start, the owner-only pipe or socket, `hello`,
  sessions, numbered event logs, replay without gaps, turn queue, approvals
  where the first answer wins, process-tree kill. All from M1-M2.
- The TUI stays Rust: layout, keys, status line frame, switcher, approval
  bar, help. Plugins add to it (commands, a status segment); they do not
  replace it.

## 5. M3 — the shared language

Small changes to types that already exist.

### 5.1 Events

`AgentEvent` keeps its twelve variants. Two additions:

- `ToolCall` and `ApprovalRequested` gain `kind: ToolKind`. The agent's own
  tool name stays in `name` / `tool` as data.
- One new variant, `Notice { level: info|warn|error, text }`, for messages
  that come from H7 or a plugin rather than the agent.

```rust
#[serde(rename_all = "snake_case")]
pub enum ToolKind { Read, Edit, Shell, Search, Web, Plugin, Other }
```

`kind` is `#[serde(default)]` (`Other`), so old logs still read. The Claude
translator maps its tool names to kinds (`Read`/`Glob`/`LS` → `read`,
`Edit`/`Write`/`MultiEdit`/`NotebookEdit` → `edit`, `Bash` → `shell`,
`Grep` → `search`, `WebFetch`/`WebSearch` → `web`, `mcp__h7__*` → `plugin`,
anything else → `other`). This is what lets a plugin say "always allow reads"
and have it mean the same for every agent later.

### 5.2 Commands

`BackendCommand` is renamed `AgentCommand` and moves to `h7-protocol` so the
plugin host can name it. Its four variants stay (`UserMessage`, `Interrupt`,
`Approval`, `Shutdown`). No model or mode switching yet.

### 5.3 Describing a backend

`Backend` gains one method:

```rust
fn describe(&self) -> BackendInfo; // { name, tool_injection: bool }
```

`tool_injection` says whether the backend can be given extra tools over MCP
(Claude: yes; fake: yes, scripted). Nothing else yet.

### 5.4 Invariants

A small `conform` stage between a backend and the bus checks what every
backend must uphold, and turns a violation into a `BackendError` instead of
recording a broken stream:

1. A `ToolResult` or `ApprovalRequested` refers to a `ToolCall` id already
   seen in this session (approvals may also refer to a fresh id).
2. An `ApprovalResolved` answers an open request, once.
3. `SessionExited` is last.

A shared test kit runs every backend's fixtures through these checks.

### 5.5 Done when

The Claude and fake backends emit kinds; `conform` is in the path; old logs
replay; the TUI shows the kind next to a tool call; all existing tests pass.

## 6. M4 — plugins

### 6.1 Where plugins live

`<h7 home>/plugins/<name>/init.luau`, one directory per plugin. The server
loads every enabled plugin at start. `h7 plugin list | reload [name] |
disable <name> | enable <name>` manage them; state is in
`<h7 home>/plugins.json`. Plugin `require` resolves inside the plugin's own
directory only.

No permission manifest in M4: the API below has no file, process or network
access, so there is nothing to grant. A manifest arrives with the first API
that needs one.

### 6.2 The API

Four calls, plus small helpers already built in the sandbox (`h7.json`,
`h7.log`, `h7.sleep`).

**`h7.on(event_type, fn)`** — called for every event of that type
(`"tool_call"`, `"approval_requested"`, `"assistant_text"`, `"*"`, …) as it
passes through the bus, before it is recorded. `fn(event, ctx)` returns:

| Return | Effect |
|---|---|
| `nil` | pass the event on unchanged |
| a table | pass this changed event on instead |
| `false` | drop it |

`ctx` has `session` (id) and `approve(id, allowed)` (answer an approval;
first answer wins, as for a user). Plugins run in load order; each sees what
the previous one produced. A plugin may not change `type`, `id` or `kind`;
if it does, the change is refused and logged. Interrupt, close and shutdown
never go through plugins.

**`h7.command(name, fn)`** — adds `/name`. When the user types `/name args`
in a window, the client sends `command.run { session, name, args }`; the
server calls `fn(args, ctx)`. `ctx` has `session`, `send(text)` (a user
message to that session) and `notice(text)` (a `Notice` event in it).
`command.list` returns names and one-line descriptions for completion and
`/help`. An unknown command is an error shown in the window. Later plugins
cannot take a name an earlier one holds.

**`h7.tool(spec, fn)`** — adds a tool the agent can call. `spec` is
`{ name, description, input_schema }`. The server serves all plugin tools to
backends with `tool_injection` over MCP: `h7 mcp-bridge`, started by the
agent CLI from the `--mcp-config` H7 passes, connects back to the server.
Calls go through the normal approval flow with kind `plugin`. `fn(input)`
returns a string or table, or raises an error; it has a 60 s budget.

**`h7.status(fn)`** — adds one segment to the status line. `fn(ctx)` returns
a short string. The server calls it when the session's state or usage
changes, at most every 250 ms, and pushes `status.updated` to clients, which
draw the segments after the built-in ones.

### 6.3 Failure

A plugin that raises during load is not loaded; the error is logged and shown
by `h7 plugin list`. A hook that raises or overruns its budget (default
100 ms per event) passes the event on unchanged and counts a fault; after 5
faults the plugin is disabled until `h7 plugin reload`. A host-side panic
stops the plugin for good (already the sandbox's rule). The bus never waits
for a plugin longer than its budget.

### 6.4 Protocol additions

New capability `commands`: methods `command.list`, `command.run`, and the
notification `status.updated`. Older clients without the capability keep
working; they just do not see plugin commands or segments.

### 6.5 Example plugins (test-only)

H7 ships no plugins (§9). These live with the plugin crate's tests, prove the
API end to end, and are never installed or embedded in the binary.

- `redact`: an `h7.on("assistant_text")` hook that masks strings that look
  like API keys.
- `notes`: an `h7.tool` `note_add` plus a `/notes` command that lists them.
- `auto-read`: approves `read` and `search` kinds automatically.

### 6.6 Done when

The three examples work against the fake backend in tests and against Claude
by hand; a faulty plugin is disabled without disturbing sessions; existing
tests pass.

## 7. Not now

Replaceable UI (regions, widgets, plugin-drawn screens), keymap and settings
registries, bundled plugins that replace the built-in UI, a permission
manifest, file/exec/network APIs for plugins, model and mode switching,
Codex, attaching from another machine, cross-agent messaging, workflows.
Each can be added on top of the four rules without undoing M3 or M4.

## 8. Existing work

- The plugin sandbox (`h7-plugin`, branch `plugin-host-t3`, reviewed) is the
  base of M4.
- The 13-task plugin host plan (branch `m3-plugin-host`) is trimmed to the
  API above when M4 is planned.
- The v2 draft and the Codex and remote-attach plans stay on their branches
  for later.

## 9. After M4: an opinionated core, an excellent API

Decision (owner, 2026-12-12): the core is strong and opinionated so the
plugin API can be excellent. H7 ships no plugins at all; the API must
be complete enough that the ambitious ones (subagents, workflows, shared
memory policies, custom UI) can be written later without a new H7 build.

The split for every feature: **mechanism, storage, delivery and security in
core; behaviour and policy in plugins.**

### 9.1 M5 — core primitives

All exposed to plugins through `h7.*`, all checked against the plugin's
permissions.

- **Permissions.** `plugin.toml` next to `init.luau` lists what the plugin
  may use: `fs` paths (read / write), `exec` programs, `sessions` (read /
  drive), `memory` scopes, `network = false` (reserved). Approved by the user
  at install or first load; a change to the list asks again. Calls outside
  the grant raise an error. M4 plugins without a `plugin.toml` keep working
  with no grants.
- **Shared memory store.** Durable key-value store under `<h7 home>`, with
  scopes `global`, `project` (keyed by the session's cwd root) and `session`.
  Atomic `get`, `set`, `update(key, fn)`, `delete`, `list(prefix)`; values
  are JSON; size limits per scope. A `memory_changed` server topic on the
  bus. `h7.memory.*`.
- **Context injection.** One core way to add context to an agent's next
  turn: `ctx.attach(text)` queues text that is prepended to the next user
  message, recorded in the log as its own event so every client shows it.
- **Sessions API.** `h7.sessions.create / list / get / send / interrupt /
  close / history(id, from_seq) / wait(id, { until = "idle" })`.
- **Cross-agent delivery.** `h7.sessions.send(to, text, { from = id })`
  delivers a message from one session to another. The core records it in
  both logs with its origin (`AgentEvent::Relay { from, to, hop }`), counts
  hops and refuses past 4 (loop protection no plugin can lift), and requires
  the `sessions = "drive"` grant.
- **Files and programs.** `h7.fs.read / write / list / exists` within granted
  paths; `h7.exec(program, args, { cwd, timeout, stdin })` for granted
  programs, tree-killed on timeout or plugin stop, output size capped.
- **Timers.** `h7.every(ms, fn)`, `h7.after(ms, fn)`; cancelled on stop.
- **Settings.** `<h7 home>/config.toml`; a plugin declares its settings
  (`h7.setting(key, { type, default, description })`) and reads them;
  `h7 config get/set`.
- **Model and mode.** `AgentCommand::SetModel` / `SetMode`, declared per
  backend in `BackendInfo { models, modes }`; `ctx.set_model`,
  `ctx.set_mode`; `/model` and `/mode` are built-in core commands.
- **Declared command arguments.** `h7.command(name, { args = { … } }, fn)`
  with types (`string`, `enum`, `session`, `path`, `rest`) and per-argument
  completion; the M4 plain-string form keeps working.
- **Key bindings.** `h7.key("ctrl+r", "review")` binds a key to a command,
  synced to clients.

**No plugins ship** (owner, 2026-12-12). Every API above is proven by
test-only example plugins in the plugin crate's tests. User-facing commands
are built into the core (`/help`, `/model`, `/mode` and the session
commands); plugins cannot shadow a built-in command name.

### 9.2 M6 — Codex

A second translator on the shared language. Existing plugins work unchanged.

### 9.3 M7 — cooperation building blocks

Only what plugins cannot do well alone, each proven by a test-only example:
`h7.workflow` runner in the Luau standard library (steps in order or in
parallel over the sessions API, with cancellation), session roles and
labels (`h7.sessions.label`), and a mailbox helper over the memory store.
Test-only example: `review-loop` (implement in one session, review in another,
hand findings back once).

### 9.4 M8 — UI API

The engine stays Rust; plugins get declarative UI: panels in named regions
(`sidebar`, `bottom`, `overlay`), core widgets (text, list, picker, table,
progress), notifications, and transcript formatters for their own event
types. The built-in screens stay Rust in M8; replacing them with plugins is
later. Test-only example: `sessions-panel` (a sidebar listing sessions and
their state).

### 9.5 M9 — profiles and plugin registry

Two things a user needs once H7 has real plugins: the same setup on every
machine, and a safe way to get plugins someone else wrote. H7 still ships no
plugins; nothing here installs or updates anything on its own.

**Mechanism in core, H7 itself never fetches on behalf of a plugin.** Only the
`h7` CLI runs `git`, and only when the user types a command that needs it.
Plugins keep `network = false`. Every git operation wraps the **system `git`
executable** (`$H7_GIT`, else `git` on `PATH`); H7 links no git library. A
missing git is a clear error naming what to install. Registry and plugin
fetches run git with `GIT_ALLOW_PROTOCOL=file:git:ssh:https` and refuse URLs
that start with `-`, so an index cannot smuggle a git option or transport.

#### Profiles: shareable files apart from machine state

The H7 home (`$H7_HOME` or `~/.h7`) is split in two:

| Shareable (the profile) | Machine-only (never in the profile) |
|---|---|
| `config.toml` | `sessions/`, `logs/`, `memory/`, `plugin-data/` |
| `plugins/` (hand-written plugins, and installed ones) | `plugins.json` (disabled set and **approvals**) |
| `plugins.lock` | `server.lock`, the socket / pipe |
| `registries.toml` | `cache/` (registry checkouts, source repos), `install.lock` |

- **Where H7 reads shareable files.** If `<home>/profile/` is a directory,
  every shareable file is read from there and the copies directly under
  `<home>` are ignored (no merging; `h7 profile status` names any ignored
  file). Otherwise they are read from `<home>` as in M4/M5. The server picks
  the location at start; `h7 profile init|clone` tell the user to run
  `h7 server restart` when a server is running.
- **`h7 profile init`** creates `<home>/profile/` as a git repository, moves
  the shareable files that exist under `<home>` into it (migration), writes a
  commented starter `config.toml` if there was none, and a `.gitignore`. It
  stages the files and does not commit.
- **`h7 profile clone <git-url>`** clones into `<home>/profile/` (refused if
  one exists). **`h7 profile pull`** is `git pull --ff-only` and reports what
  changed in `plugins.lock`. **`h7 profile push [-m msg]`** commits every
  change (`git add -A`) and pushes; it refuses while `plugins/` holds an
  installed plugin that `plugins.lock` no longer lists (its code would be
  committed). **`h7 profile status`** shows the location, git
  state, ahead/behind, ignored legacy files and each plugin against the lock.
- **Permissions are never shared.** Approvals live in `plugins.json`, which
  is machine-only; every plugin with a permission list asks again on each
  machine (M5's flow). A profile can carry code, never consent.
- **First run.** The server writes a commented starter `config.toml` where
  H7 reads it, when none exists (never overwriting one).

#### Registries: git repositories of index files

A registry is a **git URL plus an optional subdirectory and branch**, holding
index files (like a Homebrew tap). The default registry is the folder
`h7-plugins/` inside the main repository `hkfe/h7` (index files only, never
embedded in the binary, nothing installed from it by default), on the
remote's default branch. `hkfe/h7` is private: fetching the default
registry needs the user's normal git access to it.

```
<registry root>/            # the repo root or its subdirectory
  registry.toml             # format = 1
  plugins/<name>.toml       # one file per plugin
```

```toml
# plugins/git-status.toml
name = "git-status"
description = "Branch and dirty state in the status line"
source = "https://github.com/someone/h7-git-status.git"
path = ""                      # subdirectory of the source repo; "" = root

[[versions]]
version = "1.2.0"              # MAJOR.MINOR.PATCH
commit = "<40 or 64 hex>"      # exact pinned commit
sha256 = "<64 hex>"            # tree checksum, below
min_h7 = "0.1.0"
[versions.permissions]         # must equal the plugin.toml at that commit
exec = ["git"]
fs_read = ["{project}"]
```

`registries.toml` (shareable) lists registries; when it is absent the
default registry alone is configured. `h7 registry add <name> <url> [--path
<dir>] [--branch <b>] | remove <name> | list | update [name]` manage them;
`h7 registry entry` prints a ready-to-paste index entry for a commit.

**Cache and offline.** Each registry is fetched as a shallow, blob-filtered,
sparse clone of just its subdirectory into `<home>/cache/registries/<name>/`
(machine-only). Only `h7 registry add` and `h7 registry update` touch the
network for indexes; `search`, `install` and `update` read the cached index
and say when it is missing or older than 7 days. Plugin sources are fetched
by exact commit into bare repos under `<home>/cache/sources/`, so a
reinstall of a commit already fetched works offline.

**Tree checksum.** `sha256` is SHA-256 over the bytes
`"h7-tree-v1\0"`, then for each regular file of the plugin tree in ascending
byte order of its path (UTF-8, `/`-separated, relative to the plugin root):
`path, 0x00, size as 8-byte big-endian, content`. Lowercase hex. The tree is
read from git objects (`ls-tree`, `cat-file`), never from a checkout, so line
ending conversion cannot change it. Symlinks, submodules, `..`, `\`, `:`,
`.git`, case-insensitive duplicates, more than 1000 files or 16 MiB, a
missing `init.luau` and the reserved root name `.h7-installed` refuse the
tree. The same function over an installed directory (ignoring its root
`.h7-installed` marker) detects local edits.

**Lockfile.** `plugins.lock` (shareable, TOML, `format = 1`) records per
installed plugin: `version`, `registry`, `source`, `path`, `commit`,
`sha256`. Installed plugin directories are listed in a managed block of the
profile's `.gitignore`: the lock travels, the code is fetched again and
verified on each machine. Plugins without a lock entry are the user's own
and are committed with the profile.

**Commands.** `h7 plugin search <q>` (name, version, description and what
it asks to do), `h7 plugin install [registry/]<name>[@version]` (resolve in
the cached index, fetch the pinned commit, verify the checksum and that
`plugin.toml` asks exactly what the index says, place under `plugins/`,
record in the lock, then M5's approval), `h7 plugin update [name[@version]]`
(a changed permission list asks again, as M5 does for any changed
`plugin.toml`; locally edited plugins are refused without `--force`),
`h7 plugin remove <name>` (removes the directory, the lock entry and the
approval; `plugin-data/` is kept), `h7 plugin sync` (installs what the lock
lists and is missing, removes what it installed and the lock no longer
lists, reports edited ones).

**Crate.** `h7-profile` (new): git runner, profile operations, tree
checksum, index, lockfile, install. It depends on `h7-protocol` only; the
binary passes it the `plugin.toml` reader from `h7-plugin`.

**Done when** a profile made on one home and pushed to a local bare repo is
cloned on a second home, `h7 plugin sync` installs the locked plugins from a
local bare registry with checksums verified, each asks for approval on the
second home, and no test touches the network.
