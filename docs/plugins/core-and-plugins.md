# What is core and what is a plugin

H7 keeps its core small and trusted. Features are plugins built on narrow
core primitives, even when they ship by default.

## The rule

Core is what must be trusted, shared or fast. Something stays in core when
one of these holds:

- **Authority**: the approval gate, the safety floor, consent, trust,
  bypass.
- **Ownership** of a process or a file format: `claude`'s stdin,
  `threads.json`, `chats.json`, `config.toml`, the server lock file.
- **Native capability** a Luau sandbox cannot have, offered as a narrow,
  permissioned verb: OS notifications, reading every Claude Code chat,
  Discord IPC.
- **Hot-path cost**: parsing `claude`'s JSON lines.
- **Protocol semantics** every client relies on.

Everything else is a plugin.

## Where each piece lives

| Piece | Where |
|---|---|
| The `claude` process, stream-json parsing, the hub, thread ids, `threads.json` | core |
| Approval verbs, the pending map, plan-mode exit, typed rule derivation and matching (`rules.rs`) | core: the upper bound |
| Rule storage: session rules (`threads.json`), folder and global rules, home-config allow lists | core |
| Approval **policy**: deny lists, ask lists, offer shaping, secret guards, folder policies | plugins (`approvals` by default) |
| Plugin runtime, budgets, consent, permissions, trust, seeding | core |
| `h7.complete`, `h7.run`, `h7.agents.start` | core |
| Reading Claude Code's chats (`h7-history`), scans and token usage | core |
| Chat extras and per-plugin chat meta | core |
| OS notifications | core capability; plugins decide when |
| Forking a thread (the `--fork-session` launch and identity handling) | core verb; the `/fork` command is a plugin |
| Notifications, usage, groups, worktrees, fan-out | plugins |
| Discord IPC | core capability behind a default-on cargo feature |

## The approval gate guarantee

A request is auto-allowed only if core's typed match (`Rule::allows`) finds
a rule the **user** made: a click on "don't ask again", or an entry in
their home `config.toml` `[approvals] allow`.

It must also hold that:

- every approvals hook that ran returned pass;
- every hook answered in time;
- no approvals hook is lost to faults.

**A plugin can turn any request into Ask or Deny. It can never turn
anything into Allow.**

> **Coming in 0.6.1:** agents cannot call plugin tools yet in 0.6.0 (a plugin can declare and handle them). What follows describes how they pass the gate once they reach agents.

Plugin tools (`mcp__h7__<plugin>_<tool>`) pass through the same gate.
When the user accepts "Allow without asking" for a plugin's read-only
tools at install, H7 writes ordinary user rules into `[approvals] allow`,
tagged with the plugin:

```toml
[approvals]
allow = [{ rule = "mcp__h7__git_status", by = "install:git" }]
```

Approvals hooks still apply to these tools. A tagged rule counts only
while its plugin is installed and still declares the tool
`read_only = true`; a plugin removed from a shell, or updated so the tool
writes, gets none. H7 takes such rules out of the file at start and around
each `/plugin` command (not while a plugin change is part-way), so a later
plugin of the same name starts with none. A plugin removed and installed
again from a shell (`h7 plugin`), with no server start or `/plugin`
command in between, keeps its rules for the tools it still declares
`read_only`. The user's own entries stay. Tools of other MCP servers never
get a rule.

Claude Code's own permission logic (`settings.json`, modes, hooks) runs
before H7 and is never lowered by H7.

What follows from this:

- A hook that errors, overruns its budget or misses the deadline counts as
  Ask.
- While a plugin that registered an approvals hook is turned off because of
  faults, nothing is auto-allowed. Disabling or removing that plugin
  explicitly clears this.
- A plugin may remove the "don't ask again" offer, or limit the scopes it
  offers. It cannot add a scope core did not offer.
- A folder's `.h7/` never adds allows. Folder plugins may only narrow.
