---
title: Plugins
order: 5
description: The default plugins, the library, h7 plugin, and the services a plugin asks for.
---

Plugins are Luau programs the server runs, each in its own sandbox. They add commands, keys, status segments, panels and full-window screens. Each one lists the services it uses, and H7 shows you that list before you install it. Plugins live in `~/.h7/scripts/<name>/`, and the server reloads one when a file changes. A plugin's error never stops H7: `/plugins` shows it, with the plugin's log. A chat folder's own `.h7/scripts` no longer load: H7 tells you once.

## The defaults

H7's own look and its everyday tools are twenty plugins, all on from the start. They ship inside `h7-server`, which installs them on first run into `~/.h7/scripts/<name>/`, where you can edit or remove them.

| Plugin | What it does |
| --- | --- |
| `agents` | `ctrl+b` the threads list, `ctrl+t` the plan, and live subagent cards in the chat |
| `approvals` | deny and ask lists for tool approvals, on top of H7's own rules; both are empty until you fill them |
| `autotitle` | names each chat from what it is about |
| `backend` | `/backend`: start a new thread on another coding agent ([Agents](agents.md)) |
| `chats` | `/clear`, `/resume`, `/rename`, `/pin`, `/unpin` |
| `dispatch` | `/dispatch <what went wrong>`: files an issue about H7 on GitHub and has an agent of yours fix it |
| `fork` | `/fork [name]`: branch this thread into a new chat |
| `git` | the folder's git branch, changed files, and commits to push and pull, at the top right |
| `groups` | threads grouped by repository, folder or tag: `/group`, `/tag` |
| `manager` | `/plugins`: every plugin, its state, costs, log and health; turn plugins on or off |
| `models` | `/model` and `/mode` |
| `motion` | timings, easings and named animations |
| `notifications` | OS notifications when a thread needs you, finishes a long turn while you are away, fails, or nears a usage limit |
| `saver` | the Game of Life screensaver after five idle minutes |
| `status` | the status line: model, context, cost, tasks, usage limits, the queue and agents |
| `themes` | the colours: `ember` for a dark terminal, `ash` for a light one |
| `thinking` | a few words about each thinking block |
| `usage` | `/usage [days]`: tokens and costs by day, model, thread and plugin, and your plan's limits |
| `working` | words on the working line while Claude thinks |
| `worktrees` | `/wt`: start a thread in its own git worktree, list worktrees, remove finished ones |

In the nightly builds; not in 0.5.0: `/backend` can also change the agent of the thread you are in, and H7 offers that at a usage limit.

H7 never overwrites your edits: a new H7 updates only the defaults you have not changed. `h7 plugin remove saver` removes one, and updates do not bring it back; `h7 plugin reset-defaults [name...]` brings removed or outdated ones back (`--force` replaces your edits too). To leave one off without removing it, use `[plugins] disabled` in [config.toml](config.md).

## The library

Every other plugin is in the library, at [h7.adam.lol/plugins](https://h7.adam.lol/plugins): what each one does, the services it uses, its versions and screenshots. Use it from the shell:

```commands
h7 plugin search [text]           list the library's plugins
h7 plugin info <name>             a plugin's details
h7 plugin install <name>          install it and what it needs
h7 plugin update [name...]        update installed plugins
h7 plugin remove <name>           remove it; --purge deletes its data too
h7 plugin list                    what is installed
h7 plugin consent <name>          allow what an install left out
h7 plugin reset-defaults [name]   bring the default plugins back
```

Some of these commands need Python 3.9 or later. Installing a plugin installs what it needs first. H7 will not replace a plugin whose files you changed, or one it did not install; `h7 plugin remove --force` removes it.

In the nightly builds; not in 0.5.0:

- `/plugins` shows the library under Browse: `enter` opens a plugin's page and `i` installs it.
- `h7 plugin install` and `h7 plugin update` check the library's signature, then each plugin's hash and signature. They install nothing that fails, and nothing at all while the library cannot be read. In 0.5.0 they do not check signatures.

## Services and scopes

A plugin reaches H7 only through services: UI, Sessions, Storage, Exec, Net and the rest. Its manifest lists each service it uses, and a call to one it did not list fails. Some services go further:

- a **scope** asks for more of a service, such as Sessions' `read`, which sees what your threads do;
- a **parameter** narrows one, such as the programs Exec may run or the hosts Net may reach.

H7 asks once, before you install a plugin. The default plugins come with H7, so it does not ask about those. The install prompt says in plain words what the plugin may do: the basic services (drawing UI, adding commands and keys, keeping its own data) share one line, each other service gets its own line with its scopes and the plugin's reason, and the powerful ones (such as Exec, Agents, Approvals, History and Model) are marked. Nothing asks again while you use it. An update asks only when the new version adds a service, a scope or a parameter, and shows what changed.

`h7 plugin install` and `h7 plugin update` ask in the terminal before they write anything, and `--yes` allows without asking. Where nothing can ask, such as in a script, 0.5.0 installs the plugin without the services that need your yes, and says which. `h7 plugin consent <name>` then shows the prompt and allows them.

In the nightly builds; not in 0.5.0: an install that needs your yes and cannot ask is refused, unless you add `--yes`.

Each plugin also shows its tier: Official (H7's own), Verified (a maintainer reviewed it), Community (it passed the library's automated checks), or Unverified (a folder you load yourself with `h7 plugin dev`). [Publishing](../plugins/guide/publishing.md#tiers) has the details.

> Exec checks the program, not its arguments: a plugin allowed to run `git`, `gh` or a shell can run any command as you. Read a plugin before you install it, as you would any script.

## Writing plugins

[Writing plugins](/docs/plugins) starts with a guide that builds a plugin with a test in a few minutes, then covers reactive UI, testing, publishing to the library and editor setup. The [API reference](../plugins/api/index.md) lists every service. A plugin written for H7 0.4 does not load on 0.5: [Migrating from v1](../plugins/guide/migrating.md) moves it to the new API.
