---
title: Migrating from v1
order: 6
description: Move a 0.4 plugin to the 0.5 API with h7 plugin migrate, then finish the TODOs.
---

H7 0.5 has a new plugin API, and it is a clean break: plugin API 1.x code does not load on 0.5. `/plugins` lists such a plugin as `needs-migrate`, `h7 plugin list` marks it `needs migrate`, and the problem `h7/needs_migrate` tells you to run the codemod. H7 says so once per plugin, in a notice and in `server.log`, and starts as usual. A loose script (`~/.h7/scripts/name.luau`) is v1 code too: move it to `name/init.luau` first, since the codemod takes a folder.

## What H7 does with your old plugins

On the first start of 0.5 on a 0.4 home:

- `~/.h7/scripts/` moves to `~/.h7/scripts.v1/`, untouched, and the new defaults install in its place. A default you had removed stays removed.
- If you had edited one of the defaults, a notice names it: your edits stay in `scripts.v1/<name>`.
- Your own v1 plugins stay in `scripts.v1/` too, and one notice lists them: run the codemod on each, then move it back. Your own v2 plugins stay where they were.
- Settings under `[plugins.<name>]` in `config.toml` keep their values where the setting kept its name. The old top-level `[<name>]` tables are no longer read, and one notice lists them.
- Each kept default imports its v1 store on its first load.
- Trust for folder plugins (`.h7/scripts`) is dropped. A folder can still recommend a plugin; you install it as a user plugin.
- If `~/.h7/scripts` is a link (into a dotfiles folder, say), the link itself becomes `scripts.v1` and a new `scripts/` folder takes the defaults: what it links to is left as it is.
- If `scripts/lock.json` is missing or does not parse, the folders named as a 0.4 default are taken for 0.4's defaults, and a notice says so.

### Going back to 0.4

No 0.4 release undoes the upgrade: 0.4 would find the 0.5 defaults in `scripts/` and never read `scripts.v1/`. To go back by hand:

1. Stop H7 (`h7 stop`).
2. Delete what is in `~/.h7/scripts/` and move what is in `~/.h7/scripts.v1/` back into it (if `scripts.v1` is a link, delete the `scripts` folder and rename the link to `scripts`).
3. Delete `~/.h7/v2-home`.
4. Install 0.4.1 again (`h7 update --rollback` goes back to the version before, or use the 0.4.1 installer).

Trust for folder plugins does not come back: trust each folder again when 0.4 asks. Your chats, config and plugin stores are as 0.4 left them; whatever 0.5 plugins kept in their new stores is not read by 0.4.

## Run the codemod

```
h7 plugin migrate path/to/myplugin
```

It does the mechanical part and marks the rest with `-- TODO(migrate): ...`, then prints every TODO by file and line. The result does not pass `h7 plugin check` until the TODOs are done.

It moves `init.luau` to `src/init.luau`, writes a schema 3 `plugin.toml` with `[services]` worked out from your permissions and the calls it found, adds `--!strict`, and writes stub `tests/basic.spec.luau`, `README.md` and `CHANGELOG.md` files.

## What changes

