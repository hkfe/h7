---
title: Testing
order: 3
description: Specs, the H7Test harness, stubs, events, refusals and the test clock.
---

Every plugin has at least one spec in `tests/*.spec.luau`. `h7 plugin test` (or `h7-server plugin test` on a machine without the TUI) runs them headless. A run does not use the network, your H7 home, your agents or the system clock. Registry CI runs the same command, so a plugin that passes on your machine passes there too.

```
h7 plugin test [dir]              every spec of the plugin in dir (default: here)
h7 plugin test -k "usage >"       only the cases whose name contains the text
h7 plugin test --json             the results as JSON
```

The output has one `ok N - name` or `not ok N - name` line per case, with the reason under each failure, then `X passed, Y failed`. A case is named `<spec> > <describe> > <it>`. The exit code is 0 when every case passed and 1 otherwise. A spec that does not load counts as one failed case, named `<spec> (load)`, even when `-k` would leave out its cases.

## Specs

A spec file uses `describe`, `it`, `beforeEach` and `expect`. The matchers are `toBe`, `toEqual` (deep), `toMatch` (a Luau pattern), `toContain` (a substring, or an item of a list), `toBeNil`, `toBeTruthy` and `toThrow(text?)`. Put `.never` in front of any matcher to turn it around: `expect(x).never:toBe(1)`. Snapshots are not supported: assert the values you expect.

You can test pure modules without the harness. Require them from the spec with a path relative to the spec file, and call them:

```luau
--!strict
-- tests/format.spec.luau
local Format = require("../src/format")

describe("Format.duration", function()
	it("uses minutes past a minute", function()
		expect(Format.duration(72_000)):toBe("1:12")
	end)
end)
```

A spec can only require files inside its plugin's folder. The `h7` global is not connected in a spec, so calling `h7:GetService` there raises an error. To run code that uses H7, start an `H7Test`.

## The harness

`H7Test.new()` makes a fake H7 that runs your plugin as H7 would. It uses the real plugin host, your manifest and its grant, the Warden that checks every call, and the real `Plugins` service. Every other schema service (`Usage`, `History`, `Approvals` and the rest) is a fake that you control from the spec. Each case gets fresh fakes: every `H7Test` a case makes is stopped when the case ends.

```luau
--!strict
-- tests/usage.spec.luau
describe("/usage", function()
	it("shows the days the Usage service reports", function()
		local h = H7Test.new()
		h:Stub("Usage", "Days", function(args)
			return { { Day = args.SinceDay, Model = "opus", InputTokens = 1200 } }
		end)
		h:Start()

		expect(h:Command("usage", "7")):toBe(true)
		expect(h:Calls("Usage")[1].Args.SinceDay):toBe("2025-12-25")
		expect(h:Panel("usage")):toBeTruthy()
	end)
end)
```

