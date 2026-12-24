# approvals

Deny and ask lists on top of H7's own approval rules. It can only narrow:
it can refuse a tool call, or make H7 ask you about one, but it can never
allow one.

```toml
[plugins.approvals]
deny = ["Bash(rm -rf *)", "Write(**/.env)", "Edit(**/.env)"]
ask = ["Bash(git push*)", "WebFetch(*.internal)"]
offer_scopes = ["session"]
```

## Settings

- `deny`: tool calls H7 refuses. Claude is told which pattern matched:
  "matches Bash(rm -rf *)".
- `ask`: tool calls H7 always shows you, even when a rule you kept would
  allow them.
- `offer_scopes`: where "don't ask again" may keep a rule (`session`,
  `folder`, `global`). Unset, H7 offers what it always does; `[]` offers
  nothing.

![Two tool rows it marked, and which pattern matched](assets/gutter.png)

A tool row it turned into Ask or Deny gets a `!` in its gutter: red for
refused, amber for asked. Enter on the row in transcript mode says which
pattern matched.

With nothing set, the plugin registers no narrower, so approvals never wait
for it.

## Patterns

A pattern is `Tool` (every call of that tool) or `Tool(glob)`. The glob is
matched against:

- a command (Bash, PowerShell): the whole command and each part of a
  compound one, split at `;`, `&`, `|` and line breaks;
- a file tool's path (Read, Edit, MultiEdit, Write, NotebookEdit), with
  `\` read as `/`, and in any case on Windows;
- a web fetch's host, in any case.
- a Codex file change (`Patch`): each file it changes, or moves one to,
  as given and as a full path from the thread's folder. It is checked
  against Patch, Edit, MultiEdit and Write patterns, and a change whose
  files are not known is asked about when one of those has a glob.

`*` is any run of characters (in a path, within one folder), `**` any run
across folders, and `?` one character. A compound command is split even
inside quotes, so a list asks or denies more, never less.

Lists are a convenience, not a sandbox: a command can reach the same thing
in ways a glob does not see (a script, a variable, `$(...)`).

If the plugin fails, or takes too long to answer, H7 asks you.
