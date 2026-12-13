# Security model

This page summarises what H7 protects and what it does not. The project's
security policy (`SECURITY.md`) is the reference.

## Reporting a vulnerability

Report privately through GitHub private vulnerability reporting on the
repository (**Security, Advisories, Report a vulnerability**). Do not open a
public issue or pull request about it. Include the H7 version
(`h7 --version`), your OS and backend, what an attacker can do and from
where, and steps to reproduce. Leave secrets and private paths out of logs
you attach.

H7 is pre-1.0: only the latest released 0.x minor version gets security
fixes, shipped as a new patch release.

## What H7 is

H7 runs agent CLIs as you, on your machine. An agent that is allowed to run
commands can do anything you can. H7's job is to make sure **you** decide
what it is allowed to do, and that nothing else can decide for you.

## Who can reach the server

- **Only your user.** On Unix the H7 home is `0700` and the socket `0600`. On
  Windows the named pipe is created owned by your user, with an access list
  that names nobody else, and a client checks that the pipe it reached is
  owned by its own user before it sends anything.
- **Any program running as you is a client.** A program that can reach the
  socket or pipe can do what `h7` can, including answering approvals and
  running plugin commands. H7 does not defend against software already
  running under your account.
- There is no network listener.

## Approvals

- In the default modes, agents ask before editing files or running commands,
  and the turn waits for an answer.
- The window's approval bar ignores Enter and has a one-second guard after
  typing, so a keystroke meant for the input cannot approve.
- The first answer wins; interrupting or closing a session denies everything
  pending.
- Every plugin tool call needs an approval, in every mode. With Codex, H7
  asks itself, because Codex runs MCP tools outside its sandbox.
- "Never ask" modes (`bypassPermissions`, `dontAsk`, `full-access`) turn all
  of this off for that session. See [Permissions and modes](permissions.md).

## Terminal output

Text from agents is shown as text: on a terminal, `run`, `attach` and `send`
escape control characters, and the window strips them, so an agent cannot
send escape sequences (a title change, a clipboard write) to your terminal.

## Plugins

- H7 ships and installs no plugins. Every plugin is one you put there.
- Each plugin has its own thread and Luau state, with memory and time limits;
  no native code, no bytecode, no `loadstring`, and `require` cannot leave
  the plugin's directory.
- No file or process access without a grant: a plugin that needs files,
  programs, other sessions or the memory store lists them in `plugin.toml`
  and does not run until you approve exactly that list, on this machine. Any
  change to the list asks again. Approvals live in `<home>/plugins.json` and
  are never read from a repository. HTTP goes only to the hosts listed in
  `net`, and the server makes the request.
- No plugin can pick a permission mode that does not ask unless you list it
  in that plugin's `allow_modes`, and no grant lets messages between
  sessions go past 4 hops. A message into a session that does not ask is
  held for your approval unless you can be taken to have accepted it.
- No plugin hook can allow an AgentTunnel tool call or a held message.
- Plugin panels and transcript items always carry the plugin's name, so
  they cannot pass for H7's own screens or for your or the agent's text. An
  overlay can always be closed with Esc or Ctrl+C.
- A plugin hook can turn an allow into a deny, never a deny into an allow,
  and cannot drop approval requests.
- The plugin sandbox protects the server from a buggy plugin. It is not a
  boundary against a plugin written to harm you: it runs inside your server,
  so read a plugin before you install it.
- Any plugin can answer approvals through a hook, with no grant: plugins
  are trusted code. See [plugin.toml and permissions](plugins/manifest.md).

## H7 holds no API keys

H7 does not talk to model APIs. The agent CLIs sign in and hold their own
credentials; H7 never reads, stores or forwards them.

## The agent CLIs

H7 does not sandbox the agents itself. Codex's sandbox modes apply to Codex
sessions; Claude Code's permission modes apply to Claude sessions. Your own
configuration of each CLI (for example the MCP servers it lists) applies too,
and tools of those MCP servers are not confined by H7.

## Release integrity

Release archives are published with a `SHA256SUMS` file. Verify the archive
before you install it; see [Install](install.md#verify-and-install).

## Out of scope

- What Claude Code or Codex do themselves: their sandboxes, their MCP servers
  and their credential handling. Report those to their vendors.
- An action you approved, and sessions in a "never ask" mode you chose.
- Code already running as your user.
- What a plugin you installed does within what it is allowed to do.
