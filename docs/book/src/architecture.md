# Architecture

H7 is built on four rules. Everything else follows from them.

1. **The server owns all state; windows only display it.** Sessions, their
   history, approvals and plugins live in the one server per machine. A
   window can be closed and reopened without losing anything.
2. **Every agent speaks one shared language inside H7.** A backend is a
   translator between one agent CLI and H7's events and commands. Nothing
   outside the backends knows which agent is running.
3. **Everything passes through one event bus.** Every event from an agent and
   every message to it goes through the bus before it is recorded. Plugins
   hook in there and nowhere else.
4. **Plugins run in a sandbox.** One thread and one Luau state per plugin,
   memory and time limits, no native code, no bytecode. A plugin that fails
   is stopped; it cannot take the server down.

## Shape

```text
  windows and commands (h7, h7 run, h7 send, h7 attach, ...)
                 │  local socket or named pipe, JSON-RPC 2.0
            h7 server
              ├─ sessions + numbered event history
              ├─ turn queue and approvals
              ├─ event bus ──── plugin host (Luau, one sandbox per plugin)
              └─ backends: claude, codex   (translators)
                 │  each agent's own protocol      ▲ MCP, for plugin tools
            claude CLI / codex app-server ─────────┘
```

## The server

- **One per H7 home.** Any `h7` command that needs a server starts one in
  the background. A lock file makes concurrent starts end with exactly one.
- **The protocol** is newline-delimited JSON-RPC 2.0 over a Unix socket, or a
  named pipe on Windows. A client says `hello`, the server answers with its
  protocol version and capabilities (`turns`, `approvals`, `unsubscribe`,
  `commands`, ...). New features are added as new methods, optional fields
  or capabilities, so older clients keep working.
- **Sessions** have a numbered event log. A client that attaches gets a
  replay from any point, then live events, without gaps or duplicates. The
  log is also written to `sessions/<id>.jsonl`.
- **Turns.** Messages to a session are numbered and answered in order; a
  message sent mid-turn waits on the server.
- **Approvals.** A backend's permission request reaches every attached
  client. The first answer wins.
- **Process trees.** When the server has to stop an agent, it stops the
  agent's whole process tree, not only the process it started.

## The shared language

Every backend produces the same events: `session_started`, `user_message`,
`assistant_text`, `tool_call`, `tool_result`, `approval_requested`,
`approval_resolved`, `usage`, `turn_completed`, `backend_error`,
`session_exited`, `raw` and `notice`.

Tool calls and approval requests carry a **kind** (`read`, `edit`, `shell`,
`search`, `web`, `plugin`, `other`) next to the agent's own tool name. That
is what lets the window, and a plugin that says "approve reads", mean the
same thing for every agent.

Between a backend and the bus, a **conform** stage checks what every backend
must uphold: a tool result or approval refers to a tool call already seen,
an approval is answered once, and `session_exited` comes last. A violation
becomes an error in the session instead of a broken stream.

## Plugin tools over MCP

Tools that plugins add reach the agent through `h7 mcp-bridge`, a small
process the agent CLI starts from the MCP configuration H7 passes it. The
bridge connects back to the server and presents its session's bridge token:
a random secret the server makes for each session, passes only to that
session's bridge and revokes when the session ends. The server takes the
session of a tool call from the token, never from a session id the caller
claims, and refuses a call without a live token. Every plugin tool call goes
through an approval.

## Opinionated core, extensible edges

H7's split for every feature: **mechanism, storage, delivery and security in
the core; behaviour and policy in plugins.** The core ships the window, the
approvals, the backends and the built-in commands. Everything optional is
meant to be a plugin, and H7 ships none.
