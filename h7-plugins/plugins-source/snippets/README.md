# snippets

Prompt templates with variables. `/s review` sends your review checklist with
the current diff in it, the same way for Claude and Codex.

```
h7 plugin install snippets
```

## What it does

- **`/s <name> [input]`** expands the snippet and sends it to the agent as
  your message.
- **`/s`** alone opens a picker of snippets. A snippet that takes input then
  asks for it.
- Snippet names complete after `/s `, and so do the subcommands.

## Where snippets come from

When two sources have the same name, the first one wins:

1. `<project>/.h7/snippets/<name>.md`: the project's snippets, committed with
   the code and shared with the team. The project is the nearest folder above
   the session's folder that holds `.git`.
2. `<h7 home>/profile/snippets/<name>.md`: yours, travelling with your
   profile (`h7 profile push`).
3. `<h7 home>/snippets/<name>.md`: yours, on this machine.
4. Saved with `/s new <name> <text>`: kept in H7's memory on this machine.

A name is `a-z`, `0-9`, `_` and `-`, at most 32 characters. A file may start
with front matter that gives the picker a description:

```markdown
---
description: Review the working tree
---
Review this diff. Correctness first, then tests, then style.
Reply with findings as `file:line: text`.

{{diff}}
```

## Variables

| Variable | Becomes |
|---|---|
| `{{input}}` | What follows the name: `/s explain the borrow checker`. A snippet with `{{input}}` needs some. |
| `{{diff}}` | `git diff HEAD` in the session's folder (staged and unstaged), cut at 24 KiB. `(no changes)` when clean. |
| `{{branch}}` | The current git branch. |
| `{{file:path}}` | The file's content, relative to the session's folder, cut at 32 KiB. Only files in the project can be read. |
| `{{selection}}` | The clipboard. Not available yet (see "Waiting for"). |

Anything else in `{{…}}` is left as written. An expanded snippet is at most
64 KiB.

## Commands

| Command | What it does |
|---|---|
| `/s <name> [input]` | Send the snippet. |
| `/s` | Pick a snippet. |
| `/s new <name> <text>` | Save a snippet (replaces a saved one with the same name; a file's name is refused). |
| `/s rm <name>` | Remove a saved snippet. Snippet files are deleted by hand. |
| `/s ls` | List the snippets and where each comes from. |
| `/s show <name>` | Show a snippet's template. |

## Permissions

- `fs.read`: `{home}/profile/snippets`, `{home}/snippets` and `{project}`
  (project snippets and `{{file:path}}`). Read only: the plugin never writes
  files.
- `exec = ["git"]`: for `{{diff}}` and `{{branch}}`.
- `memory = ["global"]`: snippets saved with `/s new`.

## Waiting for

- **Input hooks (M10 T14, PR #84).** `@snippet` mentions with
  completion in the input line. The plugin registers the mention as soon as
  the server has `h7.mention`, with no new version needed. Until then,
  completion works on `/s <name>`.
- **The clipboard (`h7.os`, PR #74).** `{{selection}}` will become the
  clipboard text. This needs a `clipboard = "read"` permission, which the
  plugin will ask for only once the API exists.
- **Creating folders.** Plugins can't create folders, so `/s new` keeps
  snippets in memory rather than writing `<h7 home>/snippets/<name>.md`.
  Create that folder yourself to keep snippets as files.
