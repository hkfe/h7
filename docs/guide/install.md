---
title: Install
order: 1
description: Install H7 from a release or from source, on Linux, macOS or Windows.
---

H7 needs Claude Code (`claude`) installed and signed in: it runs the real CLI underneath. Installing and updating also need Python 3.9 or newer.

## With the install script

Linux and macOS:

```
curl -fsSL https://h7.dev/install.sh | sh
```

Windows (PowerShell):

```
irm https://h7.dev/install.ps1 | iex
```

If `h7.dev` is out of reach, pipe the same script from GitHub instead: [`install.sh`](https://raw.githubusercontent.com/hkfe/h7/master/packaging/install/install.sh) or [`install.ps1`](https://raw.githubusercontent.com/hkfe/h7/master/packaging/install/install.ps1).

The script asks three things, each with its default shown: the channel (the latest stable release, the nightly build, or a build from source), the folder (`~/.h7`), and whether to put its `bin` on your `PATH`. Then it works in numbered steps, with one status word each: it finds the release, downloads the archive for your machine with `SHA256SUMS`, refuses an archive whose SHA-256 does not match, installs it as `h7 update` would, puts it on the `PATH`, and checks which `h7` a new terminal runs. A box at the end says where it went, the version and channel, the `PATH` state, and what to run next. From source it runs `install.py` (below).

To ask nothing: `sh -s -- --yes`, with the options `--channel nightly`, `--version X`, `--dir PATH`, `--from-source` and `--no-path` (`--help` lists them). On Windows: `& ([scriptblock]::Create((irm https://h7.dev/install.ps1))) -Yes`, with `-Channel`, `-Version`, `-Dir`, `-FromSource` and `-NoPath`. With no terminal to ask on, the script takes the defaults and prints plain lines; `NO_COLOR` turns the colours off. [Read the scripts](https://github.com/hkfe/h7/tree/staging/packaging/install).

To uninstall, run the script with `--uninstall` (`-Uninstall` on Windows): it asks first, then stops `h7-server`, removes the folder (chats, settings and plugins included) and takes its `bin` off your `PATH`. With `--yes` it does not ask. It removes only a folder that holds an H7 install.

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
