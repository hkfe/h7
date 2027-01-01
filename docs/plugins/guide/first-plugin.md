---
title: Your first plugin
order: 1
description: Make a plugin with a command that replies, asks and notes, test it, and run it in H7.
---

This guide builds `tally`: a `/tally` command that counts. `/tally` adds one and replies with the count. `/tally reset` asks you first, then starts again from 0. Every tenth count shows a short note. It is plugin API 3, the API of H7 0.6, and takes about ten minutes.

## Make the folder

```
h7-server plugin new tally
cd tally
```

This writes the fixed layout. `plugin check` refuses any other file, so you never have to guess where things go:

```
tally/
  plugin.toml            the manifest
  src/init.luau          the entry point
  src/greet.luau         a module the starter code uses
  tests/tally.spec.luau  at least one spec
  README.md              what it does, its commands, keys and settings
  CHANGELOG.md           an entry per version
  .luaurc                editor settings, never packaged
  .vscode/settings.json  points luau-lsp at types/, never packaged
  types/                 editor types (plugin types writes them), never packaged
  .gitignore             leaves out out/, where builds go, and types/
```

The scaffold is a small working plugin that says hello. This guide replaces `plugin.toml`, `src/init.luau` and `tests/tally.spec.luau` with the files below. Nothing uses `src/greet.luau` after that, so delete it.

## The manifest

`plugin.toml` says who the plugin is and which services it uses.

```toml
# plugin.toml
schema = 4
name = "tally"
version = "0.1.0"
description = "Counts with /tally, and asks before it starts again"

[h7]
min = "0.6.0"

[services]
input = "^3.0"
ui = "^3.0"

[load]
on = ["command:tally"]

[commands.tally]
description = "Adds one to the tally: /tally, or /tally reset to start again"

[errors.bad_args]
title = "/tally takes nothing, or reset"
message = "/tally takes nothing, or reset, not {args}"
next = "run /tally to add one, or /tally reset to start again"
class = "input"
severity = "warn"
fixer = "person"
fields = ["args"]
```

