---
title: Troubleshooting
order: 7
description: When H7 does not start, a window waits, a plugin fails, or you want to report a bug.
---

## The server

- `h7 stop` stops the server. Open windows then wait for a new one (an upgraded server, say) and reconnect once one runs.
- The server's log is `~/.h7/server.log`.
- Each H7 home has its own server: if two H7s seem to disagree, check `H7_HOME`.

## Claude

H7 runs the `claude` that `program` under `[backends.claude]` in `config.toml` names, else the one the top-level `claude = ...` names, else `claude` from your `PATH`. `[backends.claude]` is read again each time a chat opens; the top-level `claude` only when the server starts. If chats fail to start, run `claude` on its own first and check it is signed in.

In a folder you have not trusted, Claude runs with only your user settings and no MCP servers. Trust the folder when H7 asks, and its own settings and `.mcp.json` apply.

## Plugins

A plugin error shows in the chat and never stops H7. To turn a plugin off, list it under `[plugins] disabled` in `config.toml`. `h7 plugin reset-defaults` brings back the default plugins.

## Updates

`h7 update` refuses a clone with uncommitted changes or unpushed commits, and changes nothing: commit or move them, then update again. `h7 update --rollback` goes back to the previous version.

`<version> failed its self-test (...). Nothing was switched` means the new version did not start: H7 stays on the version it had, which keeps working. The reason is in the parentheses. Run `h7 update` again later (a fixed build may follow), or report it with that message. `another h7 update in <home> did not finish` means another update held the H7 home for 5 minutes: let it finish, then try again.

## Reporting a problem

`/version` shows H7's version, the system and the chat's state: include it. `h7 plugin install dispatch`, then `/dispatch <what went wrong>`, writes an issue from your report and scrubbed debug details, asks once, and files it on `hkfe/h7` with your own `gh`. Or open an issue on [GitHub](https://github.com/hkfe/h7/issues).
