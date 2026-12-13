# memory

Project memory that does not depend on the backend. Decisions, conventions
and pitfalls are kept by H7 and given to every new session in the project,
whether Claude or Codex runs it. Agents can record what they learn and search
for it.

```
h7 plugin install memory
```

## What it does

- **Notes per project.** A note is one short fact: `tests need
  RUST_TEST_THREADS=3`, `never push to master`, `the parser lives in
  src/parse.rs`. Notes are kept in H7's project memory, so every session whose
  folder is in the project shares them. (The project is the nearest folder
  holding `.git`.) They stay on this machine.
- **Every new session gets them.** With its first message, a new session
  receives the pinned notes, then the newest ones, within 4 KiB. They appear
  in the transcript as one `context` line, so you see exactly what the agent
  was told:

  ```
  Project notes from the memory plugin (recorded by the user and earlier sessions; note_add records a new one, note_search finds more):
  - #2 [pinned] never push to master
  - #3 the parser lives in src/parse.rs
  - #1 tests need RUST_TEST_THREADS=3 #tests
  ```

  Later messages get nothing more. A session that started before you added a
  note gets it with its next new session, or with `note_search`.
- **Agents keep it up to date.** The `note_add` and `note_search` tools work
  the same for every backend. Each call asks for approval like any plugin
  tool, so you decide what gets recorded.
- **Tags.** `#words` in a note become its tags, and searches match them.

## Commands

| Command | What it does |
|---|---|
| `/remember <text>` | Save a note. `#words` become tags. |
| `/remember --pin <text>` | Save a pinned note: it always goes first to new sessions. |
| `/notes [words]` | List the notes, or only those containing every word. Enter on one offers Pin/Unpin, Forget and Cancel. In `h7 attach` the list comes as a notice. |
| `/pin <number>` | Pin a note, or unpin a pinned one. |
| `/forget <number>` | Delete a note. |

## Tools

| Tool | Input | Returns |
|---|---|---|
| `note_add` | `{ text, tags? }` | `{ number }` |
| `note_search` | `{ query? }` | `{ notes: [ { number, text, tags, pinned } ], total }`: every word of the query must appear in the note or its tags, case ignored, newest first, at most 20. No query lists the newest. |

## Settings

| Key | Default | Meaning |
|---|---|---|
| `inject` | `true` | Give each new session the notes with its first message. |
| `inject_bytes` | `4096` | At most this many bytes of notes go to a new session (32 KiB at most). |

```
h7 config set plugins.memory.inject false
```

## Permissions

| Permission | Why |
|---|---|
| `memory = ["project"]` | Where the notes live. |

No files, programs, network or sessions.

## Storage

Notes are entries `memory/note/<number>` in the project scope of H7's memory
(`<h7 home>/memory/`), with the next number under `memory/next`. A note is at
most 2000 bytes; a project keeps at most 500.

## Follow-ups

These wait for H7 APIs that have not landed yet:

- Giving the notes to a session when it is created rather than with its first
  message, so a session started without a prompt has them at once (a
  `session:created` topic, GAP-5).
- Editing a note in place from `/notes` (free text in `h7.ui.pick`, core T19).
- Sharing notes through the profile, for users who want them on several
  machines (the memory store is machine-local today).
