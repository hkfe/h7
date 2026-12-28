# H7

[![Release](https://img.shields.io/github/v/release/hkfe/h7)](https://github.com/hkfe/h7/releases/latest)
[![CI](https://github.com/hkfe/h7/actions/workflows/ci.yml/badge.svg?branch=staging)](https://github.com/hkfe/h7/actions/workflows/ci.yml)

A full-screen terminal app for running many Claude Code threads on one
machine. It runs the real `claude` CLI underneath, so your settings,
`CLAUDE.md`, MCP servers, commands and skills work as they are.

![A chat in H7: Claude finds a bug, edits the file and runs the tests](docs/images/readme/chat.png)

The latest release is 0.5.0. H7 is early: expect changes, including to the
plugin API.

## Install

H7 needs Claude Code installed and signed in, and Python 3.9 or newer for
installing and updating.

Experimental: threads can run on the OpenAI Codex CLI instead; see
[Install](docs/guide/install.md#codex-experimental).

Linux and macOS:

```
curl -fsSL https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.sh | sh
```

Windows (PowerShell):

```
irm https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.ps1 | iex
```

Or with a package manager ([docs/packages.md](docs/packages.md)):

| Where | Command |
| --- | --- |
| Homebrew | `brew tap hkfe/h7 https://github.com/hkfe/h7`, then `brew install hkfe/h7/h7` |
| Scoop | `scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json` |
| winget (not yet) | `winget install hkfe.H7`, once [the first manifest](https://github.com/microsoft/winget-pkgs/pull/511578) is merged |
| Debian, Ubuntu | `sudo apt install ./h7_<version>_amd64.deb`, with the `.deb` from the [latest release](https://github.com/hkfe/h7/releases/latest) |
| Docker (Linux) | `docker pull ghcr.io/hkfe/h7-server` ([docs/docker.md](docs/docker.md)) |

## First run

```
h7                 a new chat in this folder
h7 --resume        pick an earlier chat, Claude Code's or H7's
h7 update          update to the latest release, once every thread is idle
h7 stop            stop the server
```

Enter sends, Esc stops the turn, `/` opens the command menu, `ctrl+b`
lists every thread and `?` shows the rest of the keys.

## What it does

**Chats outlive the window.** One background `h7-server` runs every
chat. Close the terminal and the turn keeps going; open the chat again,
from one window or several, and it is still live.

**Every thread in one list.** `ctrl+b` lists all threads on the server:
this window's first, then the ones waiting on you. Each thread's
subagents sit under it. Enter opens a thread, or a subagent's transcript.

![The threads list: a thread waiting on an approval, with its subagents under it: one waiting, one running, one done](docs/images/readme/threads.png)

**Approvals in the chat.** When Claude, or one of its subagents, asks to
run a tool, the input box turns into the question. `1` allows it once, and
`n` or Esc says no. When Claude offers it, you can also allow a command
for the session, the folder or everywhere.

![A subagent asks to run a command; the approval box takes the input's place](docs/images/readme/approval.png)

**Nothing to migrate.** H7 keeps no copy of your Claude chats. It reads
Claude Code's own session files, so `h7 --resume` opens any Claude Code
chat and Claude Code's `/resume` sees H7's.

## Plugins

Plugins are Luau scripts run by the server. They add commands, keys,
status segments, panels and full screens. H7's own status line, threads
list, themes and screensaver are plugins you can edit or turn off.
`/plugins` manages the ones you have, and `h7 plugin search` finds more
in the [registry](plugins/).
See [the plugins guide](docs/guide/plugins.md) and [the API](docs/plugins/api/index.md).

## Docs

- [Install](docs/guide/install.md) and [update](docs/guide/update.md)
- [Your first thread](docs/guide/first-thread.md)
- [Keys](docs/guide/keys.md)
- [Configuration](docs/guide/config.md)
- [Troubleshooting](docs/guide/troubleshooting.md)
- [Backends](docs/backends.md)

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
[CONTRIBUTING.md](CONTRIBUTING.md) covers tests, `h7 dev` and pull
requests.

## License

MIT. See [LICENSE](LICENSE).
