# memory

Project notes that don't depend on the backend. Decisions, conventions and
gotchas are kept by H7, not by Claude Code or Codex, and every session in the
project gets them, whichever agent it runs.

```
h7 plugin install memory
```

## What it does

- **Keeps notes per project.** The project is the nearest folder above the
  session's folder that holds `.git` (otherwise the folder itself). Notes are
  stored in H7's project memory, on this machine only.
- **Gives them to every session.** A session's first message carries every
  pinned note plus the 10 most recent ones, 4 KiB at most. Later messages
  carry the notes added since, by you or by another session's agent. A
  session's agent is never sent back a note it wrote itself. Each block says
  that it comes from the memory plugin and is recorded in the transcript as a
  `context` line.
- **Lets the agent keep them.** The `note_add` tool records a note, and
  `note_search` looks notes up. Like every plugin tool, both ask for your
  approval first.
- **Shows them.** `/notes` opens a sidebar panel with the project's notes
  (pinned first, marked `★`). Press Enter on a note to pin or unpin it, forget
  it, or edit its text (`Edit…`).

## Commands

| Command | What it does |
|---|---|
| `/remember <text>` | Save a note. `#words` in the text become tags. `/remember ! <text>` pins it. |
| `/forget <n>` | Delete note `n` (`12` or `#12`). |
| `/notes` | Open the notes panel, or close it if it's open. |
| `/notes pin <n>`, `/notes unpin <n>` | Pinned notes go to every new session, however old they are. |
| `/notes find <words>` | List the notes that contain every word, in their text or tags. |
| `/notes send` | Attach every note to your next message (within the budget). |

## Tools

- `note_add { text, tags? }` returns `{ saved = { id, text, tags, pinned, by } }`.
- `note_search { query?, limit? }` returns `{ notes = [...] }`, with pinned
  notes first, then the newest. An empty query lists the newest notes.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `inject` | `true` | Attach notes to sessions' messages. Off: notes are only reached through the tools and `/notes send`. |
| `recent` | `10` | How many recent notes (besides the pinned ones) a new session gets. |
| `budget` | `4096` | The most bytes of notes attached to one message. |

`h7 config set plugins.memory.recent 20`, for example.

## Permissions

- `memory = ["project", "session"]`: the notes live in project memory. Session
  memory holds the highest note number each session has seen, so a reload
  doesn't send them again.

Nothing else: no files, no programs, no network.

## Limits

500 notes per project, 2000 bytes per note, 8 tags per note.

## Waiting for

- **A session-created hook (GAP-5).** Notes go with a session's first
  message, not when the session starts, so a session that is started and
  left idle hasn't seen them yet. That makes no difference to the agent.
- **Syncing.** Project memory is machine-local. Notes don't travel with
  `h7 profile push`.
