# Security policy

## Supported versions

H7 is pre-1.0. Only the latest released 0.x minor version (its newest patch
release) gets security fixes. Fixes ship as a new patch release from
`master`; older minors are not patched. Upgrade to the latest release before
you report, if you can.

## Reporting a vulnerability

Report privately through GitHub: on the repository, open **Security →
Advisories → Report a vulnerability** (GitHub private vulnerability
reporting). Do not open a public issue or pull request, and do not mention
the problem in one.

Include:

- the H7 version (`h7 --version`), OS and backend (`claude` or `codex`, with
  its version);
- what an attacker can do, and from where (another local user, a plugin, the
  agent, a repository the user opens);
- steps to reproduce, or a proof of concept;
- anything you know about a fix.

Leave out secrets, API keys and private paths from logs and transcripts you
attach.

## What to expect

- An acknowledgement within 7 days.
- A first assessment (accepted, needs more information, or out of scope)
  within 14 days.
- For an accepted report: a fix in a patch release as soon as one is ready,
  and a published GitHub Security Advisory crediting you unless you ask not
  to be named. We agree the disclosure date with you; please give us a
  reasonable time to ship the fix before you publish details.

H7 is a small project. These are targets, not guarantees.

## Threat model

H7 is a local program. One server runs per user and machine; `h7` commands
and the UI are clients of it. It drives agent CLIs (Claude Code, Codex) and
runs Luau plugins the user installs. What follows is what H7 defends, and how.

### The server's pipe or socket is owner-only

- On Unix the H7 home is `0700` and the socket `0600`.
- On Windows the named pipe is created owned by the server's user, with an
  access list naming nobody else, and a client checks that the pipe it
  reached is owned by its own user before it sends anything.

Another user on the machine cannot connect. Any program running as the same
user can: it is a client like `h7` itself, and can answer approvals and run
plugin commands. H7 does not defend against code already running as you.

### Plugins run in a sandbox

- One thread and one Luau state per plugin. Plugin code is Luau source only:
  no native modules, and no precompiled bytecode (Luau does not verify
  bytecode, so binary chunks are refused).
- No plugin-made coroutines. `require` resolves inside the plugin's own
  directory only.
- No file, process or network access unless granted. The current API has
  none of these at all; when the APIs that need them arrive, each plugin
  declares what it needs in `plugin.toml` and gets only that.
- A memory limit per plugin (64 MiB of Luau heap by default) and a time
  budget per call (100 ms per hook, 10 s per command, 60 s per tool). The
  server never waits for a plugin longer than its budget.
- A hook that raises or overruns passes the event on unchanged and counts a
  fault; after 5 faults the plugin is stopped until `h7 plugin reload`. A
  host panic stops the plugin for good. A failing plugin cannot take the
  server down.
- `H7_DISABLE_PLUGINS=1` starts a server with no plugin loaded.

H7 ships no plugins and installs none. A plugin is code the user chose to
run.

### Plugin permissions are approved per machine

Plugin grants (`plugin.toml`, planned for M5) are approved by the user on
the machine where the plugin runs, at install or first load; a change to
the list asks again. Approvals are stored in the H7 home, never read from a
repository: cloning or pulling a repository that contains plugin files or
approval records grants nothing.

### Approval rules

- In the UI only `y` approves. Enter never approves, and `y`, `n`, Esc and
  `v` do nothing until one second has passed without typing since the
  request appeared, so a keystroke meant for the input cannot answer it.
- The first answer wins; later answers are refused.
- Plugins can deny, never allow over a deny: a hook on `approval_resolved`
  may turn an allow into a deny, never a deny into an allow, and cannot drop
  an approval request or an answer.
- Interrupt always wins: interrupting a turn, closing a session or stopping
  the server denies every pending approval. Interrupt, close and shutdown
  never pass through plugins.
- Every plugin tool call needs an approval. For Codex sessions H7 asks
  itself, in every permission mode, because Codex runs MCP tools outside its
  sandbox.
- A plugin tool runs only for a session's own agent: a bridge that names no
  session is refused.
- Each session's bridge gets a per-session token (32 random bytes from the
  OS, kept only in memory, never logged or written to disk, revoked when the
  session ends). The server takes a tool call's session from that token
  alone and refuses a call that claims a session without a live token.

### H7 holds no API keys

H7 does not talk to model APIs. The agent CLIs sign in and hold their own
credentials; H7 never reads, stores or forwards them.

### Plugin sources are pinned

When H7 installs plugins from a registry (planned), each entry is pinned to
a commit and checked against a recorded checksum before it is loaded; a
mismatch refuses the install. Until then, plugins are files the user places
in `<home>/plugins/` by hand.

### Terminal output

`run`, `attach` and `send` escape control characters in agent text when
writing to a terminal, so an agent cannot send terminal escape sequences.

## Out of scope

- The agent CLIs' own behaviour: what Claude Code or Codex does, their
  sandboxes, their MCP servers and their credential handling. Report those to
  their vendors.
- A user approving a harmful action. An approval is the user's decision.
- `bypassPermissions`, `dontAsk` or `full-access` permission modes chosen by
  the user: in those modes the agent CLI does not ask, by design.
- Code already running as the same user (see the pipe and socket section).
- Plugins the user installs: the sandbox limits what they can do, but what a
  plugin does within its grants is the user's choice.
