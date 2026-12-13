# handoff

Long sessions get slow and lose focus. `/handoff` carries the work into a
fresh session without losing the thread: the current agent writes a summary
in a fixed shape, a new session in the same folder starts from it, and your
window switches to the new session.

```
h7 plugin install handoff
```

## What it does

1. **Asks for the summary.** It sends the current session one message asking
   for these sections, and nothing else: *Goal*, *Decisions*, *State of the
   code*, *Files touched*, *Open problems*, *Next step*. If a turn is running,
   the message waits behind it. The message says it comes from the handoff
   plugin, and it is recorded in the transcript like any other.
2. **Starts the new session.** Same backend (or the one given with `--to`),
   same folder, and the same permission mode when a plugin may use it. Its
   first message is the summary, headed by a line saying where it came from,
   plus your note if you gave one.
3. **Links the two.** The new session gets the labels `role = handoff` and
   `handed-off-from = <old id>`; the old one gets `handed-off-to = <new id>`.
   The session switcher shows the role.
4. **Switches the window** that ran `/handoff` to the new session. The old
   one stays open (see `close_old`), so you can go back to it.

## Commands

| Command | What it does |
|---|---|
| `/handoff` | Hand off to a new session with the same backend. |
| `/handoff <note>` | The same, with a note for the next agent (`/handoff start with the failing parser test`). |
| `/handoff --to codex [note]` | Hand off to another backend (`claude`, `codex`). |

## Permission modes

A plugin may start a session only in a mode in which the agent asks before
it edits a file or runs a command (Claude `default` or `plan`, Codex
`read-only` or `plan`), unless you grant more in `config.toml`:

```toml
[plugins.handoff]
allow_modes = ["acceptEdits"]
```

When the old session's mode is not allowed, the new session starts in the
backend's asking default and a warning says so. Change it with
`/permissions` in the new session.

## Settings

| Key | Default | Meaning |
|---|---|---|
| `instructions` | `""` | Extra instructions added to the summary request (`keep it under 300 words`). |
| `close_old` | `false` | Close the old session once the new one has started. |

```
h7 config set plugins.handoff.instructions "List the exact commands to rerun the failing tests."
```

## Permissions

| Permission | Why |
|---|---|
| `sessions = "drive"` | Asking the current session for the summary, starting the new one, labelling both. |

No files, programs, memory or network.

## Limits

- The summary may take up to 15 minutes; past that the handoff stops with a
  warning and nothing is created.
- At most 24 KiB of summary is passed on.
- One handoff at a time per session.

## Follow-ups

These wait for H7 APIs that have not landed yet:

- Keeping the old session's model in the new one (`model` at session create,
  GAP-2). Today the new session starts on the backend's default model.
- Asking for the summary as a tunnel message (`h7.tunnel.ask`, core T11),
  which is hop-safe and recorded as coming from the plugin.
- A toast from the `usage` plugin suggesting `/handoff` when the context is
  nearly full (needs context accounting, GAP-6).
