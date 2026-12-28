# agents

> Not a default on H7 0.6: the TUI draws the threads list (ctrl+b), the plan (ctrl+t) and the subagent cards itself. This plugin is for H7 0.5.

Every thread on the server, Claude's todo lists, and its subagents.

![The threads list](assets/threads.png)

## The threads list (`ctrl+b`, action `agents.threads`)

Every thread, in any folder and any window: this window's first (▶), then
the ones that need you (waiting on an answer with no window on them, the
oldest wait first), then the rest by last activity, then the dormant ones,
dimmed. Each thread's running and waiting subagents are under it; its
finished ones fold into one `✓ N done` row. A thread on another agent than
Claude Code says which before what it is doing: `Codex CLI · idle`.

- **Enter** on a thread goes to it; on a subagent, opens its transcript
  (Esc there comes back to the list); on `✓ N done`, unfolds the finished
  subagents.
- It opens on the first thread that needs you, so `ctrl+b`, Enter is the
  jump.
- With the **groups** plugin installed, the threads of one group stay
  together under a heading, each group where its first thread would be.

## The plan (`ctrl+t`, action `agents.plan`)

The thread's todos, each subagent under the todo it took (the one in
progress when it started), the others under "other agents". Enter opens an
agent; Esc there comes back.

## Subagent cards

In the chat, each Task/Agent row is a live card while its subagent runs or
waits: its state, elapsed time, current action, tools, tokens and a todos
meter. Once it ends, the card folds to one line with its result. Enter on
the card in transcript mode, or a click, opens the subagent's transcript.

Both keys can be changed in `config.toml` under `[keys]`.
