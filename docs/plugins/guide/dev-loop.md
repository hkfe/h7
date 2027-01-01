---
title: The dev loop
order: 7
description: Load a plugin from your own folder, and H7 reloads it each time you save.
---

A plugin you are writing runs from its own folder, not from the library. Run `h7 plugin dev` in the folder, or list the folder in `config.toml`, and H7 loads it, then reloads it each time you save a file in it.

## h7 plugin dev

```sh
h7 plugin dev ~/code/my-plugin
```

With no folder it loads the one you are in. H7 starts the server if none runs, loads the plugin, and the command stays open. It prints what each reload did:

- the plugin's state when it changes: running, waiting for what loads it, broken with its code, or stopped with its problem and what happens next;
- each new line of the plugin's log: what `h7 plugin check` finds in the folder, why the plugin loaded, its own lines, its faults, and the calls the Warden refused it.

Press Ctrl+C to stop. The plugin stops and the folder is taken out; an installed plugin of the same name starts again. Nothing is written to `config.toml`: a folder added this way is loaded until the command ends or the server stops.

When the folder is already loaded, by another `h7 plugin dev` or by `[plugins] dev` in `config.toml`, the command says so and prints the same lines, but Ctrl+C leaves the folder loaded: only the command that added it takes it out. Reading the log never restarts a plugin that keeps failing.

Only the command line on your own computer may add a folder. It is paired with `plugins:dev`, which no window, paired device or plugin holds.

## h7 plugin fork

```sh
h7 plugin fork git ~/code/git
```

This copies the installed `git` plugin into `~/code/git` (with no folder, into `./git`), then runs that folder as `h7 plugin dev` does. The folder must not exist yet, or be empty. Change the files and each save reloads the fork.

The fork records where it came from in `.h7-fork.toml`: the plugin's name, the version you had installed, and its `repository` when its `plugin.toml` names one. `h7 plugin check` and `h7 plugin pack` skip that file.

While the fork runs, the installed copy is stopped and the fork runs in its place. The fork is a dev plugin: Unverified, with no secrets, and what you agreed to for the installed copy does not carry over. H7 asks you again the first time the fork needs each permission, and remembers your answers until the fork is taken out. Press Ctrl+C to take the fork out: the installed copy starts again, as you left it. Your changes stay in the folder; `h7 plugin dev ~/code/git` runs the fork again.

## Dev folders

`config.toml` is in H7's home folder (`~/.h7/config.toml`). Add your folders under `[plugins]`:

```toml
[plugins]
dev = ["~/code/my-plugin", "plugins/other"]
```

Each folder holds one plugin, with its `plugin.toml` at the top. `~` is your home folder (your user folder on Windows). A relative path is relative to `config.toml`'s folder. H7 reads the list when the server starts: restart it after you change the list.

A dev folder's plugin is Unverified and gets no secrets. When it has the same name as an installed plugin, the dev folder's copy runs in its place.

## Reload on save

H7 looks at each dev folder ten times a second. When a file changes, it waits until nothing has changed for 200 ms, then reloads the plugin, as `/plugin reload <name>` does. Saving several files at once reloads once. Each reload writes to the plugin's log which folder changed and what `h7 plugin check` finds in it, so `/plugin log <name>` shows them too.

Names that start with `.` are not watched, so `.git` and editor swap files never cause a reload.

What survives a reload:

| Kept | Lost |
| --- | --- |
| the plugin's stores and saved settings | the VM: every local and module value |

## When a save breaks it

When `plugin.toml` no longer reads, the reload stops the running copy and does not start it again. `/plugin` shows the plugin as `broken` with its code, such as `h7/manifest_invalid`, and the message names the problem. `server.log` has the same line. Fix the file and save: the next reload starts it.

An error in your Luau code stops the plugin at load, as any plugin error does: `/plugin log <name>` shows the error with its line. Saving a fix reloads it.

## Renaming

The reload loads the plugin under the name it had when H7 started, or when `h7 plugin dev` loaded it. When you change `name` in `plugin.toml`, the plugin is listed as broken until you restart H7, or stop `h7 plugin dev` and run it again.
