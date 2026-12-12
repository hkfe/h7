# plugin.toml and permissions

> **Coming in v0.** Today's plugins have no file, process or network access,
> so there is nothing to grant and no `plugin.toml`. This page describes the
> planned design that arrives with the first APIs that need permissions.

## The manifest

A `plugin.toml` next to `init.luau` lists everything the plugin may use.
Anything not listed is refused: a call outside the grant raises a
`permission_denied` error.

```toml
# <home>/plugins/changelog/plugin.toml
description = "Keeps CHANGELOG.md in step with finished turns"

[permissions]
fs_read = ["{project}"]                  # read files under the session's project
fs_write = ["{project}/CHANGELOG.md"]    # write this one file
exec = ["git"]                           # run git, and nothing else
sessions = "read"                        # see sessions: "read" or "drive"
memory = ["project"]                     # memory scopes: global, project, session
network = false                          # reserved; plugins have no network access
```

| Key | Grants |
|---|---|
| `fs_read`, `fs_write` | `h7.fs.*` within these paths. |
| `exec` | `h7.exec` for these programs only. |
| `sessions` | `read`: list, inspect and read history. `drive`: also create, send to, interrupt and close sessions, and relay messages between them. |
| `memory` | `h7.memory.*` in these scopes. |
| `network` | Reserved; always `false`. |

## Approval

- The user approves a plugin's permissions on first load (or install). Until
  then the plugin is `needs_approval` and does not run.
- `h7 plugin approve <name>` shows what the plugin asks for, as plain lines
  such as `run git` or `read files in {project}`, and records the answer.
- Any change to the list asks again.
- Approvals are stored per machine in `plugins.json` and are never copied by
  a [profile](../profiles.md): every machine approves for itself.
- A plugin without a `plugin.toml` keeps working with no grants.

## Limits no grant can lift

- Cross-session messages stop after 4 hops (loop protection).
- Programs a plugin runs are killed, with their whole process tree, on
  timeout or when the plugin stops; their output is capped.
- No native code and no bytecode, ever.
