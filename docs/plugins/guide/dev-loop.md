---
title: The dev loop
order: 7
description: Load a plugin from your own folder, and H7 reloads it each time you save.
---

A plugin you are writing runs from its own folder, not from the library. List the folder in `config.toml` and H7 loads it at start, then reloads it each time you save a file in it.

## Dev folders

`config.toml` is in H7's home folder (`~/.h7/config.toml`). Add your folders under `[plugins]`:

```toml
[plugins]
dev = ["~/code/my-plugin", "plugins/other"]
```

Each folder holds one plugin, with its `plugin.toml` at the top. `~` is your home folder (your user folder on Windows). A relative path is relative to `config.toml`'s folder. H7 reads the list when the server starts: restart it after you change the list.

A dev folder's plugin is Unverified and gets no secrets. When it has the same name as an installed plugin, the dev folder's copy runs in its place.

## Reload on save

H7 looks at each dev folder ten times a second. When a file changes, it waits until nothing has changed for 200 ms, then reloads the plugin, as `/plugin reload <name>` does. Saving several files at once reloads once.

Names that start with `.` are not watched, so `.git` and editor swap files never cause a reload.

What survives a reload:

| Kept | Lost |
| --- | --- |
| the plugin's stores and saved settings | the VM: every local and module value |

## When a save breaks it

When `plugin.toml` no longer reads, the reload stops the running copy and does not start it again. `/plugin` shows the plugin as `broken` with its code, such as `h7/manifest_invalid`, and the message names the problem. `server.log` has the same line. Fix the file and save: the next reload starts it.

An error in your Luau code stops the plugin at load, as any plugin error does: `/plugin log <name>` shows the error with its line. Saving a fix reloads it.

## Renaming

The reload loads the plugin under the name it had when H7 started. When you change `name` in `plugin.toml`, the plugin is listed as broken until you restart H7.