| Method | What it does |
| --- | --- |
| `H7Test.new({ Now = ms }?)` | a fake H7 whose clock starts at `Now` (Unix ms; by default 2026-01-01T00:00:00Z) |
| `h:Start()` | starts the host with your plugin. An eager plugin loads now. A lazy one loads when one of its triggers comes, as in H7 |
| `h:Command(name, args?)` | runs a plugin command as a person would. Returns whether a handler ran |
| `h:Key(action)` | runs a key action |
| `h:Invoke(fn, ...)` | calls one of your exports (`Plugins:Export`) and returns its result. Use it to read state that only the plugin can see |
| `h:Stub(service, call, value or fn)` | how a fake service answers a call. See [Stubs](#stubs) |
| `h:Emit(service, event, value)` | sends a service event to every subscriber. Returns how many subscribers it reached |
| `h:Advance(ms)` | moves the clock on and runs every timer that comes due, in order |
| `h:Now()` | the clock, in Unix ms |
| `h:Calls(service?)` | every call the fake services received, oldest first: `{ Service, Method, From, Args }` |
| `h:Refused()` | every call of yours that H7 refused: `{ To, Action, Code }` |
| `h:Node(path?)` | the properties of your plugin's state node, or of a node below it (a mount at `"ui/<id>"`, an accent at `"accent/<id>"`), as clients see them. `nil` when the node does not exist |
| `h:Panel(id)` | a panel (spec 9.6), the screen mount `panel.<id>`: `{ Title, Elements }`, each element its node with `Id` and `Kind` (a button's words are its `Label`), or `nil` |
| `h:Mount(id)` | a mount (spec 9.6) as clients see it: `{ Slot, Show, Title, Order, Target, At, Problem, Nodes }`, its nodes in pre-order (`Component`, `Text`, `Tone`, `Motion`, `Events`...), or `nil` |
| `h:Accent(id)` | a palette or words accent: `{ Kind, Label, Colors, Words }`, each colour `{ Tone, Color }`, or `nil` |
| `h:Status()` | your plugin as `/plugins` lists it: `Status` (`running`, `waiting`, `stopped`...), `Origin`, `Restarts`, `Code`, `Message` |
| `h:Log()` | your plugin's log lines, such as `"warn: ..."` |
| `h:Notices()` | the notices H7 raised about your plugin: `{ Code, Detail }` |
| `h:Reload()` | reloads the plugin, as `/plugin reload` does |
| `h:SetSetting(key, value)` | saves one of your settings as the person does (`nil` removes it). Before `h:Start()` your plugin reads it when it starts. After, your plugin gets the new value and `Settings.Changed` fires. A value your manifest's type does not allow keeps the default and logs a warning, as in H7 |
| `h:Options()` | your settings as clients list them: `{ Id, Label, Help, Kind, Choices, Value, Default, Enabled }`. `Kind` is `toggle`, `number`, `text` or `choice`. `Value` is the saved value as a string, or `nil` |

Every method returns only after the plugin and the fake services have finished all the work they can do at the current time. A spec therefore never waits or sleeps. When H7 refuses a harness method (for example, the plugin is not running), the method raises an `{ code, message, next }` error at the spec's line. Use `expect(function() ... end):toThrow("h7/...")` to test for it.

## Stubs

The fakes answer nothing on their own. If no stub answers a call, the call fails with `h7/unavailable`, and the message names the stub that is missing.

- Service and call names can be written as the schema writes them (`usage`, `days`) or as your code does (`Usage`, `Days`).
- A value answers every call. A function gets the call's arguments as a table (`{ SinceDay = "2025-12-25" }`) and returns the answer.
- Return what your code gets back. A reply with one field is that field's value. For example, `Usage:Days` returns its list of rows, not `{ Rows = ... }`. A reply with more fields is a table with every field you set.
- A streaming call's stub returns a list with one item per message.
- `H7Test.Error(code, message?, next?)` fails the call: `h:Stub("Usage", "Days", H7Test.Error("h7/usage_failed"))`.
- An unknown service, call or field raises an error at the stub and lists the names that exist. A typo fails loudly and never answers `nil`.

## Grants and refusals

The fake H7 checks your plugin's grant exactly as H7 does. Your plugin can only call the services that its manifest's `[services]` table declares, and only with the scopes it declares. Calls that need a workspace are refused, because plugins have none. A refused call fails in your code with the Warden's code, it shows up in `h:Refused()`, and it never reaches a fake:

```luau-fragment
h:Command("chats")                 -- calls History:List, which needs history's "read" scope
expect(#h:Refused()):toBe(1)
expect(h:Refused()[1].Action):toContain("history:read")
```

## Events

`Service.Event:Connect(fn)` subscribes your plugin as it would in H7. `h:Emit` sends an event to every subscriber. As with replies, an event with one field is that field's value:

```luau-fragment
h:Emit("Approvals", "RuleRemoved", "rule-1")
expect(h:Invoke("LastRemoved")):toBe("rule-1")
```

## Time

The clock is fake and stands still until the spec moves it. `Tasks:Now()` reads it. `Tasks:Delay` and `Tasks:Every` timers fire only inside `h:Advance`, in the order they come due:

```luau-fragment
h:Command("remind", "5m")
h:Advance(5 * 60_000 - 1)
expect(h:Invoke("Reminded")):toBe(false)
h:Advance(1)
expect(h:Invoke("Reminded")):toBe(true)
```

## In CI

The plugins workflow runs `h7-server plugin check` and then `h7-server plugin test` on every plugin a pull request changes, and before every publish. A plugin with no specs fails the test step.
