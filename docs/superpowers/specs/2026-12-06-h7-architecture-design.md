# H7 — architecture and build plan

Date: 2026-12-06
Status: draft for review

## 1. What H7 is

H7 is a coding-agent CLI written in Rust. It does not talk to model APIs
itself. It wraps existing agent CLIs (Claude Code first, then Codex and
others) and puts one common layer on top of them:

- **One server per machine.** The first `h7` command starts it. It owns every
  session, every backend process and every plugin.
- **Thin clients.** Each terminal tab is a client that connects to the server,
  identifies itself, and attaches to sessions. Clients hold no state that
  matters.
- **Thin core, powerful plugins.** The core is a process supervisor, an event
  bus, the client protocol and a plugin host. Features such as cross-agent
  messaging and shared context are plugins written in Luau.
- **Windows, Linux and macOS** are equal targets.

### Principles

1. The server owns state; clients are views.
2. The protocol is versioned and capability-negotiated from the first commit.
3. Every backend maps into one event model. Nothing above the adapter knows
   which CLI is running.
4. Plugins intercept events, not just observe them.
5. Plugin UI is declarative, so it works in every client, including remote ones.
6. Security boundaries (transport, authentication, plugin permissions) live in
   the core, never in a plugin.

## 2. Architecture

```
 terminal tab        terminal tab        remote machine (M6)
 ┌──────────┐        ┌──────────┐        ┌──────────┐
 │ h7 client│        │ h7 client│        │ h7 client│
 └────┬─────┘        └────┬─────┘        └────┬─────┘
      │ local socket      │                   │ TLS
      └─────────┬─────────┴───────────────────┘
          ┌─────▼──────────────────────────────────────┐
          │ h7 server (one per machine)                │
          │                                            │
          │  client registry ── protocol (JSON-RPC)    │
          │         │                                  │
          │  ┌──────▼──────┐     ┌──────────────────┐  │
          │  │  event bus  │◄───►│ plugin host      │  │
          │  │ (intercept) │     │ (Luau, sandboxed)│  │
          │  └──────▲──────┘     └────────┬─────────┘  │
          │         │                     │ tools      │
          │  ┌──────┴────────┐    ┌───────▼────────┐   │
          │  │session manager│    │ MCP endpoint   │   │
          │  └──────▲────────┘    └───────▲────────┘   │
          │         │ common events       │            │
          │  ┌──────┴────────┐            │            │
          │  │backend adapter│            │            │
          │  └──────▲────────┘            │            │
          └─────────┼─────────────────────┼────────────┘
                    │ JSON lines          │ MCP
              ┌─────▼─────────────────────▼─────┐
              │ claude / codex / ... (child CLI)│
              └─────────────────────────────────┘
```

### 2.1 Crates

One Cargo workspace, one shipped binary (`h7`). The server runs from the same
executable as the client (`h7 server run`), so auto-start never has to find a
second file.

| Crate | Purpose | Depends on |
|---|---|---|
| `h7-protocol` | Message types, JSON-RPC framing, protocol version, local-socket transport and socket path rules | serde, tokio, interprocess |
| `h7-server` | Library: listener, client registry, session manager, event bus, backend adapters | h7-protocol |
| `h7-client` | Library: find or start the server, connect, handshake, typed request API | h7-protocol |
| `h7-plugin` (M3) | Luau plugin host and the plugin API | h7-server types, mlua |
| `h7` | The binary: CLI commands, terminal UI, screensaver | all of the above |

Backends and the event bus start as modules inside `h7-server` and are split
out only if they grow enough to need it.

### 2.2 Transport and discovery

- **Local transport:** the `interprocess` crate. A named pipe on Windows
  (`\\.\pipe\h7-<user>`), a Unix socket elsewhere (`$XDG_RUNTIME_DIR/h7/h7.sock`,
  falling back to `~/.h7/h7.sock`). The socket is readable by the owning user only.
- **Framing:** JSON-RPC 2.0, one JSON object per line. Requests, responses and
  notifications in both directions.
- **Auto-start:** a client tries to connect. If that fails it takes a lock
  file, spawns `h7 server run` detached from the terminal, and retries with
  back-off for up to three seconds. The lock stops two tabs racing to start
  two servers. The server enforces a single instance by owning the socket.
- **Server files:** config in `~/.h7/config.toml`, logs in `~/.h7/logs/`,
  session logs in `~/.h7/sessions/`, plugins in `~/.h7/plugins/`.

