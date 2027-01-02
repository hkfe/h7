---
title: Plugins
order: 5
description: The default plugins, the library, h7 plugin, and the services a plugin asks for.
---

Plugins are Luau programs the server runs, each in its own sandbox. They add commands, keys and their own UI: a tree of fixed components in a slot (a screen, a sidebar section, a status segment, a toast, a card or a line under a transcript entry), which every client draws in its own look. They can also offer palettes and working-line words for you to pick. Each one lists the services it uses, and H7 shows you that list before you install it. Plugins live in `~/.h7/plugins/<name>/`, and the server reloads one when a file changes. A plugin's error never stops H7: `/plugins` shows it, with the plugin's log. A chat folder's own `.h7/scripts` no longer load: H7 tells you once.

## The defaults

H7's own look and its everyday tools are ten plugins. They ship inside `h7-server`, which installs each one it can run into `~/.h7/plugins/<name>/` when it starts, where you can edit or remove them. `h7-server plugin defaults` lists any it held back and why.

| Plugin | What it does |
| --- | --- |
| `approvals` | deny and ask lists for tool approvals, on top of H7's own rules |
| `autotitle` | names each chat from what it is about, and renames it as the topic moves |
| `git` | the thread's git branch in the status line, with a dirty marker and ahead/behind counts |
| `manager` | the Plugins panel: every plugin, its state, its problems and its log |
| `notifications` | OS notifications when a thread needs you, finishes a long turn, or fails |
| `telemetry` | asks once, then shares an anonymous count of the tokens H7 processes (no prompts, no paths, no models) |
| `themes` | H7's palettes: ember, warm and dark, and ash, its light twin |
| `usage` | `/usage [days]`: tokens and costs by day and model, from your stored chats and H7's threads |
| `working` | playful words on the working line while an agent thinks |
| `worktrees` | `/wt` starts a thread in its own git worktree, lists worktrees and their threads, and removes finished worktrees |

Other official plugins are in the library: `discord`; `saver`, the Game of Life screensaver; `motion`, a screen showing the motion presets for plugin authors; and `dispatch`, a tool for H7's maintainers that files issues on hkfe/h7 and has a local agent fix them. H7 0.6.1 and older installed `saver`, `motion` and `dispatch` as defaults: a copy you already have stays installed (remove it with `h7 plugin remove <name>`), and a new H7 no longer updates it for you (`h7 plugin update <name>` does). `/rename`, `/pin`, `/unpin` and `/fork` are H7's own commands from 0.6.2; the `chats` and `fork` plugins that had them are retired, and a copy you still have is hidden behind the built-ins.

H7 never overwrites your edits: a new H7 updates only the defaults you have not changed. `h7 plugin remove usage` removes one for good; `h7 plugin reset-defaults [name...]` brings removed or outdated ones back (`--force` replaces your edits too). To leave one off without removing it, use `[plugins] disabled` in [config.toml](config.md).

## The library

Every other plugin is in the library, at [h7.adam.lol/plugins](https://h7.adam.lol/plugins): what each one does, the services it uses, its versions and screenshots. Inside H7, `/plugins` shows the same list under Browse, where `enter` starts installing the plugin you picked (`/plugin install <name>`). From the shell:

```commands
h7 plugin search [text]           list the library's plugins
h7 plugin info <name>             a plugin's details
h7 plugin install <name>          install it and what it needs
h7 plugin update [name...]        update installed plugins
h7 plugin remove <name>           remove it
h7 plugin list                    what is installed
h7 plugin consent <name>          allow what an install left out
h7 plugin reset-defaults [name]   bring the default plugins back
```

Installing a plugin installs what it needs first. Every plugin comes from the signed library index: H7 checks the index's signature, then each build's hash and signature, and installs nothing that fails, or anything at all while the index cannot be read. H7 will not replace a plugin whose files you changed, or one it did not install; `h7 plugin remove --force` removes it.

When a plugin version turns out to be bad, the library lists it in a signed revocation feed. H7 reads the feed at start and every 6 hours. A version the feed disables is stopped and shown as broken with the reason (`h7/plugin_revoked`); its files stay, and `/plugin update` takes the safe version when there is one. A version the feed only warns about keeps running, with the reason under it in `/plugin`. A plugin you load from a dev folder is only ever warned. `h7 plugin health` says when the feed H7 fetched did not verify, or when the one in force is out of date.

## Services and scopes

A plugin reaches H7 only through services: UI, Sessions, Storage, Exec, Net and the rest. Its manifest lists each service it uses, and a call to one it did not list fails. Some services go further:

- a **scope** asks for more of a service, such as Sessions' `read`, which sees what your threads do;
- a **parameter** narrows one, such as the programs Exec may run or the hosts Net may reach.

H7 asks once, before you install a plugin. The install prompt says in plain words what the plugin may do: the basic services (drawing UI, adding commands and keys, keeping its own data) share one line, each other service gets its own line with its scopes and the plugin's reason, and the powerful ones (Exec, Agents, Approvals, History, Model and Tools) are marked. Nothing asks again while you use it. An update asks only when the new version adds a service, a scope or a parameter, and shows what changed.

From the shell, `h7 plugin install` and `h7 plugin update` ask in the terminal before they write anything, and `--yes` allows without asking. Where nothing can ask (from a script, or with `/plugin install` inside H7), an install that needs your yes is refused unless you add `--yes`. `h7 plugin consent <name>` shows the prompt of a plugin you loaded yourself and allows what it asks.

Each plugin also shows its tier: Official (H7's own), Verified (a maintainer reviewed it), Community (it passed the library's automated checks), or Unverified (a folder you load yourself with `h7 plugin dev`). [Publishing](../plugins/guide/publishing.md#tiers) has the details.

> Exec checks the program, not its arguments: a plugin allowed to run `git`, `gh` or a shell can run any command as you. Read a plugin before you install it, as you would any script.

## Writing plugins

[Writing plugins](/docs/plugins) starts with a guide that builds a plugin with a test in a few minutes, then covers reactive UI, testing, publishing to the library and editor setup. The [API reference](../plugins/api/index.md) lists every service. A plugin written for H7 0.4 does not load on 0.5: [Migrating from v1](../plugins/guide/migrating.md) moves it to the new API.
