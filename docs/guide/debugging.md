---
title: Debugging
order: 8
description: What to run when something goes wrong: the logs, h7 debug and h7 bug.
---

Each section below is a symptom and the commands that answer it. `h7 debug` and `h7 bug` never start a server; `h7 plugin list` and `h7 plugin log` start it when none runs. Only `h7 bug --issue` sends anything, after asking. A command marked "from 0.6.0" is not in your build yet.

## Where the logs are

- **The server's log** is `~/.h7/logs/server.log` (`%USERPROFILE%\.h7\logs\server.log` on Windows), or `logs/server.log` in `H7_HOME`. It rotates by size: `server.log.1` is the newest old one, and `[limits] log_size_mb` and `log_files` in `config.toml` set how big and how many.
- **A plugin's log** is kept by the server, one per plugin: its `print` and `warn` lines, its errors and the calls H7 refused it. `/plugin log <name>` shows it. Secrets are replaced before a line is kept.
- **Crash records** of the window are in `~/.h7/crashes`. A server panic goes into `server.log`.

The server logs at `info`. To log more, stop it with `h7 stop` and start H7 again from a shell with `H7_LOG=debug` set (or a filter such as `h7_store=debug`).

## Something failed and the message was short

```commands
/log                    the server's last 50 log records
/log 200 warn           the last 200 warnings and errors
/log h7/plugin_stopped  only the records that name that code
```

Most H7 errors carry a code such as `h7/plugin_stopped`: `/log` with the code finds the records that name it.

## A plugin does nothing, or stopped

```commands
/plugin                 every plugin, its state and its last error code
/plugin log <name>      its log: prints, warnings, errors and refusals
/plugin log <name> 200  the last 200 lines
/plugin reload <name>   read its files again and start it
```

`/manager` opens the Plugins panel: every plugin, its problems and its log. From a shell, `h7 plugin list` and `h7 plugin log <name>` do the same.

A plugin that raises 5 errors in a minute, or runs over its time 3 times, stops. H7 starts it again after 30 seconds, then 2 minutes, then 10 minutes. After that it waits for `/plugin reload <name>` (or `/plugin log <name>`). Its log says why: the error's text and the Luau stack.

## A plugin call was refused

When a plugin calls a service it did not ask for, H7 refuses the call. The refusal goes into the plugin's log once per tool and code, with the fix: for example `h7/tool_not_granted` for `git:read`, and `declare scopes = ["read"] for git in [services] in plugin.toml`. `server.log` gets the first one only. Later refusals of the same call are counted, not logged again.

If it is your plugin, add what the line says to `plugin.toml` and reload it. If it is not, update the plugin or tell its author.

From 0.6.0, `/plugin` and the Plugins panel show each refused tool with its count, and H7 shows one notice per plugin, tool and plugin version.

## What the server and the clients are saying

`h7 debug` watches this home's server live: every envelope a client sends and gets, clients linking and leaving, and `server.log` lines. Ctrl-C stops it. It never starts a server.

```commands
h7 debug                          everything but plugin and backend lines, live
h7 debug --kind plugin            each plugin entry, its time and its fault
h7 debug --kind log               server.log lines only
h7 debug --session 3              one thread
h7 debug --type 'call commands.*' only those calls
h7 debug --grep text              records whose body holds text
h7 debug --out run.jsonl          also record to a file
h7 debug view run.jsonl           read a recording again, with the same filters
h7 debug stats run.jsonl          counts, times and failures per call
h7 debug state                    the server and its links
```

`--kind plugin` and `--kind backend` show only when named. `--kind backend` adds each line H7 and a backend CLI such as `claude` send each other: the chat itself. `--redact` keeps only kinds, ids, addresses and targets, for a recording you want to share. `h7 debug --help` lists every filter.

State updates (a thread's status, the catalog, plugin UI) show as the nodes they change, such as `thread/3 status="running"`. `--type '*gateway.tree'` picks them.

From 0.6.0:

```commands
h7 debug --since 5m               the last 5 minutes too, from the server's memory
h7 debug --cause <id>             one request, at every hop
```

The server keeps the last 10 minutes of debug records in memory, redacted, so `--since` shows what happened before you started watching. With `--kind plugin`, a plugin's calls to services and their refusals show too.

## Reporting a bug

```commands
h7 bug                  write a scrubbed report and print its path
h7 bug --with-log       add the last 300 lines of server.log
h7 bug --list           the crashes on file
h7 bug --crash <id>     that crash instead of the newest
h7 bug --issue          then, asked first, file it on hkfe/h7 with gh
```

The report has H7's versions, the newest crash, your plugins, and the names (never the values) of your config keys. It never holds chats or what you asked. It is a file on your machine: read it before you share it. `/version` in a window shows the version and the chat's state; include it too.

From 0.6.0, `h7 bug` reads the running server when it can and asks "Attach the last 10 minutes of debug records (redacted)? [y/N]". No is the default.

[Troubleshooting](troubleshooting.md) has fixes for known problems.
