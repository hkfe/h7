# H7 iteration 02: design

Status: approved by the owner on 2026-12-13 ("just go implement").
Its "One process" and TUI parts are replaced by
`2026-12-13-h7-architecture-v2-design.md`: the `h7` crate below is gone.

## Goal

A terminal app for working with Claude Code that the owner uses every day
while building it. The MVP does one thing well: chat with one Claude agent
in a good TUI. It needs no migration: H7 sits on top of Claude Code's own
config, sessions, slash commands and skills.

## Decisions

- **Stack:** Rust for the engine and the TUI, Luau for scripts. No other
  shipped language.
- **Backend:** Claude only. Codex comes later, behind the same backend
  interface.
- **How Claude is driven:** the real `claude` CLI in structured mode
  (stream-json in and out). Not a wrapped terminal, not the API.
- **One process.** No server in the MVP. The code is split so a server can
  own sessions later without changing the TUI or scripts.
- **No migration:**
  - Claude's config just applies (`~/.claude`, CLAUDE.md, MCP servers,
    skills, hooks, permission rules), because it is the real `claude`.
  - Old chats show up: H7 lists and opens Claude Code's own session files.
  - It works both ways: H7 chats are Claude sessions, so Claude Code's
    `/resume` sees them, and H7 continues any Claude Code chat with
    `--resume <id>`.
  - The user's slash commands and skills appear in H7's `/` menu and run.
- **H7 keeps no copy of chats.** Claude's session files are the source of
  truth. H7 stores only its own extras, keyed by Claude's session id.

## Shape

One binary, `h7`, one Cargo workspace:

| Crate | Job | Depends on |
|---|---|---|
| `h7-claude` | Runs `claude` in structured mode; parses its output into typed events; writes messages and control replies. | nothing in H7 |
| `h7-history` | Reads Claude's session files: lists chats, loads a transcript for display, finds slash commands and skills. | nothing in H7 |
| `h7-core` | `Session` (one `claude` process and its live state) and the **core API** every client uses. | `h7-claude`, `h7-history` |
| `h7-lua` | Luau runtime (mlua, Luau). Loads scripts, reloads them on save, exposes the core API. | `h7-core` |
| `h7` | The binary: CLI arguments and the ratatui TUI. | all of the above |

**The rule:** the TUI and Luau only talk to the core API. They never run
`claude` or read Claude's files themselves. Later the core can move into a
background server and the same API goes over a socket.

## `h7-claude`: driving Claude

Spawn, in the chat's folder:

```
claude --input-format stream-json --output-format stream-json --verbose
       --include-partial-messages --permission-prompt-tool stdio
       [--resume <id>] [--model <m>] [--permission-mode <mode>]
```

Events out (the only thing the rest of H7 sees):

- `Started { session_id, model, cwd, tools, mcp_servers, slash_commands }`
- `TextDelta`, `ThinkingDelta`, `Text` (a finished block)
- `ToolCall { id, name, input }`, `ToolResult { id, output, is_error }`
- `ApprovalNeeded { request_id, tool, input }`
- `Question { request_id, questions }` (Claude's AskUserQuestion)
- `TurnEnded { usage, cost_usd, duration }`
- `Ended { reason }` (the process exited)

Commands in: send a message; answer an approval (allow, allow with edited
input, deny with a reason); answer a question; interrupt; set the model;
set the permission mode.

Facts already checked against the real CLI (2.1.346) in iteration 01:

- An AskUserQuestion approval is answered with allow plus
  `updatedInput.answers{question: label}`.
- `set_model` and `set_permission_mode` work as control requests.
- `bypassPermissions` needs the launch flag; without it the reply has
  `error_code = bypass_not_launched`.
- `--include-partial-messages` streams text, thinking and tool-input
  deltas. Tool stdout is not streamed.
- `--resume <id>` keeps the session id and the context.

To check in the first task: whether custom slash commands
(`~/.claude/commands`, `.claude/commands`) and built-ins (`/compact`) are
expanded when sent in structured mode. If not, `h7-history` expands custom
commands itself (frontmatter and `$ARGUMENTS`), and built-ins map to H7
actions (`/clear` = new chat, `/model` = set model).

Errors: a malformed line is logged and skipped. If `claude` exits, the
session shows `ended` with the reason, and the next message restarts it with
`--resume`.

## `h7-history`: Claude's files

- **Chats:** `~/.claude/projects/<project-key>/<session-id>.jsonl`, where
  the project key is the folder path with every non-alphanumeric character
  replaced by `-`. A chat's title is its first user message (or its
  `summary` line); its time is the file's last change.
- **List:** chats for the current folder first, then all chats, newest first.
- **Transcript:** turn the jsonl lines into the same events `h7-claude`
  emits, so the TUI draws an old chat and a live one the same way. Lines it
  does not know are skipped.