- `schema = 4` is plugin API 3. H7 0.6 refuses `schema = 3` (plugin API 2): `h7-server plugin migrate` moves such a folder over.
- `[services]` asks for a version range per service. Each service a plugin declares gives it that service's basic scopes. A scope that changes something, such as `git`'s `write`, must be listed: `git = { version = "^1.0", scopes = ["write"], why = "adds worktrees" }`. H7 shows `why` when it asks you to agree. The [API reference](../api/index.md) lists every service, its scopes and what each one asks.
- `input` and `ui` run inside the plugin, so their basic scopes are all this plugin needs.
- `[load] on` loads the plugin the first time someone runs `/tally`. Commands are declared in the manifest, so `/` lists `/tally` before the plugin has loaded.
- `[errors.bad_args]` declares the plugin's one error code, `tally/bad_args`. Its `class` says what kind of failure it is: `input`, the request was wrong. `fixer = "person"` says the person who typed it can fix it, with `next`. `{args}` is filled from the error's fields. [Manifest: Errors](../manifest.md#errors) lists every key, and `h7 explain tally/bad_args` prints the code once the plugin is installed.

## The code

`src/init.luau` runs once when the plugin loads. `h7` is the only global; everything else comes from `h7:GetService`.

```luau
--!strict
-- src/init.luau
local Input = h7:GetService("Input")
local UI = h7:GetService("UI")

local count = 0

local function said(n: number): string
	return `{n} so far`
end

-- The handler's return value is its reply, in the window that ran it.
Input:Command("tally", function(inv: Invocation): ReplySpec?
	if inv.Args == "" then
		count += 1
		if count % 10 == 0 then
			-- A short note that goes away on its own.
			UI:Notify(`The tally reached {count}`, { Tone = "ok" })
		end
		return said(count)
	end
	if inv.Args ~= "reset" then
		-- Fails with the code plugin.toml declares, so the window shows its
		-- message and next step.
		inv:Fail(h7:Error("bad_args", { args = inv.Args }))
		return nil
	end
	-- Ask waits for the answer, so this reply comes after it.
	local answer = inv:Ask({ Form = "confirm", Question = `Start again from 0? The tally is {count}.` })
	if not answer.Ok then
		return `Kept at {count}`
	end
	count = 0
	return { Text = "Started again from 0", Tone = "ok" }
end)
```

A plugin answers the person with intents. H7 sends each one to the window that ran the command, and each client shows it its own way:

| Want | Use |
|---|---|
| Answer the person who ran your command | the handler's return value, or `inv:Reply` from a task that runs later |
| A short, passing note | `UI:Notify` |
| Something that stays until it is resolved | `Notices:Raise` |
| Say the command failed, with a code | `inv:Fail(h7:Error(...))` |
| A question you need answered | `inv:Ask` or `UI:Ask` |
| Show one of your views | `inv:Open("panel.<id>")` or `UI:Open` |

The count lives in the plugin, so a reload starts it at 0. The [Storage service](../api/storage.md) keeps data across restarts.

## A test

Specs run headless against a fake H7. They call the plugin as a window would, and read back what it sent. `tests/tally.spec.luau`:

```luau
--!strict
-- tests/tally.spec.luau
local function lastReply(h: any): any
	local replies = h:Replies()
	return replies[#replies]
end

local function sent(h: any, kind: string): { any }
	local found = {}
	for _, intent in h:Intents() do
		if intent.Kind == kind then
			table.insert(found, intent)
		end
	end
	return found
end

describe("/tally", function()
	it("adds one each time and replies to the window", function()
		local h = H7Test.new()
		h:Start()
		h:Command("tally")
		h:Command("tally")
		local reply = lastReply(h)
		expect(reply.Text):toBe("2 so far")
		expect(reply.To):toBe("window")
	end)

	it("notes every tenth count", function()
		local h = H7Test.new()
		h:Start()
		for _ = 1, 10 do
			h:Command("tally")
		end
		local notes = sent(h, "notify")
		expect(#notes):toBe(1)
		expect(notes[1].Note.Text):toBe("The tally reached 10")
	end)

	it("asks before it starts again", function()
		local h = H7Test.new()
		h:Start()
		h:Command("tally")
		h:Command("tally", "reset")
		local ask = sent(h, "ask")[1]
		expect(ask.Ask.Question):toBe("Start again from 0? The tally is 1.")
		h:Answer(ask, "yes")
		expect(lastReply(h).Text):toBe("Started again from 0")
		h:Command("tally")
		expect(lastReply(h).Text):toBe("1 so far")
	end)

	it("keeps the count when the answer is no", function()
		local h = H7Test.new()
		h:Start()
		h:Command("tally")
		h:Command("tally", "reset")
		h:Answer(sent(h, "ask")[1], "no")
		expect(lastReply(h).Text):toBe("Kept at 1")
	end)

	it("fails with its own code on anything else", function()
		local h = H7Test.new()
		h:Start()
		h:Command("tally", "twice")
		local reply = lastReply(h)
		expect(reply.Code):toBe("tally/bad_args")
		expect(reply.Text):toBe("/tally takes nothing, or reset, not twice")
		expect(reply.Next):toBe("run /tally to add one, or /tally reset to start again")
	end)
end)
```

[Testing](testing.md) covers the harness.

## Check, test and try it

```
h7-server plugin check --strict
h7-server plugin test
```

`plugin check` reads the manifest and the code together. It finds each call your code makes, such as `Git:AddWorktree`, and checks the call exists and that a scope you hold allows it. When one does not, it names the scope to add. `--strict` also fails a plugin this H7 cannot start.

To try it in your own H7, list the folder under `[plugins] dev` in `config.toml`: H7 loads it and reloads it each time you save. [The dev loop](dev-loop.md) explains how.

When it does nothing, `/plugin log tally` shows its `print` lines, its errors and any call H7 refused it, with the fix, and `/plugin` lists each refused tool under the plugin with its count. From 0.6.0, `h7 debug --kind plugin --since 5m` shows its entries and the calls it made in the last 5 minutes. [Debugging](../../guide/debugging.md#my-plugin-s-command-does-nothing) walks through it.

When it works, [Publishing](publishing.md) puts it in the library.

## Every plugin command

<!-- plugin commands: written from VERBS in server/h7-server/src/plugin_cmd/mod.rs -->

| Command | What it does |
|---|---|
| `h7-server plugin new <name> [--dir <parent>]` | a new plugin folder that passes plugin check |
| `h7-server plugin check [--json] [--strict] [dir...]` | checks the manifest, layout, docs, scopes and calls, and whether this H7 can start it (--strict: a plugin this H7 cannot start is an error) |
| `h7-server plugin test [dir] [--json] [-k <text>]` | runs tests/*.spec.luau against a fake H7 (-k: only the cases whose name contains the text) |
| `h7-server plugin dry-run [dir] [--json]` | runs the plugin dry on a fake H7's scratch thread and lists the calls it would make that are not reads; none is done |
| `h7-server plugin migrate [dir] [--json]` | moves a plugin API 2 folder (schema = 3) to plugin API 3 and lists what is left to do |
| `h7-server plugin types [dir]` | writes the plugin's Luau types for editors into types/: its settings, stores, dependency exports, hook points and error codes, and H7's shipped types; check writes them again |
| `h7-server plugin pack [dir] [--out <dir>] [--json]` | the registry build of a plugin folder |
| `h7-server plugin publish [dir] --dry-run [--out <dir>]` | the build and the unsigned marketplace.json CI makes for it; you publish by pull request |
| `h7-server plugin defaults [--json] \| --reset [--home <dir>] [name...]` | the default plugins this H7 ships, or installs removed ones again |
| `h7-server plugin fork <name> [dir] [--home <dir>]` | copies an installed plugin into a folder you change and records its upstream in .h7-fork.toml; h7 plugin fork then runs it as h7 plugin dev does |

These H7 0.5 commands are gone:

| Command | Instead |
|---|---|
| `h7-server plugin install` | install and update with /plugin in a client; the server asks before it installs |
| `h7-server plugin update` | install and update with /plugin in a client; the server asks before it installs |
| `h7-server plugin consent` | install and update with /plugin in a client; the server asks before it installs |
| `h7-server plugin dev` | run h7 plugin dev on the folder, or list it under [plugins] dev in config.toml: H7 loads it and reloads it on save |
| `h7-server plugin play` | run h7-server plugin test, or load the folder as a dev folder |
| `h7-server plugin tools` | H7 0.6 installs no Luau tools; plugin check skips the type, style and lint stages |
| `h7-server plugin-check` | use h7-server plugin check |
| `h7-server plugin-test` | use h7-server plugin test |
| `h7-server plugin-migrate` | use h7-server plugin migrate |
| `h7-server seed` | default plugins install when the server starts |

<!-- end of plugin commands -->
