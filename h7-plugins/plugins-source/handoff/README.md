# handoff

Long sessions get slow and lose focus. `/handoff` carries the work into a
fresh session without losing the thread. The agent writes a handoff summary,
and a new session in the same folder starts with it.

```
h7 plugin install handoff
```

## What it does

1. **Asks the agent for a summary.** It sends one message to the current
   session, marked as coming from the handoff plugin. The message asks for
   Markdown with fixed sections: Goal, Decisions, State of the code, Files
   touched, Open problems, Next step. The agent is told not to call tools.
   The plugin waits for that turn to end (up to `timeout` seconds) and takes
   the agent's final text.
2. **Starts a fresh session** with the same backend (or the one given with
   `--to`), in the same folder, and in the same permission mode when plugins
   may use it. Otherwise it uses the backend's default mode. The new session
   gets `role = handoff` and `handoff-from = <old id>`. The old one gets
   `handoff-to = <new id>`.
3. **Gives it the summary.** The summary goes with the new session's first
   message, recorded as a `context` line that says where it came from. If you
   wrote a note, the note is that first message, so the new agent starts at
   once. Without a note, the summary waits for whatever you type first.
4. **Switches the window** to the new session. With `--close` (or the
   `close_old` setting), it also closes the old session.

If the agent can't be asked (for example, the session runs in a mode where
plugins may not send, such as bypass), the plugin hands off a **digest**
instead: your last messages, the agent's last answer and the files its tools
read or edited. `--quick` asks for the digest straight away, which is useful
when the session is stuck or its context is full.

## Commands

| Command | What it does |
|---|---|
| `/handoff [note]` | Hand off, with an optional note for the next session ("carry on with the parser tests"). |
| `/handoff --to <backend> [note]` | Hand off to another backend (`--to codex`). |
| `/handoff --quick [note]` | Hand off a transcript digest without asking the agent. |
| `/handoff --close …`, `/handoff --keep …` | Close (or keep) the old session, whatever `close_old` says. |
| `/handoff last` | Show where this session was handed off to, and whether the new session has taken the summary yet. |

The `usage` plugin suggests `/handoff` when a session's context passes 80%.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `timeout` | `300` | Seconds to wait for the agent's summary. After that, the plugin hands off a digest instead. |
| `close_old` | `false` | Close the old session after a handoff. |

## Permissions

- `sessions = "drive"`: to send the summary request to the current session,
  start the new session and label both. As with every plugin, H7 refuses to
  start a session in a mode that doesn't ask, unless you granted it in
  `config.toml`.
- `memory = ["session"]`: the summary waits in the new session's memory until
  its first message, so a reload doesn't lose it.

## Waiting for

- **`model` at session create (GAP-2).** The new session starts on the
  backend's default model. The plugin says so, and `/model` switches it. The
  plugin already passes the model, for when `h7.sessions.create` accepts it.
- **AgentTunnel (`h7.tunnel.ask`, core T11).** The summary request is a plain
  message in the old session today. With the tunnel it becomes an ask with
  an auto-reply, so a summary can't get lost.
- **Switching windows (GAP-4).** The plugin switches the window that ran
  `/handoff` with `ctx.switch_session`. If that window is gone, it says to
  use the session switcher instead.
