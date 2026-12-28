---
title: Update
order: 6
description: h7 update for release and source installs, and rolling back.
---

```commands
h7 update            update, then switch once every thread is idle
h7 update --now      update and switch at once, even during a turn
h7 update --check    only say whether there is an update
h7 update --rollback  go back to the previous version
h7 update --pre      (release installs) take pre-releases (-rc) too
h7 update --path     (release installs) put ~/.h7/bin on your PATH
```

The current and the previous version are kept; older ones are deleted.

## Installed from a release

`h7 update` asks GitHub's Releases API for the newest release (no sign-in; 60 requests an hour per address), skipping pre-releases unless `--pre` is given, which is remembered. It downloads that release's archive for your platform and `SHA256SUMS`, refuses an archive whose SHA-256 does not match, unpacks it into `~/.h7/versions/<version>/`, self-tests it (see below), then stops the server and switches `~/.h7/bin` to it.

## Installed from source

`h7 update` follows the branch the clone was on at install. It only fast-forwards: it refuses, and changes nothing, when the clone has uncommitted changes or commits the remote does not have. It builds the new version next to the running one, self-tests it (see below), then stops the server (close open H7 windows first, or they start the old server again) and switches `bin` over. The new server installs or refreshes the default plugins.

`install.py` builds uncommitted changes too, under a version name of their own (`...-dirty-<tag>`), so `h7 update` never takes that build for the commit's.

## The self-test

Before it switches, `h7 update` tries the new version while the old server keeps running: `h7-server --version` and `h7 --version` must say the same version, the version must have `h7up/__main__.py` (which `h7 update` runs), and a server started in a temporary home (never yours) must listen. A version that fails is refused with `<version> failed its self-test (...). Nothing was switched: H7 stays on <old>.` The server, `~/.h7/bin` and `install.json` are left as they were. `h7 update --rollback` and a channel change self-test the version they switch to too.

## Waiting for idle threads

After the self-test, the new version is in place but not switched to yet. `h7 update` lists the threads that run a turn or wait for an answer (an approval or a question), and waits until none is left; every open window's status line says `update <version> ready, switches when idle` meanwhile. Then it stops the server and switches. Ctrl+C stops waiting and leaves H7 on the old version; the next `h7 update` reuses the new one without downloading or building it again. `--now` stops the server at once, cutting short any turn that runs. To switch at once while an update waits, press Ctrl+C, then run the same command again with `--now` (for example `h7 update --rollback --now`): a second update waits for the first to finish. `h7 stop --when-idle` stops the server the same way, without an update.

Run from inside an H7 thread (an agent's shell tool), `h7 update` counts that thread's own turn as running, so it waits until the tool times out and switches nothing. Use `h7 update --now` there.

One update runs at a time in an H7 home. A second one says `waiting for another h7 update in <home> to finish` and waits up to 5 minutes, then gives up and changes nothing.

## After the v0.3 source move

v0.3 moved the source tree (`crates/` became `protocol/`, `server/` and `devtools/`; `tui/` became `clients/tui/`). `h7 update` from a source install handles the move. Afterwards you may delete the leftover `tui/` folder in your clone: it holds only `node_modules` and `dist`.
