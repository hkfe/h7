# Permissions and modes

Two separate things decide what happens before an agent acts:

1. **The agent's permission mode** decides what the agent asks about. H7
   passes it to the backend.
2. **Approvals** are how H7 delivers those questions to you and your answer
   back to the agent.

Plugin permissions, a third thing, decide what a *plugin* may touch; see
[plugin.toml and permissions](plugins/manifest.md). Plugins can only put a session in a mode that asks; see
[What no grant allows](plugins/manifest.md#what-no-grant-allows).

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

## Switching mode in a running session

In the window, `/permissions` lists the modes the session's backend offers
and `/permissions <name>` switches to one (Shift+Tab steps through them,
skipping bypass), without restarting the session. With Claude
Code the modes are `default`, `acceptEdits`, `plan`, `auto` and
`bypassPermissions`; with Codex `default`, `read-only` and `full-access`.
See [Backends](backends.md#switching-model-and-mode).

Only you can choose a mode that does not ask. A plugin's `ctx.set_mode`, or a
session a plugin creates, is limited to modes in which the agent asks before
it edits a file or runs a command (Claude Code `default` or `plan`; Codex
`read-only` or `plan`), unless you list the mode in that plugin's
`allow_modes` (see [Configuration](configuration.md#granting-a-plugin-a-mode-that-never-asks)).
With Codex, `default` does not ask, so a plugin cannot choose it either.
Claude Code's `auto` lets the CLI decide when to ask, so it counts as a mode
that does not ask.

A message from a plugin or another session into a session you put in such a
mode is never refused: it may be **held** for your approval instead. See
[Messages into sessions that do not ask](tunnel.md#messages-into-sessions-that-do-not-ask).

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
- **AgentTunnel tools ask** (kind `tunnel`) unless you set `[tunnel]
  auto_approve`; no plugin hook can allow them. See
  [AgentTunnel](tunnel.md#approvals).

`h7 ls` does not show pending approvals yet.
