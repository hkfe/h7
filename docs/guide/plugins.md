---
title: Plugins
order: 5
description: The default plugins, the registry, h7 plugin, and plugin permissions.
---

Plugins are Luau scripts the server runs. They add commands, hear events, bind keys, and show status segments, panels, popups and full-window screens. The server loads them from `~/.h7/scripts` and from `.h7/scripts` in a chat's folder, and reloads them when a file changes. A folder's own scripts load only once you trust the folder. A script error shows in the chat; it never stops H7.

## The defaults

H7's own look and its everyday tools are nineteen plugins, marked `default = true` in the registry. They ship inside `h7-server`, which installs them on first run into `~/.h7/scripts/<name>/`, where you can edit or remove them.

| Plugin | What it does |
| --- | --- |
| `approvals` | deny and ask lists for tool approvals, on top of H7's own rules |
| `motion` | timing tokens, easings, spinners and named animations |
| `themes` | the ember palette |
| `status` | the status line's right side: model, context, cost, tasks, agents |
| `agents` | `ctrl+b` the threads list, `ctrl+t` the plan |
| `thinking` | a few words about each thinking block |
| `git` | the folder's git branch at the top right |
| `chats` | `/clear`, `/resume`, `/rename`, `/pin`, `/unpin` |
| `fork` | `/fork [name]`: branch this thread into a new chat |
| `groups` | threads grouped by repository, folder or tag: `/group`, `/tag` |
| `search` | `/search <words>`: find any Claude chat on this computer, in any folder |
| `notifications` | OS notifications when a thread needs you, finishes a long turn while you are away, or fails |
| `models` | `/model` and `/mode` |
| `backend` | `/backend`: change this thread to another coding agent, or start a new thread on one (`--new`); offers the change at a usage limit |
| `working` | words on the working line while Claude thinks |
| `saver` | the Game of Life screensaver after five idle minutes |
| `autotitle` | names each chat from what it is about |
| `manager` | `/plugins`: every plugin, its state, costs, log and health; turn plugins on or off; `/plugins <words>` finds plugins |

H7 never overwrites your edits: a new H7 updates only the defaults you have not changed. `h7 plugin remove saver` removes one for good; `h7 plugin reset-defaults [name...]` brings removed or outdated ones back (`--force` replaces your edits too).

## Search and its index

`/search <words>` finds any Claude chat on this computer, in any folder: all words must match, the last as a prefix, and enter opens the chat. To do that it needs an index, so this is the one default plugin that keeps a copy of your chats:

- The first `/search` asks whether it may read your chats (the `history` permission below). Until you allow it, nothing is indexed.
- Once allowed, it builds a full-text index of every Claude Code chat in `<h7-home>/index/chats.sqlite` (`~/.h7/index/` by default), keeping up to 16 KB of each message's text. Nothing is sent anywhere.
- It keeps the index up to date in the background, every five minutes (`every_s` under `[plugins.search]` in `config.toml`).
- `/search purge` deletes the index and stops keeping it. The next `/search` builds it again.

## The registry

More plugins live in [`plugin-registry/`](https://github.com/hkfe/h7/tree/staging/plugin-registry). Install them from the shell, or from inside H7 with `/plugin`:

```commands
h7 plugin search [text]           list the registry's plugins
h7 plugin info <name>             a plugin's details
h7 plugin install <name>          install it and what it needs
h7 plugin update [name...]        update installed plugins
h7 plugin remove <name>           remove it
h7 plugin list                    what is installed
h7 plugin reset-defaults [name]   bring the default plugins back
```

The handler checks each plugin against the content hash in the registry's index, installs dependencies first, and records what it installed in `~/.h7/scripts/lock.json`. It will not replace or remove a plugin whose files you changed, or one it did not install, without `--force`.

## Permissions

A plugin that asks a model (`model`), shows your activity on Discord (`presence`), runs programs (`run`, only those it names), starts Claude sessions in the background (`agents`) or changes which agent a thread uses (`swap`) says so in its manifest. A plugin you install, edit or replace asks you once before it may, and your answer is kept under `[plugins.allowed]`. H7's own default plugins, as they ship, have these without asking. The exception is `history` (reading every Claude Code chat on the computer): H7 asks you once before even its own copy may use it.

`swap` lets a plugin do what [`/backend`](../backends.md#switch-backends) does: another agent takes over the thread, and its conversation is sent to that agent's provider with your next message. Until you answer, nothing changes. If you choose **Don't allow**, the plugin cannot change an agent until H7 restarts. A plugin in a project's `.h7/scripts` can never do this.

> `run` checks the program, not its arguments: a plugin allowed to run `git`, `gh` or a shell can run any command as you. Otherwise a plugin runs with the whole plugin API, so read one before you install it, as you would any script.

Writing and publishing plugins: see [CONTRIBUTING](https://github.com/hkfe/h7/blob/staging/CONTRIBUTING.md#writing-a-plugin), then the plugin API: [what is core and what is a plugin](../plugins/core-and-plugins.md), [the manifest](../plugins/manifest.md) and [the API reference](../plugins/api.md).
