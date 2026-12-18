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
the problem in one. Do not use `/dispatch` for it either: it files a public
issue.

Include:

- the H7 version (`h7 --version`), your OS, and the Claude Code version
  (`claude --version`);
- what an attacker can do, and from where (another local user, a plugin, a
  folder or repository the user opens, the agent);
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

H7 is a local program. One `h7-server` runs per user and H7 home, and the
`h7` windows are its clients. The server runs the user's own `claude` CLI,
reads Claude Code's chat files, and runs Luau plugins. What follows is what
H7 defends, and how.

### The server is local

- The server listens only on a local pipe: a named pipe on Windows, a Unix
  socket in the H7 home elsewhere. It opens no network port.
- Any program running as the same user can connect, like `h7` itself, and
  can answer approvals and run plugin commands. H7 does not defend against
  code already running as you.

### Sharing chats across H7 homes

H7 locks each chat while its `claude` process runs. Other H7 homes can
still read the chat. They share `~/.h7/locks` even when `H7_HOME` differs.
If you set `H7_LOCK_DIR`, use the same directory for all homes.

On a network home without file locking, you can set `chat_locks = false`
at the top of `config.toml` and restart the server. This disables protection
against concurrent writes. H7 0.2.x servers also take no locks. Use 0.3.0
or later with locking enabled in every home that shares chats.

### H7 holds no credentials

H7 does not talk to model APIs. Claude Code signs in and holds its own
credentials; H7 never reads, stores or forwards them. A plugin that asks a
model runs your own `claude` headless, with no tools and a cost and time
cap per call.

### Approvals

- When Claude asks to run a tool, the answer comes from you, in a window.
  Answer keys do nothing for one second after the card comes into sight, so
  a keystroke meant for the input cannot answer it.
- An approval is answered once: the first answer wins in every window, and
  is matched to its tool call.
- "Don't ask again" lasts for the live session only; H7 does not write it
  to Claude Code's settings.
- A plugin cannot turn approvals off unless you granted it the `bypass`
  permission.

### Plugins run in a sandbox

- Plugins are Luau source run by the server. Each runs in its own
  environment on a read-only shared world, without `load`, `loadstring`,
  `getfenv`, `setfenv` or the standard `require`.
- Plugins have no file, process or network access of their own. What
  reaches outside the sandbox goes through the plugin API, and the parts
  that matter are behind permissions: `model` (ask a model), `run` (run the
  programs the plugin names, without a shell), `agents` (start background
  Claude sessions), `presence` (Discord) and `bypass` (approvals off).
- A plugin declares the permissions it needs in its first lines. H7 asks
  you once per plugin and permission, and keeps your answer under
  `[plugins.allowed]` in `config.toml`, keyed by the plugin's identity and
  where it came from. Approvals are stored in the H7 home, never read from
  a repository.
- Every call into a plugin has a time budget. Code past it is stopped, and
  a plugin that keeps failing or overrunning is turned off until its files
  change. A failing plugin cannot take the server down.

### Folders you open

A folder's own plugins (`.h7/scripts`) load only after you trust the folder;
H7 asks the first time and keeps the answer in `trusted.json` in the H7
home. Cloning or pulling a repository grants nothing by itself.

### The plugin registry

`h7 plugin install` checks each plugin against the content hash in the
registry's index before it installs it, and records what it installed. It
will not replace or remove a plugin whose files you changed, or one it did
not install, without `--force`. The registry is this repository's
`plugin-registry/`, so a plugin reaches it only through a reviewed pull
request.

## Out of scope

- Claude Code's own behaviour: what it does, its sandbox, its MCP servers,
  its hooks and its credential handling. Report those to Anthropic.
- A user approving a harmful action, or choosing a permission mode in which
  Claude Code does not ask (such as `bypassPermissions`). That is the
  user's decision.
- Code already running as the same user (see "The server is local").
- What a plugin does within the API and the permissions you granted it.
  The sandbox limits a plugin, but a plugin is code you chose to run: read
  one before you install it.
- Optional plugins that act on your behalf by design, such as `dispatch`,
  which files issues with your own `gh` and runs an agent in bypass mode in
  a separate worktree. Their scrubbing of secrets is best effort; report a
  leak through the private channel above.
