<div align="center">

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/h7-mark-light.svg">
  <img src="site/img/h7-mark.svg" width="120" alt="H7">
</picture>

<h3>A full-screen terminal app for your coding agents.</h3>

<p>Keep the agent CLI you already use. H7 runs it behind one server per machine.<br>
Every thread in one list, every command shown before it runs.</p>

<p>
  <a href="https://github.com/hkfe/h7/releases/latest"><img src="https://img.shields.io/github/v/release/hkfe/h7?style=for-the-badge&label=release&labelColor=1a1a1a&color=f7883a" alt="Latest release"></a>
  <a href="https://h7.adam.lol/docs"><img src="https://img.shields.io/badge/docs-h7.adam.lol-f7883a?style=for-the-badge&labelColor=1a1a1a" alt="Docs"></a>
  <a href="docs/guide/install.md"><img src="https://img.shields.io/badge/linux%20%C2%B7%20macos%20%C2%B7%20windows-333?style=for-the-badge&labelColor=1a1a1a" alt="Runs on Linux, macOS and Windows"></a>
</p>

```sh
curl -fsSL https://h7.adam.lol/install.sh | sh
```

<a href="#install"><b>Install</b></a> &nbsp;·&nbsp; <a href="#use"><b>Use</b></a> &nbsp;·&nbsp; <a href="https://h7.adam.lol/docs"><b>Docs</b></a> &nbsp;·&nbsp; <a href="docs/guide/plugins.md"><b>Plugins</b></a>

<img src="docs/assets/readme/hero.png" width="100%" alt="H7 after one turn: Claude searches for the expiry check, edits src/auth/token.ts with a red and green diff, runs the tests and reports 14 passing.">

</div>

<table><tr>
<td width="60%"><img src="docs/assets/readme/threads.png" width="100%" alt="The threads list: two folders, a chat that is working with a subagent under it, a chat waiting on you, and a Codex chat that is idle."></td>
<td>

### Every thread in one list

Chats from every folder, the agents they started, and the one waiting on you. <kbd>Ctrl+B</kbd> opens the list. Close the window mid-turn and the turn keeps going.

</td>
</tr></table>

<table><tr>
<td>

### See it before it runs

Before an agent edits a file or runs a command, H7 shows you exactly what and asks. Say yes once, stop it asking about a command for the session, the folder or everywhere, or say no and tell it what to do instead.

</td>
<td width="60%"><img src="docs/assets/readme/approval.png" width="100%" alt="Waiting for you: an edit to src/auth/token.ts with its one-line diff, and the question Do you want to make this edit, Yes or No."></td>
</tr></table>

<table><tr>
<td width="60%"><img src="docs/assets/readme/plan.png" width="100%" alt="The plan: one step done, one in progress with its subagent running under it, one to do."></td>
<td>

### A plan, and the agents on it

<kbd>Ctrl+T</kbd> shows the plan. Each subagent sits under its step, live, and gets its own row in the threads list.

</td>
</tr></table>

<table><tr>
<td>

### Plugins for the rest

Plugins are Luau files the server runs. They add commands, keys, status segments, whole screens and panels like this one.

[Write your first plugin →](docs/plugins/guide/first-plugin.md)

</td>
<td width="60%"><img src="docs/assets/readme/plugin.png" width="100%" alt="A panel drawn by a plugin: status badges, a progress bar at 72 percent and a list of build steps."></td>
</tr></table>

Claude Code works as it is, with your settings, MCP servers and skills. Codex, Gemini CLI and OpenCode are [experimental backends](docs/reference/backends.md).

## Install

The line at the top works on macOS and Linux. On Windows, in PowerShell:

```powershell
irm https://h7.adam.lol/install.ps1 | iex
```

You need one agent CLI installed and signed in, and Python 3.9 or newer. Homebrew, Scoop, `.deb` and Docker are in [packages](docs/reference/packages.md).

## Use

```sh
h7                       # a new chat in this folder
h7 -c                    # carry on with the newest chat here
h7 --resume              # pick an earlier chat, Claude Code's or H7's
h7 plugin search theme   # find a plugin in the registry
h7 update                # update to the latest release
h7 stop                  # stop the server
```

<kbd>Enter</kbd> sends, <kbd>Esc</kbd> stops the turn, <kbd>/</kbd> opens the commands and <kbd>?</kbd> shows every other key.

<details>
<summary><b>All keys</b></summary>
<br>

| Key | What it does |
| --- | --- |
| <kbd>Enter</kbd> | send (queued while the agent works) |
| <kbd>Shift+Enter</kbd> | a new line |
| <kbd>Esc</kbd> | stop the turn |
| <kbd>/</kbd> | the command menu |
| <kbd>@</kbd> | complete a path |
| <kbd>Ctrl+R</kbd> | the chat list |
| <kbd>Ctrl+B</kbd> | every thread |
| <kbd>Ctrl+N</kbd> | the thread that has waited longest for you |
| <kbd>Ctrl+T</kbd> | the plan |
| <kbd>Ctrl+O</kbd> | the newest tool, whole, in the pager |

More in [keys](docs/guide/keys.md).

</details>

## Learn more

- **Guide:** [install](docs/guide/install.md) · [first thread](docs/guide/first-thread.md) · [keys](docs/guide/keys.md) · [config](docs/guide/config.md) · [troubleshooting](docs/guide/troubleshooting.md)
- **Plugins:** [using plugins](docs/guide/plugins.md) · [your first plugin](docs/plugins/guide/first-plugin.md) · [the API](docs/plugins/api.md) · [the registry](plugins/)
- **Project:** [contributing](.github/CONTRIBUTING.md) · [security](.github/SECURITY.md) · [releases](https://github.com/hkfe/h7/releases)

H7 is early, so expect changes, the plugin API included. Pull requests branch from `staging`.

<sub>Free to use, change and share under the terms in [LICENSE](LICENSE).</sub>
