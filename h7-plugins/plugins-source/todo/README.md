# todo

The agent's plan as a live sidebar list that updates as it works. It behaves
the same for Claude and Codex, and you can add your own items to it.

```
h7 plugin install todo
```

## What it does

- **A tool for the agent.** `todo_write { items: [{ text, status }] }`
  replaces the session's list, with each status `pending`, `in_progress` or
  `done`. `todo_read` reads it back. Both behave the same with every backend.
- **A panel.** While the list has items, a sidebar panel shows it for that
  session: `✓` done, `▸` in progress, `○` pending, with `Todo 2/5` in the
  title. Press Enter on an item to mark it done, in progress or pending, or
  to remove it. The plugin's status segment is `todo 2/5`.
- **Mirrors what the agents already do.** Claude's own `TodoWrite` list and
  Codex's plan updates (`turn/plan/updated`) also fill the panel, so it works
  before the agent ever calls `todo_write`. The `mirror` setting turns this
  off.
- **Your items.** `/todo add <text>` puts an item on the list and tells the
  agent with your next message. When the agent rewrites the list it keeps
  your items until they're done, and the plugin keeps any it leaves out.

## Commands

| Command | What it does |
|---|---|
| `/todo` | Print the list, and show or hide its panel. |
| `/todo add <text>` | Add your own item. The agent hears about it with your next message. |
| `/todo done <n>`, `/todo undo <n>` | Mark item `n` done, or pending again. |
| `/todo rm <n>` | Remove item `n`. |
| `/todo clear` | Remove the done items. |

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `mirror` | `true` | Also show Claude's `TodoWrite` list and Codex's plan. |
| `panel` | `true` | Show the list in a sidebar panel while it has items. |

## Permissions

- `memory = ["session"]`: each session's list. It lasts as long as the
  session and survives plugin reloads.

Nothing else: no files, no programs, no network.

## Limits

50 items, 300 bytes each. Panels for the 4 most recently updated sessions at
once.

## Waiting for

- **A normalised plan event (GAP-11).** Until H7 has one, the mirror reads
  Claude's `TodoWrite` input and Codex's raw `turn/plan/updated` itself. The
  `todo_write` tool doesn't depend on either.
