<div align="center">

<img src="site/img/h7-mark.svg" width="132" alt="H7">

### A full-screen terminal app for your coding agents.

[![ci](https://img.shields.io/github/actions/workflow/status/hkfe/h7/ci.yml?branch=staging&style=flat-square&label=ci&labelColor=1a1a1a)](https://github.com/hkfe/h7/actions/workflows/ci.yml?query=branch%3Astaging) [![release](https://img.shields.io/github/v/release/hkfe/h7?style=flat-square&label=release&labelColor=1a1a1a&color=f7883a)](https://github.com/hkfe/h7/releases/latest) [![docs](https://img.shields.io/badge/docs-h7.adam.lol-f7883a?style=flat-square&labelColor=1a1a1a)](https://h7.adam.lol/docs) [![platforms](https://img.shields.io/badge/runs_on-linux%20%7C%20macos%20%7C%20windows-555?style=flat-square&labelColor=1a1a1a)](docs/guide/install.md)

<br>

<img src="site/img/landing/chat.png" width="820" alt="H7 after one turn: Claude finds an off-by-one in a token check, edits the file with a red and green diff, adds a test and runs it. 14 tests pass.">

</div>

## Install

```sh
curl -fsSL https://h7.adam.lol/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://h7.adam.lol/install.ps1 | iex
```

You need one agent CLI installed and signed in, and Python 3.9 or newer. Homebrew, Scoop, `.deb` and Docker are in [packages](docs/reference/packages.md).

## What it is

H7 runs the agent CLI you already use behind one server per machine. Claude Code works as it is, with your settings, MCP servers and skills; Codex, Gemini CLI and OpenCode are experimental. Close the window mid-turn and the turn keeps going. Every thread is in one list, and when the agent wants to run something, you see the command first.

## Quick start

```sh
h7                       # a new chat in this folder
h7 --resume              # pick an earlier chat, Claude Code's or H7's
h7 plugin search theme   # find a plugin in the registry
h7 update                # update to the latest release
h7 stop                  # stop the server
```

Enter sends, Esc stops the turn, `/` opens the commands, `ctrl+b` lists every thread and `?` shows the other keys.

<img src="site/img/landing/threads.png" width="820" alt="The threads list: a chat waiting on an approval, with its subagents under it: one waiting, one reading a file, one done.">

## Plugins

Plugins are Luau files the server runs. They add commands, keys, status segments, panels and whole screens. The status line, the threads list, themes and the screensaver are plugins you can read, edit or turn off.

- [Using plugins](docs/guide/plugins.md)
- [Your first plugin](docs/plugins/guide/first-plugin.md)
- [The API](docs/plugins/api.md)
- [The registry](plugins/)

## Clients

Every client talks to the same `h7-server`, so a chat open in one is live in the others.

- [Terminal UI](clients/tui/): the `h7` command, full screen.
- [Desktop app](clients/desktop/): a window on the same threads, in preview.

## Docs

[h7.adam.lol/docs](https://h7.adam.lol/docs) has everything. Good places to start: [install](docs/guide/install.md), [your first thread](docs/guide/first-thread.md), [keys](docs/guide/keys.md), [configuration](docs/guide/config.md) and [troubleshooting](docs/guide/troubleshooting.md).

## Contributing

Read [CONTRIBUTING](.github/CONTRIBUTING.md) for the layout, the tests and how pull requests work. Branch from `staging`; security reports go through [SECURITY](.github/SECURITY.md).

H7 is early, so expect changes, the plugin API included.

<sub>Free to use, change and share under the terms in [LICENSE](LICENSE).</sub>
