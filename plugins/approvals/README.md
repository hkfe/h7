# approvals

Deny and ask lists on top of H7's own approval rules. It can only narrow:
it can refuse a tool call, or make H7 ask you about one, but it can never
allow one.

In `/plugins`, or `<home>/plugins/approvals/settings.toml`:

```toml
deny = ["Bash(rm -rf *)", "Write(**/.env)", "Edit(**/.env)"]
ask = ["Bash(git push*)", "WebFetch(*.internal)"]
```

## Settings

- `deny`: tool calls H7 refuses. Claude is told which pattern matched:
  "matches Bash(rm -rf *)".
- `ask`: tool calls H7 always shows you, even when a rule you kept would
  allow them.

Each entry becomes one rule of H7's Approvals service, which H7's gate
applies in every thread before the rules you kept. Change a list and the
rules follow at once. The plugin touches only the rules it added; an
entry that is neither `Tool` nor `Tool(glob)` is skipped and named in its
log.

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

The rules stay while the plugin is stopped: H7's gate, not the plugin, applies them.
