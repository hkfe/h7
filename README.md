# H7

[![Release](https://img.shields.io/github/v/release/hkfe/h7)](https://github.com/hkfe/h7/releases/latest)
[![CI](https://github.com/hkfe/h7/actions/workflows/ci.yml/badge.svg?branch=staging)](https://github.com/hkfe/h7/actions/workflows/ci.yml)

A full-screen terminal app for running many coding-agent threads on one
machine. It runs the agent CLI you already use underneath, such as Claude
Code, Codex, Gemini CLI or OpenCode, so your login, settings, MCP servers,
commands and skills work as they are.

![A chat in H7: Claude finds a bug, edits the file and runs the tests](docs/images/readme/chat.png)

H7 is early. Expect changes, including to the plugin API.

## Install

You need at least one agent CLI installed and signed in, and Python 3.9 or
newer for installing and updating. Claude Code works with no settings;
Codex, Gemini CLI, OpenCode and other ACP agents are experimental and are
turned on in `config.toml`. How to check each one is in
[Install](docs/guide/install.md#agents).

Linux and macOS:

```
curl -fsSL https://h7.adam.lol/install.sh | sh
```

Windows (PowerShell):

```
irm https://h7.adam.lol/install.ps1 | iex
```

Or with a package manager ([docs/reference/packages.md](docs/reference/packages.md)):

| Where | Command |
| --- | --- |
| Homebrew | `brew tap hkfe/h7 https://github.com/hkfe/h7`, then `brew install hkfe/h7/h7` |
| Scoop | `scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json` |
| winget | `winget install hkfe.H7` (once [the first manifest](https://github.com/microsoft/winget-pkgs/pull/511578) is merged) |
| Debian, Ubuntu | `sudo apt install ./h7_<version>_amd64.deb`, with the `.deb` from the [latest release](https://github.com/hkfe/h7/releases/latest) |
| Docker (server only) | `docker pull ghcr.io/hkfe/h7-server` ([docs/reference/docker.md](docs/reference/docker.md)) |

## First run

```
h7                 a new chat in this folder
h7 --resume        pick an earlier chat, Claude Code's or H7's
h7 update          update to the latest release
h7 stop            stop the server
```

Enter sends, Esc stops the turn, `/` opens the command menu, `ctrl+b`
lists every thread and `?` shows the rest of the keys.

## What it does

**Chats outlive the window.** One `h7-server` per machine owns every
chat. Close the terminal and the turn keeps going; open the chat again,
from one window or several, and it is still live.

**Every thread in one list.** `ctrl+b` lists all threads on the server,
the ones waiting on you first, with each thread's subagents under it.
Enter opens a thread, or a subagent's transcript.

![The threads list: a thread waiting on an approval, with its subagents under it: one waiting, one running, one done](docs/images/readme/threads.png)

**Approvals in the chat.** When the agent, or one of its subagents, asks to
run a tool, the input box turns into the question: `1` allows, `2` allows
for the rest of the session, `n` or Esc says no.

![A subagent asks to run a command; the approval box takes the input's place](docs/images/readme/approval.png)

**Nothing to migrate.** H7 keeps no copy of your chats, unless you let
`/search` index them (`/search purge` deletes the index). With Claude
Code, it reads Claude Code's own session files, so `h7 --resume` opens any Claude Code chat and
Claude Code's `/resume` sees H7's.

## Plugins

Plugins are Luau scripts run by the server. They add commands, keys,
status segments, panels and full screens. H7's own status line, threads
list, themes and screensaver are plugins you can edit or turn off; more
are in the [registry](plugins/) (`h7 plugin search`).
See [the plugins guide](docs/guide/plugins.md) and [the API](docs/plugins/api.md).

## Docs

- [Install](docs/guide/install.md) and [update](docs/guide/update.md)
- [Your first thread](docs/guide/first-thread.md)
- [Keys](docs/guide/keys.md)
- [Configuration](docs/guide/config.md)
- [Troubleshooting](docs/guide/troubleshooting.md)
- [Backends](docs/reference/backends.md)

## Building from source

You need git, Python 3.9+, Rust 1.95+, Node.js with npm, and `claude` on
the `PATH`.

```
git clone -b staging https://github.com/hkfe/h7.git
cd h7
python install.py
```

Use `python3` on Linux and macOS. `install.py` builds into `~/.h7` and
links `~/.h7/bin` to it; `h7 update` then follows that branch.
[.github/CONTRIBUTING.md](.github/CONTRIBUTING.md) covers tests, `h7 dev` and pull
requests.

## License

MIT. See [LICENSE](LICENSE).
