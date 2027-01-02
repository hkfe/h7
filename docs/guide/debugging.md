---
title: Debugging
order: 8
description: What to run when something goes wrong: the logs, h7 debug and h7 bug.
---

Each section below is a symptom and the commands that answer it. `h7 debug` and `h7 bug` never start a server; `h7 plugin list` and `h7 plugin log` start it when none runs. Only `h7 bug --issue` and `h7 bug --public` send anything, after asking. A command marked "from 0.6.0" is not in your build yet.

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

Most H7 errors carry a code such as `h7/plugin_stopped`: `/log` with the code finds the records that name it. To learn what the code means, see the next section.

## A code you do not know

```commands
h7 explain h7/plugin_stopped   what it means, who can fix it and what to do next
h7 explain plugin_stopped      a bare name is an H7 code
h7 explain git/no_repo         a plugin's code, from its plugin.toml
h7 explain --list h7           every H7 code, with its title and class
```

`h7 explain` needs no server. It reads H7's own codes from the program, and a plugin's codes from the installed plugin. It knows old names too: a renamed code says what it is called now, and a removed one says which release removed it and what replaced it. A code it does not know exits 2 and names the nearest codes.

Each code has a class: what kind of failure it is, such as `input`, `grant`, `network` or `plugin`. The class says who can fix it, and a command that ends in it exits with the class's status, so a script can tell a typo (2) from a network failure (6). [Error codes](../errors.md) lists every H7 code, its class and its exit status.

## A plugin does nothing, or stopped

```commands
/plugin                 every plugin, its state and its last error code
/plugin log <name>      its log: prints, warnings, errors and refusals
/plugin log <name> 200  the last 200 lines
/plugin reload <name>   read its files again and start it
```

`/plugin` also lists, under a plugin, each tool H7 refused it with its count and the scope it lacks, and each name it shares with another plugin and who keeps it. `/manager` opens the Plugins panel: every plugin, its problems and its log. From a shell, `h7 plugin list` and `h7 plugin log <name>` do the same.

A plugin that raises 5 errors in a minute, or runs over its time 3 times, stops. H7 starts it again after 30 seconds, then 2 minutes, then 10 minutes. After that it waits for `/plugin reload <name>` (or `/plugin log <name>`). Its log says why: the error's text and the Luau stack.

## A plugin call was refused

When a plugin calls a service it did not ask for, H7 refuses the call. The refusal goes into the plugin's log once per tool and code, with the fix: for example `h7/tool_not_granted` for `git:read`, and `declare scopes = ["read"] for git in [services] in plugin.toml`. `server.log` gets the first one in full, then one summary line per plugin and tool every 5 minutes while the count grows.

`/plugin` and the Plugins panel show each refused tool under the plugin, with its count and the fix, such as `refused git:read x300: declare git in [services] in plugin.toml`. H7 shows one notice (`h7/plugin_refused`) per plugin, tool and plugin version, so a new version that still makes the call says so again.

If it is your plugin, add what the line says to `plugin.toml` and reload it. If it is not, update the plugin or tell its author.

## My plugin's command does nothing

You run `/deploy` and nothing happens: no reply, no error. Look in this order.

```commands
/plugin                          a refused tool under the plugin, a name it lost, its last error code
/plugin log <name>               its prints, its errors with the Luau stack, and the calls H7 refused it
h7 debug --kind plugin           the command's entry, its time, and each call it made and how it ended
```

- **A `refused` row** under the plugin means a call the command needs was refused: see [A plugin call was refused](#a-plugin-call-was-refused).
- **A `name collision` row** that names another source as keeping it means yours never runs. Rename it, or remove the other plugin.
- **`h7/plugin_command_unhandled`** means the command is declared in `plugin.toml` but the plugin registered no handler for it, or the other way round. Check the name in `[commands]` against the one the code registers.
- **An error in the log** has its text and stack: fix it, then `/plugin reload <name>`.
- **Nothing in any of these** means the command ran and chose to do nothing. Add a `print` to its handler and run it again.

`h7 debug --kind plugin` shows only what happens from now on: start it, then run the command again. From 0.6.0, `--since 5m` adds the last 5 minutes from the server's memory.

## What the server and the clients are saying

`h7 debug` watches this home's server live: every envelope a client sends and gets, clients linking and leaving, and `server.log` lines. Ctrl-C stops it. It never starts a server.

```commands
h7 debug                          everything but plugin and backend lines, live
h7 debug --kind plugin            each plugin entry, its time and its fault
h7 debug --kind hook              each hook chain: its point, time and each plugin's verdict
h7 debug --kind log               server.log lines only
h7 debug --session 3              one thread
h7 debug --type 'call commands.*' only those calls
h7 debug --grep text              records whose body holds text
h7 debug --out run.jsonl          also record to a file
h7 debug view run.jsonl           read a recording again, with the same filters
h7 debug stats run.jsonl          counts, times and failures per call
h7 debug state                    the server and its links
```

`--kind plugin`, `--kind hook` and `--kind backend` show only when named. `--kind backend` adds each line H7 and a backend CLI such as `claude` send each other: the chat itself. `--redact` keeps only kinds, ids, addresses and targets, for a recording you want to share. `h7 debug --help` lists every filter.

State updates (a thread's status, the catalog, plugin UI) show as the nodes they change, such as `thread/3 status="running"`. `--type '*gateway.tree'` picks them.

```commands
h7 debug --cause <id>             one request, at every hop
```

Each record of a request names its id: `--cause` with that id follows it from the client's call through the services, plugins and backend it reached to the log entries it led to. With `--kind plugin`, a plugin's calls to services and their refusals show too.

From 0.6.0:

```commands
h7 debug --since 5m               the last 5 minutes too, from the server's memory
```

The server keeps the last 10 minutes of debug records in memory, redacted, so `--since` shows what happened before you started watching.

## Reporting a bug

```commands
h7 bug                  write a scrubbed report and print its path
h7 bug --with-log       add the last 300 lines of server.log
h7 bug --list           the crashes on file
h7 bug --crash <id>     that crash instead of the newest
h7 bug --issue          then, asked first, file it on hkfe/h7 with gh
h7 bug --public         then file its short sections as a public issue on hkfe/h7
```

The report has H7's versions, the newest crash, your plugins, and the names (never the values) of your config keys. It never holds chats or what you asked. It is a file on your machine: read it before you share it. `/version` in a window shows the version and the chat's state; include it too.

From 0.6.0, `h7 bug` reads the running server when it can and asks "Attach the last 10 minutes of debug records (redacted)? [y/N]". No is the default.

`h7 bug --public` writes the same report, then files its Versions, Crash, Plugins, Config keys and Live server sections as a new issue on [hkfe/h7](https://github.com/hkfe/h7/issues). The debug records and the server log stay in the local file, and the issue names that file so a maintainer can ask for it. It shows everything it will send first, and files only after `--yes`, or a `y` typed in a terminal. `--title "New threads fail"` titles the issue `Bug: New threads fail`; without it the title is `Bug: h7 <version> on <os>`. With [`gh`](https://cli.github.com) signed in it files the issue and prints its address; otherwise it opens the new-issue page in your browser with the body filled in, cut to about 6000 characters to fit the address.

[Troubleshooting](troubleshooting.md) has fixes for known problems.