| v1 | v2 |
| --- | --- |
| `h7.on("turn_ended", fn(event, ctx))` | `Sessions.TurnEnded:Connect(function(session, result) ... end)` |
| `h7.on("*")` | no wildcard: connect the signals you need, or bind live values |
| `h7.command(name, desc, fn(args, ctx))` | `Input:Command{Name, Description, Run = function(inv) ... end}`, with `inv.Args` |
| `h7.key(k, desc, fn)` | `Input:Map{Action, Keys, Desc, Run}`, plus `[keys.<action>]` in the manifest |
| `ctx.status(spans, nil, {slot})` | `UI:Segment{Bar, Render}` returning `UI.Text` nodes |
| `ctx.list`, `ctx.popup`, `ctx.screen` | `UI:Float` or `UI:Screen` with `UI.List` or `UI.Table` |
| `ctx.label(id, text, style)` | a `label` decoration: `UI:Decorate{Place = "label"}` |
| `ctx.notify` | `UI:Toast(inv.Window, ...)` or `UI:Notice(session, ...)` |
| `h7.store.get` and `set` | `Storage:GetStore("default")`, declared in `[storage.stores.default]` with a schema |
| `h7.after`, `h7.every`, `h7.now_ms` | `Tasks:Delay`, `Tasks:Every`, `Tasks:Now` |
| `h7.run`, `h7.http.*`, `h7.complete` | `Exec:Run`, `Net:*`, `Model:Complete` |
| `h7.os.notify`, `h7.presence.*` | `Notify:Send`, `Presence:Connect` |
| `h7.config("x")`, `h7.settings.x` | `Settings:Bool("x")`, `:Number`, `:String`, `:List` |
| `h7.backends()`, `session:new_thread{backend, name}` then `ctx.action("open_session", id)` | `Backends.All:Get()`, and `inv.Window:SwitchBackend(session, backend, { Name = name })`, which opens the new thread too |
| `h7.plugins.list()`, `.stats()`, `.log(name)`, `.health(name)`, `.enable(name, on)` (the `manage` permission) | `Plugins.All:Get()`, `Plugins:Costs()`, `Plugins:Log({ Plugin = name })`, `Plugins:Health(name)`, `Plugins:Enable(name, on)`, with `plugins = { scopes = ["manage"] }`, which only Official plugins hold |
| `h7.require("other")` | `Plugins:Get("other")` plus `[dependencies]`; your own modules are `require("./x")` |
| `"#rrggbb"` colours | theme tokens such as `accent` or `warn`; the codemod suggests the nearest |

## From the 0.5 UI

H7 0.6 replaces the 0.5 surfaces with mounts (spec 9.6): a plugin mounts a tree of fixed components in a slot, and every client draws it in its own look. [Reactive UI](reactive-ui.md) explains it. A 0.5 UI call does not load on 0.6:

| 0.5 | 0.6 |
| --- | --- |
| `UI:Screen{Id, Render}` | `UI:Mount{Id, Slot = "screen", Show = "listed" \| "now" \| "idle", Render}` |
| `UI:Float{...}`, `UI:Split{...}` | a `screen` mount with `Show = "now"`, or a `sidebar` mount |
| `UI:Segment{Bar = "status", Render}` | `UI:Mount{Slot = "status", Order, Render}` |
| `UI:Toast(win, text)`, `UI:Notice(session, text)` | `UI:Mount{Slot = "toast", Render}`; a `card` mount with `Target` for a line in a thread |
| `UI:Decorate{Place, ...}` | `UI:Mount{Slot = "decoration", Target, At, Render}` |
| `UI:SetWorkingWords(words)` | `UI:Words(id, {Label, Words})`, which the person picks in their client |
| `Theme:Register{...}`, `Theme:Use` | `UI:Palette(id, {Label, Colors})`, which the person picks in their client |
| `Theme:SetMotion` | none: animation is the client's own |
| `UI.Column`, `UI.Box`, `UI.Spacer` | `UI.Stack`, `UI.Row` (no sizes or gaps) |
| `UI.TextField`, `UI.NumberField` | `UI.Input` |
| `UI.Spinner`, `UI.Time`, `UI.KeyHint`, `UI.Diff` | none: `UI.Progress` or `UI.Text` |
| `Color = "t3"`, `Bg = ...`, `Width`, `Height`, `Grow`, `Gap` | `Tone = "dim"` and the like; no colour, size or position props |
| `Render(scope, win, props)` per window | `Render(scope)` once for every client: there is no window |

The new components are `Split`, `Scroll`, `Chart`, `Grid`, `Divider` and `Button`.

## Finishing by hand

The TODOs the codemod cannot do for you are mostly about state and UI:

- **Bind values instead of polling.** v1 code often redrew a status on every event. In v2, read live values (`session.State`, `Git:Watch(folder)`) with `use` inside the render function, and delete the event handlers that only redrew. See [Reactive UI](reactive-ui.md).
- **Give each store a schema** and a version. A store that changes shape later gets a migration with `Storage:Migrate`.
- **Settings of other plugins** are no longer readable. Ask the other plugin to export what you need.
- **Declare the why.** Each sensitive service in `[services]` takes a `why`, shown in the install prompt. Keep it short and concrete.
- **Write a real test.** The stub spec only starts the plugin and checks that it reports no problem: it fails while a v1 call left in the code runs at load, but it tests nothing the plugin does. [Testing](testing.md) shows how to drive it.

When `h7 plugin check` and `h7 plugin test` pass, the plugin loads on 0.5 and does what your specs test. To share it, see [Publishing](publishing.md).
