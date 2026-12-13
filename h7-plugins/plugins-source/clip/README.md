# clip

`/copy` puts the agent's last answer, one of its code blocks or the last tool
output on your clipboard, the same for Claude and Codex. No selecting text
across wrapped lines and borders in the terminal.

```
h7 registry update
h7 plugin install clip
```

## Commands

| Command | What it does |
|---|---|
| `/copy` | Copy the last answer: everything the agent wrote since your last message, as Markdown. |
| `/copy code` | Copy the code block of the last answer; with several, a picker shows each one's first line, language and size. |
| `/copy code <n>` | Copy the n-th code block. |
| `/copy tool` | Copy the last tool output (a command's output, a file read, ...). |

Code blocks are the fenced ones (` ``` ` or `~~~`), copied without their
fences. A notice says what was copied and how big it was.

The copy goes to the window you used last when it can take it; otherwise the
machine running the h7 server takes it, if it has a desktop (not over SSH or
headless). h7 allows a plugin 30 clipboard writes a minute and 1 MiB of text.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `key` | `""` | A key for `/copy`, e.g. `ctrl+y`. Read when the plugin loads: `h7 plugin reload clip` after changing it. |

`h7 config set plugins.clip.key ctrl+y`

## Permissions

| Permission | Why |
|---|---|
| `clipboard = "write"` | Copies. It never reads your clipboard. |
| `sessions = "read"` | Reads the session's recent events to find the last answer. |

## Tests

`h7 plugin test h7-plugins/plugins-source/clip`. The test server has no
window that can take the clipboard, so the tests check that each form finds
what it should (the answer, the n-th block, the tool output) up to the
clipboard step, and the messages when there is nothing to copy.

## Waiting for

- `/copy diff`: the design lists it; it waits for a diff the session records
  as such (today an edit is a backend-specific tool input).