- **Commands and skills:** `~/.claude/commands/**/*.md`,
  `<repo>/.claude/commands/**/*.md`, and skills from `~/.claude/skills` and
  `<repo>/.claude/skills`, with their descriptions, for the `/` menu.
- Read only. H7 never writes Claude's files.

## `h7-core`: sessions and the core API

- `Core::list_chats(scope)`, `Core::open(chat_id | new in folder)`,
  `Session::send(text)`, `Session::approve(...)`, `Session::answer(...)`,
  `Session::interrupt()`, `Session::set_model(m)`, `Session::set_mode(m)`,
  `Session::subscribe() -> events`.
- A session starts `claude` only on its first message (opening an old chat
  just shows its transcript).
- One session is active at a time in the MVP. The API allows several.
- H7's own data lives in `~/.h7/` (overridable with `H7_HOME`):
  `config.toml` (H7 settings), `scripts/` (user Luau), `chats.json`
  (extras per Claude session id: a name, pinned).

## `h7-lua`: scripts

- Scripts in `~/.h7/scripts/*.luau` and `<repo>/.h7/scripts/*.luau`, loaded
  at start and reloaded when saved.
- The API is the core API plus UI hooks:
  - `h7.command(name, description, fn(args, ctx))` adds a `/` command.
  - `h7.on(event, fn)` hears core events (turn ended, approval needed, ...).
  - `ctx.session:send(text)`, `ctx.notify(text)`, `ctx.status(text)` (a
    status-line segment).
- Scripts are the user's own code and are trusted. A sandbox for shared
  scripts comes later.
- A script error shows in the TUI and never crashes H7.

## `h7`: the TUI

Modelled on OpenAI's Codex CLI: inline, minimal and dense.

- **Inline, not full screen.** Finished transcript cells are written into
  the terminal's own scrollback, so mouse-wheel scrolling, selection and
  copy are the terminal's, and long chats cost nothing to draw. Only a
  small viewport at the bottom is live: the streaming cell, the working
  line, an approval or question card, the composer and the footer.
  Opening a chat prints its transcript into scrollback once. A resize
  finds the viewport again from the cursor and repaints it.
- **Transcript look:** user messages after a dim `›`; answers after a `•`,
  in Markdown (bold, code spans, lists, fenced code lightly highlighted),
  written to history line by line as they stream; tool calls as one line
  (`• Ran cargo test`, `• Edited src/foo.rs (+12 -3)`) with a short dim
  `└` preview (first output lines, or the diff in green and red);
  thinking as a dim italic line. Colour is used sparingly.
- **Working line:** `• Working (12s • esc to interrupt)` with a shimmer
  while a turn runs. Esc interrupts.
- **Composer:** `›` prompt, multi-line, grows up to a cap. Enter sends,
  Shift+Enter (or Ctrl+J) makes a new line, Up/Down recall sent messages.
  `/` opens a filtered menu of built-ins, the user's Claude commands and
  skills, and Luau commands.
- **Footer:** key hints, then model, permission mode, context left and
  script segments.
- **Approvals:** an inline card in place of the composer ("Allow
  command?", options; `y` allow, `n` deny, `e` edit input). Questions
  show as an inline picker.
- **Chats:** `Ctrl+R` (and `/resume`) opens an inline, filterable list of
  chats, Claude Code's and H7's alike.
- **Smoothness:** all pending input is read before a frame; frames are
  drawn at most about 60 times a second and only when something changed
  or the working line moves; stream deltas are coalesced per frame.
- **CLI:** `h7` (new chat in this folder), `h7 --resume [id]`,
  `h7 --continue` (the newest chat here).

## Testing

- Tests never run the real `claude`. A fake `claude` (a small test binary)
  replays recorded, sanitized real output: no user names, home paths,
  emails, tokens or account ids.
- `h7-history` is tested against fixture `~/.claude` trees.
- The TUI is tested by rendering to a test backend.
- Manual checks against the real CLI are capped and run in a scratch folder.

## Out of the MVP

Codex, several sessions at once, a background server, agent-to-agent
messaging, dispatch, plugins shared by others (and their sandbox), themes
beyond a light and a dark one.

## Build order

1. Workspace and CI-less local checks; a spike against the real CLI for
   slash commands and `/compact`; recorded fixtures.
2. `h7-claude`: spawn, events, commands, against the fake `claude`.
3. `h7-history`: list chats, load a transcript, find commands and skills.
4. `h7-core`: sessions and the core API.
5. The TUI: transcript, composer, approvals, status line, chat picker.
6. `h7-lua`: scripts, reload on save, `h7.command`, `h7.on`, status
   segments.
7. Daily-use polish from the owner's own use.
