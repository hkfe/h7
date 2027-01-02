---
title: Install
order: 1
description: Install H7 with the install script, a package manager, a release archive or from source, on Linux, macOS or Windows.
---

H7 runs the coding agent you already use, such as Claude Code, Codex, Gemini CLI or OpenCode: it starts the real CLI underneath, with your own login and settings.

You need:

- at least one agent CLI, installed and signed in (see [Agents](#agents) below for how to check each one)
- Python 3.9 or newer, to install and update H7

## With the install script

Linux and macOS:

```
curl -fsSL https://h7.adam.lol/install.sh | sh
```

Windows (PowerShell):

```
irm https://h7.adam.lol/install.ps1 | iex
```

The script asks three things, each with its default shown:

- the channel: the latest stable release, the nightly build, or a build from source
- the folder: `~/.h7`
- whether to put its `bin` on your `PATH`

Then it downloads the archive for your machine, refuses it if its SHA-256 does not match `SHA256SUMS`, installs it, and says where H7 went and what to run next.

Options go after `sh -s --` (`... | sh -s -- --yes`). The PowerShell name follows each one:

```commands
--yes, -Yes                               ask nothing: take the defaults and the options given
--channel nightly, -Channel nightly       follow the nightly build of staging, not the stable release
--version X, -Version X                   install release X instead of the latest
--dir PATH, -Dir PATH                     install into PATH instead of ~/.h7
--from-source, -FromSource                clone staging and build it with install.py (below)
--no-path, -NoPath                        leave your PATH alone
--uninstall, -Uninstall                   stop h7-server and remove the folder
--help, -Help                             list the options
```

On Windows, pass them like this:

```
& ([scriptblock]::Create((irm https://h7.adam.lol/install.ps1))) -Yes
```

With no terminal to ask on, the script takes the defaults; `NO_COLOR` turns the colors off. [Read the scripts](https://github.com/hkfe/h7/tree/staging/packaging/install).

The uninstall asks first (not with `--yes`), then stops `h7-server`, removes the folder, chats, settings, plugins and [added accounts](accounts.md) with their logins included, and takes its `bin` off your `PATH`. It removes only a folder that holds an H7 install.

## With a package manager

| Where | Command |
| --- | --- |
| Homebrew (macOS, Linux) | `brew tap hkfe/h7 https://github.com/hkfe/h7`, then `brew install hkfe/h7/h7` |
| Scoop (Windows) | `scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json` |
| winget (Windows) | `winget install hkfe.H7` |
| Debian, Ubuntu | `sudo apt install ./h7_<version>_amd64.deb` |
| Docker (server only) | `docker pull ghcr.io/hkfe/h7-server` |

- **winget** works once [the first manifest](https://github.com/microsoft/winget-pkgs/pull/511578) is merged into microsoft/winget-pkgs.
- **.deb**: download `h7_<version>_amd64.deb` (or `_arm64.deb`) from the [latest release](https://github.com/hkfe/h7/releases/latest) first.
- **Docker**: the image runs `h7-server` alone, with no TUI; see [docs/reference/docker.md](https://github.com/hkfe/h7/blob/staging/docs/reference/docker.md).

A packaged H7 updates with its package manager: `h7 update` names the command to run. Where each recipe lives and how releases publish them: [docs/reference/packages.md](https://github.com/hkfe/h7/blob/staging/docs/reference/packages.md).

## From a release archive

Prebuilt archives for Windows (x86-64 and Arm64), Linux (x86-64 and Arm64, glibc) and macOS (Apple silicon and Intel) are on the [Releases](https://github.com/hkfe/h7/releases) page. Unpack `h7-<version>-<target>.zip` (Windows) or `.tar.gz` anywhere and run `h7` from that folder.

The first `h7 update` moves H7 into `~/.h7`: run it from the unpacked folder, then use `~/.h7/bin` from then on.

```commands
h7 update --check    is there a newer release?
h7 update --path     install it into ~/.h7 and put ~/.h7/bin on your PATH
```

## From source

`install.py` builds H7 from a clone and installs it. You need git, Python 3.9 or newer, Rust 1.95 or newer, and Node.js with npm (the TUI's Bun comes from npm).

```
git clone -b staging https://github.com/hkfe/h7.git
cd h7
python install.py
```

On Linux, macOS or Git Bash, use `python3 install.py`.

It builds into `~/.h7/versions/<version>-<commit>/`, points `~/.h7/bin` at it and records the install in `~/.h7/install.json`. On Windows it asks before adding `bin` to your user `PATH` (`--yes` adds it, `--no-path` leaves it alone); open a new terminal afterwards, since a program started before the install keeps its old `PATH`. The installer checks the PATH a new terminal gets and says which `h7` it runs. Elsewhere it prints the line to add to your shell's startup file.

- `--home PATH` installs into another home (or set `H7_HOME`).
- `--clone PATH` builds another clone.
- Run on its own, `install.py` clones h7 into `~/.h7/src` first.

Stop a running H7 (`h7 stop`) before installing over it.

## Agents

H7 is not tied to one agent. Each thread runs on a backend, the agent CLI that does the work, and H7 talks to that CLI the way its own tools do. Install the ones you use and sign in to each in its own terminal once. To check one, run its version command in a new terminal; if it prints a version, H7 can find it on your `PATH`.

| Agent | Check it is installed | Sign in | Install it |
| --- | --- | --- | --- |
| Claude Code | `claude --version` | run `claude` once | `npm install -g @anthropic-ai/claude-code` |
| Codex | `codex --version` | `codex login` | `npm install -g @openai/codex` |
| Gemini CLI | `gemini --version` | run `gemini` once and pick Sign in with Google, or set `GEMINI_API_KEY` | `npm install -g @google/gemini-cli` |
| OpenCode | `opencode --version` | `opencode auth login` | `npm install -g @opencode/cli` |

Each agent's own site has other ways to install it. What H7 can do with each one differs, and some are turned on in `config.toml` first: the notes below say which, and [Backends](https://github.com/hkfe/h7/blob/staging/docs/reference/backends.md) has the details.

### Claude Code

On with no settings, and the backend new threads use unless `default_backend` in `config.toml` says otherwise. H7 was checked against Claude Code 2.1.356 and needs 2.1.346 or newer: `claude update` updates it. Some features need it for now, whichever agent your threads use: plugin sessions and background agents run on Claude Code, and only Claude Code threads can be forked.

### Codex (experimental)

Off until you turn it on. H7 talks to it through `codex app-server` and needs Codex CLI 0.178.0 or newer (`codex --version`); it was built and tested against 0.178.0. An older one shows as off in `/backend`, with the version it found: update it with `npm install -g @openai/codex@latest`.

1. Install the Codex CLI and sign in with `codex login` (with ChatGPT, or an OpenAI API key). Run `codex` on its own once in the folder you will use, to check it works.
2. Turn it on in `config.toml` with `[backends.codex] enabled = true`. Add `default_backend = "codex"` to start new threads on it, or open one with `/backend codex --new`: see [Configuration](config.md#experimental-codex-sessions).

Codex starts only in a folder you trust. What it cannot do yet is listed under [Codex limitations](https://github.com/hkfe/h7/blob/staging/docs/reference/backends.md#codex-limitations); problems are in [Troubleshooting](troubleshooting.md#codex).

### Gemini CLI (experimental)

Off until you turn it on with `[backends.gemini] enabled = true` in `config.toml`. H7 runs it through the Agent Client Protocol (`gemini --acp`, or `--experimental-acp` on older versions). H7 cannot fork a Gemini thread or resume its session yet, and Gemini runs only in a folder you trust.

### OpenCode (experimental)

Off until you turn it on with `[backends.opencode] enabled = true` in `config.toml`. H7 runs it through the Agent Client Protocol (`opencode acp`). As with Gemini, H7 cannot fork a thread or resume its session yet, and OpenCode runs only in a folder you trust.

### Any other agent (experimental)

Any agent that speaks the Agent Client Protocol over stdio can be added with its own `[backends.<name>]` table (`kind = "acp"`, its `command`, `enabled = true`): see [Backends](https://github.com/hkfe/h7/blob/staging/docs/reference/backends.md#configure).

The experimental backends are tested only against messages written from each CLI's documentation or schema, not yet against the real CLI. Expect rough edges.

## Next

[Your first thread](first-thread.md), then [Keys](keys.md).
