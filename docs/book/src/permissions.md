# Permissions and modes

Two separate things decide what happens before an agent acts:

1. **The agent's permission mode** decides what the agent asks about. H7
   passes it to the backend.
2. **Approvals** are how H7 delivers those questions to you and your answer
   back to the agent.

Plugin permissions, a third thing, decide what a *plugin* may touch; see
[plugin.toml and permissions](plugins/manifest.md) (coming in v0).

## Choosing a mode

```sh
h7 run --permission-mode plan "outline a fix for the failing test"
h7 run --backend codex --permission-mode read-only "where is the config parsed?"
```

| You want | Claude Code | Codex |
|---|---|---|
| Ask before edits and commands (default) | no flag, or `default` | no flag, `default` or `acceptEdits` |
| Edits without asking | `acceptEdits` | (not distinguished: `on-request`) |
| Read and plan only | `plan` | `read-only` or `plan` |
| Never ask | `bypassPermissions`, `dontAsk` | `full-access` or `bypassPermissions` |

"Never ask" modes do exactly that: no approval appears and the agent acts on
its own. Use them only in a directory and on a machine you are ready to have
changed. With Codex, `full-access` also turns its sandbox off
(`danger-full-access`); see [Backends](backends.md#codex).

In the window, sessions use the backend's default mode today.

> **Coming in v0:** `/mode` in the window switches a session's mode, and the
> redesigned window shows it in the footer; Shift+Tab cycles the modes a
> backend declares.

## Approvals

When the agent asks, the request goes to every client attached to the
session:

- in the window, as the approval bar (`y` allow, `n`/Esc deny, `v` details;
  see [Approvals](window.md#approvals));
- in `run`, `attach` and `send`, as `[approval <id>] <tool> <input as JSON>`,
  answered with `h7 approve <session> <id> [--deny]`.

The rules:

- **The first answer wins.** The server records it as `[approved <id>]` or
  `[denied <id>]`, which every client sees exactly once, passes it to the
  backend, and refuses later answers.
- **The turn waits** until someone answers.
- **Interrupting** the turn, or the session exiting, denies every approval
  still pending.
- **Plugins** can answer approvals too, through `ctx.approve` in a hook, and
  the first answer still wins. A plugin hook on the answer may turn an allow
  into a deny, never a deny into an allow.
- **Plugin tools always ask.** Every call to a tool a plugin adds goes
  through an approval, with kind `plugin`, whatever the mode.

`h7 ls` does not show pending approvals yet.
