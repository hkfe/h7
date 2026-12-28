---
title: Install
order: 1
description: Install H7 with the install script, a package manager, a release archive or from source, on Linux, macOS or Windows.
---

H7 needs Claude Code (`claude`) installed and signed in: it runs the real CLI underneath. The install script, `h7 update` and `install.py` also need Python 3.9 or newer.

The latest release is 0.5.0.

## With the install script

Linux and macOS:

```
curl -fsSL https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.sh | sh
```

Windows (PowerShell):

```
irm https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.ps1 | iex
```

The script asks up to three things, each with its default shown:

- what to install: the latest stable release (recommended), the nightly build, which may be broken, or a build from source
- the folder: `~/.h7`
- whether to put its `bin` on your `PATH`, if it is not there yet

Then it downloads the archive for your machine, refuses it if its SHA-256 does not match `SHA256SUMS`, installs it, and says where H7 went and what to run next. If a new terminal is needed to find `h7`, it says so.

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
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.ps1))) -Yes
```

With no terminal to ask on, the script takes the defaults; `NO_COLOR` turns the colours off. [Read the scripts](https://github.com/hkfe/h7/tree/staging/packaging/install).

The uninstall asks first (not with `--yes`), then stops `h7-server`, removes the H7 folder with your settings, plugins and chat names, and takes its `bin` off your `PATH`. Your Claude Code chats stay: they are in Claude Code's own folder. The transcripts of Codex threads go, as H7 keeps those itself.

## Nightly builds

A nightly build is made from the newest code every night. It has features that no release has yet, and it may be broken.

Linux and macOS:

```
curl -fsSL https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.sh | sh -s -- --channel nightly
```

Windows (PowerShell):

```
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.ps1))) -Channel nightly
```

If H7 is already installed with the script, run `h7 update --channel nightly`. To go back to the releases, run `h7 update --channel stable`. A thread that changed its agent in a nightly build can lose what was said with Codex in 0.5.0: see [Backends](../backends.md#switch-backends). The [nightly release on GitHub](https://github.com/hkfe/h7/releases/tag/nightly) has the files and the version.

## With a package manager

| Where | Command |
| --- | --- |
| Homebrew (macOS, Linux) | `brew tap hkfe/h7 https://github.com/hkfe/h7`, then `brew install hkfe/h7/h7` |
| Scoop (Windows) | `scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json` |
| winget (Windows) | `winget install hkfe.H7` |
| Debian, Ubuntu | `sudo apt install ./h7_<version>_amd64.deb` |
| Docker (Linux) | `docker pull ghcr.io/hkfe/h7-server` |

- **winget** does not work yet: Microsoft has not merged [the first manifest](https://github.com/microsoft/winget-pkgs/pull/511578).
- **.deb**: download `h7_<version>_amd64.deb` (or `_arm64.deb`) from the [latest release](https://github.com/hkfe/h7/releases/latest) first.
- **Docker**: the image runs `h7-server` in the background, and you open a window with `docker exec`; see [docs/docker.md](https://github.com/hkfe/h7/blob/staging/docs/docker.md).

A packaged H7 updates with its package manager: `h7 update` names the command to run. Where each recipe lives and how releases publish them: [docs/packages.md](https://github.com/hkfe/h7/blob/staging/docs/packages.md).

## From a release archive

Prebuilt archives for Windows (x86-64 and Arm64), Linux (x86-64 and Arm64, glibc 2.28 or newer) and macOS (Apple silicon and Intel) are on the [Releases](https://github.com/hkfe/h7/releases) page. Unpack `h7-<version>-<target>.zip` (Windows) or `.tar.gz` anywhere and run `h7` from that folder.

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

On Linux and macOS, use `python3 install.py`.

It builds into `~/.h7/versions/<version>-<commit>/`, points `~/.h7/bin` at it and records the install in `~/.h7/install.json`. On Windows it asks before adding `bin` to your user `PATH` (`--yes` adds it, `--no-path` leaves it alone); open a new terminal afterwards, since a program started before the install keeps its old `PATH`. The installer checks the PATH a new terminal gets and says which `h7` it runs. Elsewhere it prints the line to add to your shell's startup file.

- `--home PATH` installs into another home (or set `H7_HOME`).
- `--clone PATH` builds another clone.
- Run on its own, `install.py` clones h7 into `~/.h7/src` first.

If H7 is running, let its turns finish first: `install.py` stops the server at once.

## Codex (experimental)

H7 can run threads on the OpenAI Codex CLI instead of Claude Code. This is experimental and off by default. To try it:

1. Install the Codex CLI, for example `npm install -g @openai/codex`. H7 was built for Codex CLI 0.178.0, and tested against its published schema, not the real program. It needs a version where `codex app-server --help` answers.
2. Sign in: `codex login` (with ChatGPT, or an OpenAI API key). Run `codex` on its own once in the folder you will use to check it works.
3. Turn it on in `~/.h7/config.toml` with `[backends.codex]` and `enabled = true`. To start every new thread on Codex, also set `default_backend = "codex"`: see [Configuration](config.md#experimental-codex-sessions).
4. In H7, `/backend` lists the agents. In 0.5.0, `/backend codex` opens a new thread on Codex in the same folder.

In the nightly builds; not in 0.5.0: `/backend codex` switches the thread you are in and keeps its history, and your next message sends the conversation so far to OpenAI. `/backend codex --new` opens a new, empty thread instead.

Codex starts only in a folder you trust. What it cannot do yet is listed under [Codex limitations](https://github.com/hkfe/h7/blob/staging/docs/backends.md#codex-limitations); problems are in [Troubleshooting](troubleshooting.md#codex).

## Next

[Your first thread](first-thread.md), then [Keys](keys.md).
