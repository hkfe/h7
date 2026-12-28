---
title: Troubleshooting
order: 7
description: When H7 does not start, a window waits, a plugin fails, or you want to report a bug.
---

## The server

- **"h7-server stopped before it listened".** The server could not start. The message ends with the reason, often a mistake in `~/.h7/config.toml`: fix it and run `h7` again.
- **"h7-server stopped, waiting for it to start again".** Someone ran `h7 stop`, or an update did. The window reconnects if you run `h7` in another terminal within 5 minutes; after that it closes. Your chats are kept.
- **"reconnecting to h7-server".** The connection dropped. The window starts the server again by itself, and closes if that fails for 10 seconds.
- The server's log is `~/.h7/server.log`.
- Each H7 home has its own server: if two H7s seem to disagree, check `H7_HOME`.

## Claude

H7 runs the `claude` that `program` under `[backends.claude]` in `config.toml` names, else the one the top-level `claude = ...` names, else `claude` from the `PATH` of the shell that opened the chat. If chats fail to start, run `claude` on its own first and check it is signed in.

"claude is not on this thread's PATH" means that shell could not find it. `/info` shows the thread's `PATH`. Close the thread, and open its chat again from a terminal where `claude` runs.

In a folder you have not trusted, Claude runs with only your user settings and no MCP servers. Trust the folder when H7 asks, and its own settings and `.mcp.json` apply.

## Codex

Codex is experimental and off until `[backends.codex] enabled = true` is set. New threads use it if `default_backend = "codex"` is set too. In 0.5.0, `/backend codex` opens a new thread on it. Each problem below also leaves a line in `~/.h7/server.log`.

- **New threads open on Claude Code with a warning about `default_backend`.** `default_backend` names a backend H7 cannot use: a typo, a backend that is not enabled, a value that is not a string, or a `[backends.codex]` table with a key it does not take (only `enabled` and `program`). The warning, and `server.log`, say which.
- **"codex is not on this thread's PATH".** H7 did not find the CLI. Run `codex --version` in a new terminal, then open the thread from there.
- **"Could not start Codex (...)".** H7 found a program but could not run it. Check the path in `program`, or leave `program` out to search the `PATH`.
- **"did not answer app-server --help".** That `codex` has no `app-server` command: update it (H7 was built for 0.178.0).
- **"To start Codex, trust the folder first."** H7 asks whether to trust the folder when you send a message there: choose "Trust this folder", then send the message again. Codex also keeps its own trust list in `~/.codex/config.toml`, and both apply.
- **Turns fail at once or ask you to sign in.** Run `codex login`, then `codex` on its own in that folder.
- **"Always" is not offered for a Codex approval, or offers no "everywhere".** A Codex file change can be remembered only for this thread or its folder, and not at all when it touches `.git`, `.claude` or `.h7`. A permissions escalation is asked each time. A whole-tool rule saved by an earlier build is dropped.
- **A mode is refused.** Codex has no `auto` mode; use `default`, `acceptEdits`, `plan` or `bypassPermissions`.
- **"ending session: expected sandbox".** Codex started with a wider sandbox than the thread's mode allows, so H7 ended the thread before sending anything. A policy your organisation sets for Codex can cause this in `default` and `plan`; `acceptEdits` may work.
- **"Codex threads cannot be forked yet".** Forking is Claude-only for now.

To go back to Claude, remove `default_backend` or set it to `"claude"`. Existing Codex threads stay on Codex; in 0.5.0, `/backend claude` opens a new thread on Claude.

In the nightly builds; not in 0.5.0: `/backend codex` and `/backend claude` switch the thread you are in, and a thread that was switched cannot be forked. When Claude Code or Codex nears or reaches its usage limit, H7 offers to switch to the other one, if that one is on.

## Plugins

A plugin error shows in the chat and never stops H7. `/plugins` shows what failed; press `d` there to turn a plugin off. You can also list it under `[plugins] disabled` in `config.toml`. `h7 plugin reset-defaults` brings back the default plugins you removed.

A plugin marked `needs-migrate` was written for H7 0.4, and 0.5 does not load it: see [Migrating from v1](../plugins/guide/migrating.md).

## Updates

`h7 update` refuses a clone with uncommitted changes or unpushed commits, and changes nothing: commit or move them, then update again. `h7 update --rollback` goes back to the previous version.

`<version> failed its self-test (...). Nothing was switched` means the new version did not start: H7 stays on the version it had, which keeps working. The reason is in the parentheses. Run `h7 update` again later (a fixed build may follow), or report it with that message. `another h7 update in <home> did not finish` means another update held the H7 home for 5 minutes: let it finish, then try again.

## Reporting a problem

`h7 bug` writes a report to a file: the versions, the newest crash, and the names of your plugins and settings, with personal details removed. It holds no chats, and nothing is sent. Read the file, then attach it to an issue on [GitHub](https://github.com/hkfe/h7/issues). `h7 bug --issue` files it for you with the GitHub CLI (`gh`), after asking. Issues are public.

`/version` in a chat shows H7's version, the system and the chat's state: include it.

`/dispatch <what went wrong>` goes further, for people who work on H7. In 0.5.0 it fails with `h7/not_async`; the nightly builds have the fix. It needs a clone of `hkfe/h7`. It files an issue with your own `gh`, after asking once, then starts a background agent on your Claude account that fixes the problem with approvals off and pushes a branch.