### 2.3 Handshake and identity

The first message on every connection is `hello`:

```json
{"jsonrpc":"2.0","id":1,"method":"hello","params":{
  "protocol_version": 1,
  "client": {"name":"h7-cli","version":"0.1.0","kind":"cli","pid":1234,"cwd":"C:/work/app"},
  "capabilities": ["ui.statusline","ui.panel"]
}}
```

The server replies with its own version, the capabilities it supports, and a
`client_id`. Any other first message closes the connection. If the protocol
versions are incompatible the server says so and the client prints how to
restart the server (`h7 server restart`).

`kind` is what later lets the server treat a CLI tab, a remote client and an
automated client differently.

### 2.4 Sessions and the event model

A session is one running backend process plus its event log. It has an id, a
working directory, a backend kind and a state (`starting`, `running`, `idle`,
`exited`).

Every backend adapter converts its CLI's output into these events:

| Event | Meaning |
|---|---|
| `SessionStarted` | Backend is up; carries backend name, model, backend session id |
| `AssistantText` | Text from the agent (streamed chunks or whole messages) |
| `ToolCall` | The agent invoked a tool: id, name, input |
| `ToolResult` | The tool finished: id, output, error flag |
| `ApprovalRequested` | The agent needs permission for an action |
| `ApprovalResolved` | Someone answered |
| `Usage` | Token and cost figures when the backend reports them |
| `TurnCompleted` | The agent finished responding to one user message |
| `BackendError` | The backend reported or caused an error |
| `SessionExited` | The process ended; carries the exit code |
| `Raw` | Any backend line the adapter did not map, passed through untouched |

`Raw` keeps the model honest: nothing a backend emits is dropped, so plugins
can use backend-specific data before the common model catches up.

Each event gets a per-session sequence number. Clients subscribe with
`from_seq`, so a client that attaches late or reconnects replays what it
missed and then follows live. Events are held in memory and appended to a
JSON-lines file per session.

### 2.5 Backend adapters

```rust
trait Backend {
    async fn spawn(config: SessionConfig) -> Result<(BackendHandle, Receiver<AgentEvent>)>;
}
// BackendHandle: send_user_message, interrupt, answer_approval, shutdown
```

Adapters drive each CLI through its machine interface and never read its
terminal UI:

- **Claude Code:** print mode with streaming JSON in both directions.
- **Codex:** its JSON exec mode (or its app-server mode if that proves richer).

The exact flags and output shapes are confirmed against the installed CLI
versions as the first step of each adapter: real output is recorded as test
fixtures and the parser is written against those.

Each adapter declares capabilities (multi-turn input, interrupts, approval
routing, MCP support) so the server and clients can degrade gracefully.

### 2.6 Event bus

Every event passes through the bus before it reaches the session log or any
client. The bus runs an ordered chain of interceptors. An interceptor can pass
an event on, change it, drop it, or emit extra events. In M1 the chain is
empty; in M3 plugins register interceptors. User input and approval answers
travel the same bus in the other direction, so plugins can intercept those too.

### 2.7 Plugins (M3, M4)

- **Language:** Luau through `mlua`, chosen for its sandbox.
- **Layout:** `~/.h7/plugins/<name>/` with a `plugin.toml` manifest and a
  `main.luau` entry point. The manifest declares the permissions the plugin
  needs (run processes, read or write paths, network, see other sessions). The
  user approves them at install.
- **Isolation:** one Luau VM per plugin, with a time budget per callback so a
  stuck plugin cannot stall the server. Plugins reload without restarting it.
- **API surface:**
  - `h7.on(event, handler)` — intercept events; return a changed event, or
    `false` to drop it.
  - `h7.tool.register{...}` — add a tool the agents can call.
  - `h7.exec{...}` — run an outside process (permissioned).
  - `h7.session.*` — list, create, message and watch sessions.
  - `h7.store.*` — per-plugin key-value storage.
  - `h7.ui.*` — status line segments, panels, commands, notifications.
- **How plugin tools reach wrapped CLIs:** the server hosts an MCP endpoint
  and starts every backend configured to use it. A tool registered by a plugin
  appears to Claude Code or Codex as an ordinary MCP tool. This is the one
  mechanism that works across backends without touching their internals.
- **UI is declarative.** A plugin describes what to show (text, lists, tables,
  progress, inputs, key bindings); each client renders it. Plugins never write
  to a terminal directly.

### 2.8 Remote attach (M6)

