# Playground scenarios

`h7 plugin play` (spec 13.3) runs a plugin against one of these instead of
the real `claude`. Each folder is one scenario. Its files are copied into
the playground's chat folder, where `fake-claude` reads them:

- `fake-claude.jsonl`: the lines it replays (copied from
  `server/backends/claude/tests/fixtures`, which records the real CLI);
- `fake-claude.chaos.json` (optional): how it replays them (see
  `src/main.rs`), such as a delay between lines;
- `about.txt`: one line, shown by `h7 plugin play --list`.

| Scenario | From | What it shows |
|---|---|---|
| `tools` (the default) | `tool.jsonl` | a turn with a `Read` call and its result |
| `subagents` | `subagents.jsonl` | a subagent batch |
| `approval` | `approval_allow.jsonl` | a tool that asks for approval |
| `long` | `text.jsonl` | a long turn: 1.5 seconds between lines |

To add one, make a folder with these files. A recording from a newer CLI
goes to the fixtures first, then here.
