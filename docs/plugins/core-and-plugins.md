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
- **Native capability** a Luau sandbox cannot have, offered as a service the
  plugin has to declare: OS notifications, reading the chats stored on the
  computer, the connection to Discord.
- **Hot-path cost**: parsing `claude`'s JSON lines.
- **Protocol semantics** every client relies on.

Everything else is a plugin.

## Where each piece lives

| Piece | Where |
|---|---|
| The `claude` process, stream-json parsing, the hub, thread ids, `threads.json` | core |
| Approval verbs, the pending map, plan-mode exit, typed rule derivation and matching (`rules.rs`) | core: the upper bound |
| Rule storage: session rules (`threads.json`), folder and global rules, home-config allow lists | core |
| Approval **policy**: deny lists, ask lists, which offers show | plugins (`approvals` by default) |
| The plugin runtime, budgets, consent, and installing the default plugins | core |
| Asking a model, running a program, starting a background thread | core, as the services Model, Exec and Agents |
| Reading Claude Code's chats (`h7-history`), scans and token usage | core, as the service History |
| What a plugin keeps per thread | core, as the service Storage |
| OS notifications | core, as the service Notify; plugins decide when |
| Forking a thread (the `--fork-session` launch and identity handling) | core verb; the `/fork` command is a plugin |
| When to notify, usage, groups, worktrees | plugins |
| The connection to Discord | core, as the service Presence; the `discord` plugin decides what it shows |

## The approval gate guarantee

A request is auto-allowed only if core's typed match (`Rule::allows`) finds
a rule the **user** made: a click on "don't ask again", or an entry in
their home `config.toml` `[approvals] allow`.

It must also hold that:

- every narrower that ran passed the request on: a narrower is a function
  a plugin gives `Approvals:Narrow`;
- every narrower answered in time;
- no narrower is lost to faults.

**A plugin can turn any request into Ask or Deny. It can never turn
anything into Allow.**

Plugin tools (`mcp__h7__<plugin>_<tool>`) pass through the same gate. In the
nightly builds; not in 0.5.0, which has no plugin tools.

When the user accepts "Allow without asking" for a plugin's read-only
tools at install, H7 writes ordinary user rules into `[approvals] allow`,
tagged with the plugin:

```toml
[approvals]
allow = [{ rule = "mcp__h7__git_status", by = "install:git" }]
```

Narrowers still apply to these tools. A tagged rule counts only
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

- A narrower that errors, overruns its budget or misses the deadline of
  250 ms counts as Ask.
- While a plugin that registered a narrower is turned off because of
  faults, nothing is auto-allowed. Disabling or removing that plugin
  explicitly clears this.
- A plugin may remove the "don't ask again" offer, or limit the scopes it
  offers. It cannot add a scope core did not offer.
- A folder's `.h7/` never adds allows, and holds no plugins of its own.