A TCP listener in the core, off by default, carrying the same protocol over
TLS. A remote client pairs once with a short-lived code and then holds a
device token. Remote clients get a permission set of their own.

## 3. Milestones

Each milestone gets its own detailed task plan when it starts, and ships
something usable.

### M1 — Core slice

**Goal:** `h7 run "prompt"` starts the server if needed, runs Claude Code as
the backend and streams its output; `h7 attach` from a second tab shows the
same live session.

Commands: `h7 run`, `h7 attach [id]`, `h7 ls`, `h7 server run|start|status|stop|restart`,
`h7 screensaver` (the existing animated logo).

Protocol methods: `hello`, `session.create`, `session.list`, `session.subscribe`,
`session.send`, `session.interrupt`, `session.close`, `server.status`,
`server.shutdown`; notifications `session.event` and `session.state`.

Approvals are not routed yet: the backend runs with whatever permission mode
the user passes through.

Tasks, in order:

1. **Workspace.** Convert the repo to a workspace; move the logo into the `h7`
   binary crate behind `h7 screensaver`; add `clap`; add CI on Windows, Linux
   and macOS (build, test, clippy, fmt).
2. **Protocol types.** Messages, JSON-RPC envelope, line framing, version and
   capability types, with round-trip tests.
3. **Transport.** Socket path rules per platform, listener and connector
   wrappers, tests that a client and server exchange framed messages.
4. **Server skeleton.** Accept loop, client registry, `hello`, `server.status`,
   `server.shutdown`, single-instance guard, file logging.
5. **Client library and auto-start.** Connect, lock-guarded spawn, back-off,
   handshake; `h7 server` subcommands.
6. **Sessions and bus.** Event model, sequence numbers, replay, session log
   files, the (empty) interceptor chain; a fake backend binary that plays a
   scripted event stream, for tests.
7. **Session commands.** `session.*` methods and `h7 run` / `attach` / `ls`,
   integration-tested against the fake backend with two clients at once.
8. **Claude adapter.** Record real output as fixtures, write the parser
   against them, then spawn the real CLI.
9. **Hardening.** Stale sockets and locks, server crash while clients are
   attached, backend crash mid-turn, CI green on all three systems, README.

Done when: the goal works on all three systems; two clients see identical
event streams; killing the client does not kill the session; a late attach
replays from the start.

### M2 — Interactive client

A terminal UI (`ratatui`) opened by bare `h7`: transcript, input box, session
switcher, approval prompts, status line, and the screensaver when the tab goes
idle. Approval routing lands here: `ApprovalRequested` reaches every attached
client and the first answer wins.

### M3 — Plugin host

`h7-plugin`: Luau VMs, manifest and permissions, the event, tool, exec,
session and store APIs, the MCP endpoint that exposes plugin tools to
backends, time budgets, hot reload, `h7 plugin install|list|remove`.

### M4 — Plugin UI

The declarative UI API and its rendering in the client: status line segments,
panels, commands, notifications, key bindings.

### M5 — More backends

The Codex adapter, per-backend capability flags surfaced to clients, and a
written guide for adding an adapter.

### M6 — Remote attach

TLS listener, pairing, device tokens, per-client permissions, `h7 attach
--host`.

### M7 — Cross-agent features

Shipped as first-party plugins, to prove the plugin API is enough: agent-to-agent
messaging (a mailbox plus a `send_to_agent` tool), a shared context store
agents can read and write, and a simple orchestrator that fans a task out to
several sessions.

## 4. Cross-cutting

- **Runtime:** `tokio`.
- **Errors:** `thiserror` in libraries, `anyhow` in the binary. A failing
  session never takes the server down; a failing plugin is disabled and
  reported, not fatal.
- **Logging:** `tracing`, written to the server log file; `h7 server logs`
  tails it.
- **Testing:** unit tests per crate; golden tests for protocol messages;
  recorded fixtures for every backend parser; integration tests that run a
  real server against the fake backend; the same suite on all three systems
  in CI.
- **Compatibility:** the protocol version only changes for breaking changes;
  everything else is added behind capabilities.

## 5. Decisions made here that are open to challenge

1. One binary containing both client and server.
2. JSON-RPC over newline-delimited JSON, rather than adopting an existing
   agent protocol wholesale.
3. Plugin tools reach backends through an MCP endpoint hosted by the server.
4. Approval routing waits for M2; M1 passes the backend's permission mode through.
5. Remote attach is core, not a plugin.
6. The interactive UI comes before the plugin host.
