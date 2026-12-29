---
name: h7-dev
description: Run an H7 checkout in a dev home of its own and reload it as you edit (h7 dev / devtools/scripts/dev). Use to try a change to the server, a default plugin or the TUI in a real window without touching the installed H7, or to stop, check or read the logs of a dev server.
---

# h7-dev

## Rules

- `h7 dev` never touches the real H7. It uses `~/.h7-dev` (`~/.h7-dev-<name>` with `--name`). On the first run it copies only `config.toml` and `trusted.json` from the real home, and nothing is ever written there. Never point it at `~/.h7`: it refuses.
- It builds with `-j 2` into `target/dev` (into the dev home for a checkout inside `~/.h7`, such as `install.py`'s own clone), one build at a time. The server runs from a copy in `<devhome>/bin`, so a rebuild never fights a running exe. Do not run another cargo build next to it on the owner's PC.
- Chat locks are not in H7 yet. Do not send to a chat in the dev window while the real H7 has the same chat open.
- `h7 dev stop` stops only the dev server: by `server.stop`, else by the pid in `<devhome>/dev.json` when that pid still runs the copy h7 dev started. It refuses a dev home that is, holds or lies in the real home (a link included). Never stop H7 processes by name.
- An agent runs it with `--no-tui`: no window is opened, and the server starts hidden.
- A dev window shows a `dev <branch>@<commit>` badge in its top line, its tab says `h7 dev`, and it declares that label to the server (`h7 debug clients` shows it). A window without the badge is the real H7.

## Commands

```
h7 dev                     build, start the dev server, open the TUI from the sources (bun --watch)
h7 dev --no-tui            build, start and watch, with no window
h7 dev --no-watch          build and start once
h7 dev --name b            a second dev home, ~/.h7-dev-b
h7 dev status              the pid, whether it answers, the threads and running turns
h7 dev logs [-f]           what it did: builds, restarts, plugin copies (<devhome>/dev.log)
h7 dev stop                stop the dev server
h7 dev restart [--now]     the dev server again on the newest build (--now: even with turns running)
```

From a checkout without an installed H7: `devtools\scripts\dev.cmd` (cmd.exe) or `devtools/scripts/dev`, with the same arguments. An installed `h7 dev` finds the checkout through `H7_CHECKOUT`, else the clone `install.py` built it from.

## What reloads, and how

| You edit | What happens |
|---|---|
| `clients/tui/**` | `bun --watch` restarts the window, back on its chat (`<dev home>/dev-window.json`, per folder; a chat that is gone opens a new one) |
| `plugins/<default>/**` | the file is copied into `<devhome>/scripts/<name>/`; the server's watcher reloads the plugin. An edited default asks for its permissions again |
| `server/**`, `protocol/**`, `Cargo.*` | rebuild. A failed build keeps the old server (see `<devhome>/dev-build.log`). A good one restarts the server once no turn runs and no approval waits; windows reconnect |

## Watching it work

`h7 debug` with `H7_HOME` set to the dev home shows its traffic live:

```
set H7_HOME=%USERPROFILE%\.h7-dev
h7 debug --kind life
```

## Files in the dev home

`bin/` (the copy of the build the server runs), `dev.json` (server pid and exe), `dev.log`, `dev-build.log`, `dev-server.out` (the server's own stdout and stderr), plus the usual home files (`server.log`, `scripts/`, `chats`).
