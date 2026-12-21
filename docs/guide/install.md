---
title: Install
order: 1
description: Install H7 from a release or from source, on Linux, macOS or Windows.
---

H7 needs Claude Code (`claude`) installed and signed in: it runs the real CLI underneath. Installing and updating also need Python 3.9 or newer.

## With the install script

Linux and macOS:

```
curl -fsSL https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.sh | sh
```

Windows (PowerShell):

```
irm https://raw.githubusercontent.com/hkfe/h7/staging/packaging/install/install.ps1 | iex
```

The script asks three things, each with its default shown: the channel (the latest stable release, the nightly build, or a build from source), the folder (`~/.h7`), and whether to put its `bin` on your `PATH`. It then downloads the archive for your machine, refuses it if its SHA-256 does not match `SHA256SUMS`, installs it, and ends with where H7 went and what to run next.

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

The uninstall asks first (not with `--yes`), then stops `h7-server`, removes the folder, chats, settings and plugins included, and takes its `bin` off your `PATH`. It removes only a folder that holds an H7 install.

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

It builds into `~/.h7/versions/<version>-<commit>/`, points `~/.h7/bin` at it and records the install in `~/.h7/install.json`. On Windows it asks before adding `bin` to your user `PATH` (`--yes` adds it, `--no-path` leaves it alone); open a new terminal afterwards. A program started before the install keeps the PATH it started with: VS Code's terminals find `h7` only once VS Code (every window) is restarted, and the same goes for app launchers. The installer checks the PATH a new terminal gets and says which `h7` it runs. Elsewhere it prints the line to add to your shell's startup file.

- `--home PATH` installs into another home (or set `H7_HOME`).
- `--clone PATH` builds another clone.
- Run on its own, `install.py` clones h7 into `~/.h7/src` first.

Stop a running H7 (`h7 stop`) before installing over it.

## Next

[Your first thread](first-thread.md), then [Keys](keys.md).
