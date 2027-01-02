---
title: Troubleshooting
order: 9
description: When H7 does not start, a window waits, a plugin fails, or you want to report a bug.
---

## Error codes

Every error H7 reports has a code, such as `h7/backend_limited`. `h7 explain h7/backend_limited` says what a code means, who can fix it and what to do next; a bare name, as in `h7 explain busy`, works too. A plugin's codes start with its name instead (`git/no_repo`), and `h7 explain` reads them from the installed plugin. [Error codes](../errors.md) lists every code H7 has, and [Debugging](debugging.md#a-code-you-do-not-know) says more.

A command that fails exits with the status of its code's class: 2 for a request that was wrong, 6 for a network failure, 1 for a bug in H7, 130 when you stopped it with Ctrl+C. [Error codes](../errors.md#classes) has the full table.

## The server

- `h7 stop` stops the server. Open windows then wait for a new one (an upgraded server, say) and reconnect once one runs.
- The server's log is `~/.h7/logs/server.log` (`logs/server.log` in `H7_HOME`). [Debugging](debugging.md) says how to read it, and what else to run when something goes wrong.
- Each H7 home has its own server: if two H7s seem to disagree, check `H7_HOME`.

## Claude

H7 runs the `claude` that `program` under `[backends.claude]` in `config.toml` names, else the one the top-level `claude = ...` names, else `claude` from your `PATH`. `[backends.claude]` is read again each time a chat opens; the top-level `claude` only when the server starts. If chats fail to start, run `claude` on its own first and check it is signed in.

- **"claude is not on the PATH this thread runs with".** Install Claude Code (`npm install -g @anthropic-ai/claude-code`) and check that `claude --version` answers in a new terminal. The server keeps the `PATH` of the shell that started it, so if you installed Claude Code after that, run `h7 stop`, then `h7` again from a new terminal.
- **"claude 2.1.300 is older than 2.1.346, the oldest H7 supports".** Update it with `claude update`, or `npm install -g @anthropic-ai/claude-code@latest`. No restart is needed: the next chat checks again.
- **"The provider refused the login" (`h7/backend_login_refused`).** Claude Code is not signed in, or its login ended. Run `claude` in a terminal on the computer H7 runs on and sign in, or run `h7 account login claude main`, which opens the same sign-in. Then send the message again.

In a folder you have not trusted, Claude runs with only your user settings and no MCP servers. Trust the folder when H7 asks, and its own settings and `.mcp.json` apply.

With more than one account, see [When something is wrong](accounts.md#when-something-is-wrong).

## Codex

Codex is experimental and off until `[backends.codex] enabled = true` is set. New threads use it if `default_backend = "codex"` is set too; `/backend codex` changes the thread you are in to it. Each problem below also leaves a line in `~/.h7/logs/server.log`.

- **New threads open on Claude Code with a warning about `default_backend`.** `default_backend` names a backend H7 cannot use: a typo, a backend that is not enabled, a value that is not a string, or a `[backends.codex]` table with a key it does not take (only `enabled` and `program`). The warning, and `server.log`, say which.
- **"codex is not on the PATH this thread runs with".** H7 did not find the CLI. Run `codex --version` in a new terminal. Leave `program` out to search the `PATH`, or give a full path; a bare `program = "codex"` is run as written, which on Windows misses npm's `codex.cmd`. The server keeps the `PATH` of the shell that started it: after a new install, run `h7 stop`, then `h7` from a new terminal. A server started as a service (systemd, Docker) has its own `PATH`.
- **"codex 0.177.4 is older than 0.178.0, the oldest H7 supports".** H7 needs Codex CLI 0.178.0 or newer. Update it with `npm install -g @openai/codex@latest`; the next chat checks again. Until then `/backend` shows Codex as off, with this reason.
- **"To start Codex, trust the folder first."** H7 asks whether to trust the folder when you send a message there: choose "Trust this folder", then send the message again. Codex also keeps its own trust list in `~/.codex/config.toml`, and both apply.
- **Turns fail at once or ask you to sign in** (`h7/backend_login_refused`). Run `codex login` (or `h7 account login codex main`), then `codex` on its own in that folder.
- **"Always" is not offered for a Codex approval, or offers no "everywhere".** A Codex file change can be remembered only for this thread or its folder, and not at all when it touches `.git`, `.claude` or `.h7`. A permissions escalation is asked each time. A whole-tool rule saved by an earlier build is dropped.
- **A mode is refused.** Codex has no `auto` mode; use `default`, `acceptEdits`, `plan` or `bypassPermissions`.
- **"ending session: expected sandbox".** Codex started with a wider sandbox than the thread's mode allows, so H7 ended the thread before sending anything. A policy your organisation sets for Codex can cause this in `default` and `plan`; `acceptEdits` may work.
- **"Codex threads cannot be forked yet".** Forking is Claude-only for now, and a thread that changed its agent with `/backend` cannot be forked either.

To go back to Claude, remove `default_backend` or set it to `"claude"`. Existing Codex threads keep their backend; `/backend claude` changes one to Claude.

## Plugins

A plugin error shows in the chat and never stops H7. `/plugin log <name>` shows the plugin's own log, and [Debugging](debugging.md#a-plugin-does-nothing-or-stopped) has more. To turn a plugin off, list it under `[plugins] disabled` in `config.toml`. `h7 plugin reset-defaults` brings back the default plugins.

## Updates

`h7 update` refuses a clone with uncommitted changes or unpushed commits, and changes nothing: commit or move them, then update again. `h7 update --rollback` goes back to the previous version.

`<version> failed its self-test (...). Nothing was switched` means the new version did not start: H7 stays on the version it had, which keeps working. The reason is in the parentheses. Run `h7 update` again later (a fixed build may follow), or report it with that message. `another h7 update in <home> did not finish` means another update held the H7 home for 5 minutes: let it finish, then try again.

## Reporting a problem

`/version` shows H7's version, the system and the chat's state: include it. `h7 bug` writes a scrubbed report to a file you can read first ([Debugging](debugging.md#reporting-a-bug)). `h7 plugin install dispatch`, then `/dispatch <what went wrong>`, writes an issue from your report and scrubbed debug details, asks once, and files it on `hkfe/h7` with your own `gh`. Or open an issue on [GitHub](https://github.com/hkfe/h7/issues).
