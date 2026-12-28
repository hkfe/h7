---
title: Update
order: 6
description: h7 update for release and source installs, nightly builds, and rolling back.
---

```commands
h7 update                    update, then switch once every thread is idle
h7 update --check            only say whether there is an update
h7 update --now              update and switch at once, even during a turn
h7 update --rollback         go back to the previous version
h7 update --channel nightly  (release installs) follow the nightly builds
h7 update --channel stable   (release installs) go back to the releases
h7 update --pre              (release installs) take pre-releases (-rc) too
h7 update --path             (release installs) put ~/.h7/bin on your PATH
```

The current and the previous version are kept; older ones are deleted. `--rollback` switches between those two.

H7 from Homebrew, Scoop, winget, a `.deb` or Docker is updated by its package manager: there, `h7 update` changes nothing and names the command to run.

## Installed from a release

`h7 update` asks GitHub for the newest release (no sign-in; GitHub allows 60 requests an hour per address). It downloads the archive for your machine and refuses it if its SHA-256 does not match `SHA256SUMS`. Then it tests the new version, stops the server and switches `~/.h7/bin` to it.

The channel you pick is remembered. The nightly build is made from `staging` every night and may be broken. `h7 update -h` lists every option.

## Installed from source

`h7 update` follows the branch the clone was on at install. It only fast-forwards: it refuses, and changes nothing, when the clone has uncommitted changes or commits the remote does not have. It builds the new version next to the running one, tests it, then stops the server and switches.

`install.py` builds uncommitted changes too, under a version name of their own (`...-dirty-<tag>`).

## The self-test

Before it switches, `h7 update` starts the new version in a temporary home (never yours) while the old server keeps running. A version that fails is refused with `<version> failed its self-test (...). Nothing was switched: H7 stays on <old>.` A rollback and a channel change test the version they switch to as well.

## Waiting for idle threads

`h7 update` lists the threads that run a turn or wait for an answer (an approval or a question), and waits until none is left. Every open window's status line says `update <version> ready, switches when idle` meanwhile. Then the server stops and `~/.h7/bin` switches. Close the open windows and run `h7` to start the new version.

- **To stop waiting**, press Ctrl+C. H7 stays on the old version, and the next `h7 update` reuses the download or build.
- **To switch at once**, press Ctrl+C, then run the same command with `--now`. This cuts short any running turn.
- **From inside an H7 thread** (an agent's shell tool), `h7 update` waits for that thread's own turn, so it never switches. Use `h7 update --now` there.

One update runs at a time in an H7 home. A second one waits up to 5 minutes, then gives up and changes nothing.

`h7 stop --when-idle` stops the server the same way, without an update.

## From 0.4 to 0.5

The first start of 0.5.0 upgrades your H7 home. Your chats and `config.toml` stay, but plugins written for 0.4 no longer load: they are moved, untouched, to `~/.h7/scripts.v1/`. If you wrote one, see [Migrating from v1](../plugins/guide/migrating.md). That page also says how to go back to 0.4, which takes a few steps by hand.
