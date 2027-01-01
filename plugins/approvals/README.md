# approvals

Deny and ask lists on top of H7's own approval rules, and one rule a list
cannot say: no `git push` while the tests fail. It can only narrow: it can
refuse a tool call, or make H7 ask you about one, but it can never allow
one.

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
- `deny_push_after_failed_tests` (off by default): refuses a `git push`
  while the last test run in the same thread failed. See below.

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

## No push while the tests fail

With `deny_push_after_failed_tests` on, the plugin watches each thread's
tool calls. A `run` call whose command starts with a test runner
(`cargo test`, `npm test`, `pnpm test`, `bun test`, `pytest`, `go test`,
`make test`, `dotnet test` and the like) is a test run; it failed when the
command failed (a non-zero exit). While a thread's last test run failed, a
`run` call with a part that starts `git push` is denied, and the agent is
told which test run failed. The next passing test run lifts it.

A test run you declined (you said no when H7 asked, or the ask was
cancelled) never ran, so it does not count. A failed test run that is the
last tool result before you stop the turn is forgotten too, as the stop
may have cut it short; this also forgets a real failure you stopped right
after.

Only a part that starts with the words `git push` counts.
`git -C dir push`, `/usr/bin/git push` and `git.exe push` are not seen,
nor is a push from a script or an alias.

The command is read as the gate reads it, the same on every backend: a
shell wrapper such as `bash -lc '...'`, `bash -l -c '...'` or
`"C:/Program Files/PowerShell/7/pwsh.exe" -Command '...'` is unwrapped and
each part of a compound command counts. It holds only for test runs the
plugin saw: runs from before it started, or in another terminal, are not
known.

This rule is a `tool.check` handler, so the plugin needs H7's "check tool
calls" permission. `approvals` comes with H7, so H7 asks for it the first
time the plugin runs, or the first time after this update. Off, the
handler passes every call.
