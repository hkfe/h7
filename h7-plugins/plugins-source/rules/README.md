# rules

One set of instructions for a project, given to every session whichever agent
runs it. Claude Code reads `CLAUDE.md` and Codex reads `AGENTS.md`. With this
plugin, a project's rules reach both, and so do your own rules for every
project.

```
h7 plugin install rules
```

## What it does

- **Gathers the rules** of the session's project. The project is the nearest
  folder above the session's folder that holds `.git`. Rules come from, in
  this order:
  1. `<project>/.h7/rules.md`: the project's rules, committed with the code.
  2. Rules added with `/rules add`: yours for this project, kept on this
     machine.
  3. `<h7 home>/profile/rules.md` (or `<h7 home>/rules.md` without a
     profile): your rules for every project.
  4. With `bridge` on: the other backend's instruction file. Codex sessions
     get the project's `CLAUDE.md`, and Claude sessions get its `AGENTS.md`.
     Each backend already reads its own file, so it isn't sent twice.
- **Gives them to every session** with its first message, as one block
  recorded as a `context` line, marked as coming from the rules plugin.
- **Follows changes.** If the rules change (you edit `.h7/rules.md`, or add
  or remove a rule), each session gets the new rules with its next message,
  marked as replacing the old ones. If every rule is removed, sessions are
  told to forget them.

## Commands

| Command | What it does |
|---|---|
| `/rules` | Show this project's rules, where each comes from. |
| `/rules add <text>` | Add a rule for this project ("never edit generated files under `gen/`"). |
| `/rules rm <n>` | Remove added rule `n` (the number `/rules` shows). |
| `/rules send` | Attach the rules to your next message again. |

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `bridge` | `true` | Give Codex sessions `CLAUDE.md` and Claude sessions `AGENTS.md`. |
| `budget` | `12288` | The most bytes of rules attached to one message. Past it, the rest is cut, with a note. |
| `follow` | `true` | Give running sessions the new rules when they change. Off: rules go with first messages only. |

## Permissions

- `fs.read`: `{project}` (for `.h7/rules.md`, `CLAUDE.md` and `AGENTS.md`),
  `{home}/rules.md` and `{home}/profile/rules.md`. Read only.
- `sessions = "read"`: each session's folder and backend, to find its
  project and know which instruction file it reads by itself. Read only: the
  plugin never starts or steers a session.
- `memory = ["project", "session"]`: added rules (project). Which rules each
  session was given (session), so changes are sent once.

## Limits

100 added rules per project, 1000 bytes each.

## Not included

- **Approval rules.** The design's `rules` plugin also answers approvals from
  per-project allow and deny lists (`/allow shell "cargo test*"`). That needs
  a deny reason in `ctx.approve` (GAP-10). It is left for a later version,
  or a plugin of its own.
- **Rules as soon as a session starts (GAP-5).** Rules go with the first
  message, which makes no difference to the agent.
