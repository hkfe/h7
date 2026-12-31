---
title: Your first plugin
order: 1
description: Make a plugin with a command and a status segment, test it, and run it in H7.
---

> On H7 0.6 a plugin shows things with `UI:Mount` in a slot (`status`, `toast`, `sidebar` and more), not with `UI:Segment` or `UI:Toast`: see [Reactive UI](reactive-ui.md) and [Migrating](migrating.md) (From the 0.5 UI). This walkthrough still shows the 0.5 calls, and moves to 0.6 with the 0.6 test harness.

This guide builds `turns`: a `/turns` command that says how many turns the current thread has finished, and a status segment that shows the same count. It takes about ten minutes.

## Make the folder

```
h7 plugin new turns --with ui
cd turns
```

This writes the fixed layout. `h7 plugin check` refuses any other file, so you never have to guess where things go:

```
turns/
  plugin.toml            the manifest
  src/init.luau          the entry point
  src/greet.luau         a module the starter code uses
  tests/turns.spec.luau  at least one spec
  README.md              what it does, its commands, keys and settings
  CHANGELOG.md           an entry per version
  assets/                screenshots (a plugin with UI needs one to publish)
  .luaurc  .vscode/      editor settings, never packaged
  .gitignore             leaves out out/, where builds go
```

The scaffold is a small working plugin that says hello. This guide replaces `plugin.toml`, `src/init.luau` and `tests/turns.spec.luau` with the files below, and nothing uses `src/greet.luau` after that, so delete it.

## The manifest

`plugin.toml` says who the plugin is and which services it uses. Each service is a permission: H7 lists them before you install a plugin, and a call to a service the manifest does not declare fails with `h7/service_undeclared`.

```toml
schema = 3
name = "turns"
version = "0.1.0"
description = "Counts the turns each thread has finished"
authors = ["you"]
license = "MIT"
categories = ["status"]

[h7]
min = "0.5.0"

[services]
ui = "^2.0"
input = "^2.0"
sessions = { version = "^2.0", scopes = ["read"], why = "counts each thread's turns" }
storage = "^2.0"

[load]
eager = true

[commands.turns]
description = "How many turns this thread has finished"

[storage.stores.turns]
scope = "thread"
version = 1
record = true
schema = { count = "number" }
```

- `[services]` asks for a version range per service. `sessions` needs the `read` scope to see threads, and `why` is shown in the install prompt.
- `[load] eager = true` loads it at start, because a status segment is always on screen. A plugin without one can be lazy instead: `on = ["command:turns"]` loads it the first time someone runs `/turns`.
- Commands are declared in the manifest, so `/` lists `/turns` before the plugin has loaded.
- The store keeps one count per thread, so it survives a restart. A thread store is keyed by the thread's chat, so a new thread has no value until its agent starts: `Get` and `Watch` read nil, and a write gives `false` and `h7/store_no_chat`. The [Storage reference](../api/storage.md) lists every key of `[storage.stores.<name>]` and the errors.

## The code

`src/init.luau` runs once when the plugin loads. `h7` is the only global; everything else comes from `h7:GetService`.

```luau
--!strict
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Sessions = h7:GetService("Sessions")
local Storage = h7:GetService("Storage")

type Count = { count: number }
local turns = Storage:GetRecord<<Count>>("turns")

local function label(count: number): string
	return if count == 1 then "1 turn" else `{count} turns`
end

-- Each finished turn adds one to its thread's count.
Sessions.TurnEnded:Connect(function(session: Session, _result: TurnResult)
	turns:Update(session, function(old: Count?): Count?
		return { count = (if old then old.count else 0) + 1 }
	end)
end)

Input:Command({
	Name = "turns",
	Description = "How many turns this thread has finished",
	Run = function(inv: Invocation)
		if not inv.Session then
			UI:Toast(inv.Window, "No thread in this window")
			return
		end
		local found = turns:Get(inv.Session)
		UI:Toast(inv.Window, label(if found then found.count else 0))
	end,
})

-- The status line's right side: the count for the window's thread. It
-- follows the window when it switches threads, and each new turn.
UI:Segment({
	Id = "count",
	Bar = "status",
	Order = 50,
	Render = function(scope: Scope, win: Window): Rendered
		local text = scope:Computed(function(use: Use): string
			local session = use(win.Session)
			if not session then
				return ""
			end
			local found = use(turns:Watch(session))
			return if found then label(found.count) else ""
		end)
		return UI.Text({ Text = text, Color = "t2" })
	end,
})
```

The segment's `Render` runs once per window. After that, `text` recomputes on its own whenever something it read with `use` changes, and only the changed text goes to the client. [Reactive UI](reactive-ui.md) explains how.

## A test

Specs run headless in a harness that fakes every service. `tests/turns.spec.luau`:

```luau
--!strict
-- tests/turns.spec.luau
describe("turns", function()
	it("counts finished turns per thread", function()
		local h = H7Test.new()
		local a = h:Session({ Cwd = "/repo" })
		local win = h:Window({ Session = a })
		h:Start()
		expect(win:Bar("status")):toBe("")

		h:Fire("Sessions.TurnEnded", a, { IsError = false, Interrupted = false })
		h:Fire("Sessions.TurnEnded", a, { IsError = false, Interrupted = false })
		expect(win:Bar("status")):toBe("2 turns")

		win:Command("/turns")
		expect(win.Toasts[1]):toBe("2 turns")
	end)

	it("keeps the count after a restart", function()
		local h = H7Test.new()
		local a = h:Session({ Cwd = "/repo" })
		local win = h:Window({ Session = a })
		h:Start()
		h:Fire("Sessions.TurnEnded", a, { IsError = false, Interrupted = false })
		h:Restart()
		expect(win:Bar("status")):toBe("1 turn")
	end)
end)
```

[Testing](testing.md) covers the harness: fake sessions, windows, the clock and the mocks.

## Check, test and try it

```
h7 plugin check          types, style, lint and the manifest
h7 plugin test           runs tests/*.spec.luau
h7 plugin play           a sandboxed H7 with this plugin and a fake Claude
h7 plugin dev .          loads it into your own H7, reloading on save
```

`h7 plugin check` is strict: every file starts with `--!strict` and must have no type errors. It uses the Luau tools in `~/.h7/tools` and installs them there the first time (pinned versions, checked against the hashes H7 ships). On a machine without network, `h7 plugin tools --offline <dir>` installs them from their release archives; until then the check fails its type, style and lint stages and says so. `h7 plugin check --no-fetch` downloads nothing and skips those stages with a warning. Set up your editor with [Editors](editors.md) to see the same errors as you type.

When it does nothing, `/plugin log turns` shows its `print` lines, its errors and any call H7 refused it, with the fix, and `/plugin` lists each refused tool under the plugin with its count. From 0.6.0, `h7 debug --kind plugin --since 5m` shows its entries and the calls it made in the last 5 minutes. [Debugging](../../guide/debugging.md#my-plugin-s-command-does-nothing) walks through it.

When it works, [Publishing](publishing.md) puts it in the library.
