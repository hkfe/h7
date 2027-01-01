# approvals

Deny and ask lists on top of H7's own approval rules. It can only narrow:
it can refuse a tool call, or make H7 ask you about one, but it can never
allow one.

In `/plugins`, or `<home>/plugins/approvals/settings.toml`:

```toml
deny = ["run(rm -rf *)", "edit(**/.env)", "create(**/.env)"]
ask = ["run(git push*)", "web(*.internal)"]
```

## Settings

- `deny`: tool calls H7 refuses. The agent is told which pattern matched:
  "matches run(rm -rf *)".
- `ask`: tool calls H7 always shows you, even when a rule you kept would
  allow them.

Each entry becomes one rule of H7's Approvals service, which H7's gate
applies in every thread before the rules you kept. Change a list and the
rules follow at once. The plugin touches only the rules it added; an
entry that is neither `kind` nor `kind(glob)` is skipped and named in its
log.

## Patterns

A pattern is `kind` (every call of that kind) or `kind(glob)`. The kind is
what the call does, the same on every backend, so a rule still holds after
a thread moves from Claude to Codex:

- `run`: a command. The glob is matched against the whole command and
  each part of a compound one, split at `;`, `&`, `|` and line breaks.
- `edit`, `create`, `look`: a call that changes, writes or reads files.
  The glob is matched against each file it names, with `\` read as `/`,
  and in any case on Windows, as given and as a full path from the
  thread's folder. A Codex file change is both an `edit` and a `create`;
  one whose files are not known is asked about when the rule has a glob.
- `web`: the glob is matched against a web fetch's host, in any case.
- `agent`, `plan`, `mcp`, `other`: every call of that kind.
- `github.create_issue`, `github.*`: a plugin's tools.

Lists written for H7 0.5 keep working: `Bash(x)` and `PowerShell(x)` read
as `run(x)`, `Write(x)`, `Edit(x)` and `MultiEdit(x)` as `edit(x)` plus
`create(x)`, and `Read(x)` as `look(x)`. Any other tool name matches only
the tool one backend gives that name, and H7 shows a notice once.

`*` is any run of characters (in a path, within one folder), `**` any run
across folders, and `?` one character. A compound command is split even
inside quotes, so a list asks or denies more, never less.

Lists are a convenience, not a sandbox: a command can reach the same thing
in ways a glob does not see (a script, a variable, `$(...)`).

The rules stay while the plugin is stopped: H7's gate, not the plugin, applies them.
