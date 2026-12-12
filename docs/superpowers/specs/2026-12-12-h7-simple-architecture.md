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
and the binary's wiring), `h7` (the binary and the TUI).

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

### 6.5 Examples shipped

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
