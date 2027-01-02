---
title: Testing
order: 3
description: Specs, the H7Test harness, stubs, events, refusals, intents and the test clock.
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
| `H7Test.new({ Plugins = { "provider" } })` | also loads other plugins beside yours, each with its own grant, so `Plugins:Get` and the calls between you go the real way. A name is a folder next to your plugin, else one of the repo's `plugins/`. The other methods act on your plugin; `h:Status(name)` and `h:Log(name)` read another |
| `H7Test.new({ Dry = true })` | runs your plugin dry. See [Dry run](#dry-run) |
| `h:Start()` | starts the host with your plugin. An eager plugin loads now. A lazy one loads when one of its triggers comes, as in H7 |
| `h:Command(name, args?)` | runs a plugin command as a person would, from the spec's window. Returns whether a handler ran |
| `h:Key(action)` | runs a key action from the spec's window |
| `h:Invoke(fn, ...)` | calls one of your exports (`Plugins:Export`) and returns its result. Use it to read state that only the plugin can see |
| `h:Hook(point, input)` | runs your handler for a hook point (`Hooks:On`) with the point's input and returns its verdict as your handler returns it: `"pass"`, `"ask"`, `{ Deny = reason }`. A fault fails with its code |
| `h:Health()` | runs your `health()` (`src/health.luau`) and returns its items, each with the class H7 gives its `Code`: `{ Level, Text, Next, Code, Class }` |
| `h:CallTool(name, input?, thread?)` | runs one of your tools (`Tools:Handle`) as the agent would and returns what the model reads and whether it is an error. A failure or a timeout is worded for the model, not raised |
| `h:Search(source, query?, thread?)` | searches one of your context sources (`Context:Provide`) as a client or the agent would and returns its choices. A provider that fails gives none; one slower than 1 s fails with `h7/context_timeout` |
| `h:Fetch(source, id, thread?)` | fetches one item from one of your context sources: `{ Source, Id, Kind, Title, Text, Truncated }`, its text cut at 64 KB |
| `h:Stub(service, call, value or fn)` | how a fake service answers a call. See [Stubs](#stubs) |
| `h:Emit(service, event, value)` | sends a service event to every subscriber. Returns how many subscribers it reached |
| `h:Emit(thread, kind, body)` | appends an entry of log kind `kind` to `thread` (`thread/<id>`), which `Threads.Events` delivers typed, with its turn and backend. Returns its seq |
| `h:Advance(ms)` | moves the clock on and runs every timer and scheduled job that comes due, in order |
| `h:Now()` | the clock, in Unix ms |
| `h:Calls(service?)` | every call the fake services received, oldest first: `{ Service, Method, From, Args }` |
| `h:Refused()` | every call of yours that H7 refused: `{ To, Action, Tool, Code }`. See [Grants and refusals](#grants-and-refusals) |
| `h:LastRefusal()` | the last call of yours that H7 refused, or `nil` |
| `h:ExpectRefusal(code, fn)` | runs `fn`, whose steps may see your calls refused with `code`, and returns the first such refusal |
| `h:Effects()` | in a dry run, every call H7 held back, oldest first: `{ Method, Args, At }` |
| `h:Workspace(path, level)` | a workspace at `path`, `"read"` or `"write"`. Without one, every workspace call is refused |
| `h:Consent(scope, yes)` | the person's answer when your plugin asks for `scope` (`"exec:run"`). Without one, the answer is no |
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
| `h:Press(mount, path)` | presses the node at `path` of a mount from the spec's window. Returns whether a handler ran. See [Intents and UI events](#intents-and-ui-events) |
| `h:Change(mount, path, value)` | types `value` into the input at `path` |
| `h:Submit(mount, path)` | submits the input or form at `path` |
| `h:Intents()` | every intent your plugin sent, oldest first, each with `To` |
| `h:Replies()` | the replies the person read, oldest first: `{ Text, Tone, Code, Next, Request, To }` |
| `h:Answer(prompt, value)` | answers an open ask as the person |
| `h:Close(view)` | closes a view as the person does. Its `OnClose` runs |
| `h:EndSession()` | ends the spec's window's session |

Every method returns only after the plugin and the fake services have finished all the work they can do at the current time. A spec therefore never waits or sleeps. When H7 refuses a harness method (for example, the plugin is not running), the method raises an `{ code, message, next }` error at the spec's line. Use `expect(function() ... end):toThrow("h7/...")` to test for it.

## Stubs

The fakes answer nothing on their own. If no stub answers a call, the spec fails at that step with `unstubbed: Usage:Days`, which names the stub that is missing. Your plugin's call fails with `h7/unavailable`.

- Service and call names can be written as the schema writes them (`usage`, `days`) or as your code does (`Usage`, `Days`).
- A value answers every call. A function gets the call's arguments as a table (`{ SinceDay = "2025-12-25" }`) and returns the answer.
- Return what your code gets back. A reply with one field is that field's value. For example, `Usage:Days` returns its list of rows, not `{ Rows = ... }`. A reply with more fields is a table with every field you set.
- A streaming call's stub returns a list with one item per message.
- `H7Test.Error(code, message?, next?)` fails the call: `h:Stub("Usage", "Days", H7Test.Error("h7/usage_failed"))`.
- An unknown service, call or field raises an error at the stub and lists the names that exist. A typo fails loudly and never answers `nil`.

## Grants and refusals

The fake H7 applies H7's gates, with the same code as H7:

- **Grants.** Your plugin can only call the services that its manifest's `[services]` table declares, with the basic scopes of each and the scopes it lists.
- **Workspaces.** A call that needs a workspace goes through only in a folder below one the spec gives with `h:Workspace(path, "read")`. `"write"` also lets your plugin change files there, once it has write consent. Without one, the call is refused `h7/no_workspace`.
- **Consent.** A scope that asks the person first is declined unless the spec says yes with `h:Consent("exec:run", true)`. A declined call is refused `h7/consent_needed`.

A refused call fails in your code with H7's code, it shows up in `h:Refused()`, and it never reaches a fake. It also fails the spec at the step it happens in, unless the spec runs that step in `h:ExpectRefusal(code, fn)`. At least one refusal with that code must come there:

```luau-fragment
local r = h:ExpectRefusal("h7/tool_not_granted", function()
	h:Command("chats")             -- calls History:List, which needs history's "read" scope
end)
expect(r.Tool):toBe("history:read")
```

## Events

`Service.Event:Connect(fn)` subscribes your plugin as it would in H7. `h:Emit` sends an event to every subscriber. As with replies, an event with one field is that field's value:

```luau-fragment
h:Emit("Approvals", "RuleRemoved", "rule-1")
expect(h:Invoke("LastRemoved")):toBe("rule-1")
```

`Threads.Events:Connect` gets typed thread events. `h:Emit(thread, kind, body)` appends one entry to a thread of the fake H7 and returns its seq. The body is the kind's message as a table, even for a kind with one field. The harness keeps the turn and the backend as H7 does: `turn_started` starts a turn, `turn_ended` ends it, and `created`, `backend_swapped` and `route_changed` name the backend:

```luau-fragment
h:Emit("thread/t1", "created", { Backend = "claude", Cwd = "/work" })
h:Emit("thread/t1", "turn_started", {})
h:Emit("thread/t1", "text", { Text = "hello" })
expect(h:Invoke("LastText")):toBe("hello")
```

## Dry run

`H7Test.new({ Dry = true })` runs your plugin dry. A call that only reads goes through as usual: it writes in no workspace, spends no tokens, spawns nothing, and its scope is a basic or `read` scope that is not sensitive. Any other call is not done: your code gets an empty success, the reply with every field at its default, and `h:Effects()` lists the call. A call to another plugin's export is held back too, and gives `nil`. A held call asks for no consent and never reaches a fake. One whose scope your grant does not hold is refused `h7/tool_not_granted`, as in a real run, and is in `h:Refused()`, not `h:Effects()`:

```luau-fragment
local h = H7Test.new({ Dry = true })
h:Workspace("/work/app", "write")
h:Start()
h:Command("save", "/work/app/a.txt")   -- calls Files:Write
expect(#h:Calls("Files")):toBe(0)
expect(h:Effects()[1].Method):toBe("files.write")
```

`Method` is `<service>.<call>`, `Args` the call's arguments as JSON (secrets hidden, cut when long) and `At` the clock in Unix ms. `h7 plugin dry-run [dir]` (or `h7-server plugin dry-run [dir]`) runs your plugin dry on a scratch thread with no spec and prints the same list, with the refusals and any errors in your plugin's log. The scratch thread's folder, `/work/dry-run`, is a workspace your plugin may read. It shows what your plugin tries, not proof of what it will do.

## Time

The clock is fake and stands still until the spec moves it. `Tasks:Now()` reads it. `Tasks:Delay` and `Tasks:Every` timers fire only inside `h:Advance`, in the order they come due:

```luau-fragment
h:Command("remind", "5m")
h:Advance(5 * 60_000 - 1)
expect(h:Invoke("Reminded")):toBe(false)
h:Advance(1)
expect(h:Invoke("Reminded")):toBe(true)
```

The schedule service is real in the harness. `Schedule:Set` keeps a job on the same clock, and `h:Advance` fires it when it comes due: a lazy plugin wakes, and the job's `Schedule:On` handler runs with its 30 s deadline on that clock. A recurring job's run is moved by its jitter, up to 10 % of its period and at most 60 s, so advance past it; an `At` job has none:

```luau-fragment
h:Command("arm")
h:Advance(60_000)
expect(h:Invoke("Refreshed")):toBe(true)
```

## Intents and UI events

The spec is also the person's window. `h:Command`, `h:Key`, `h:Press`, `h:Change` and `h:Submit` come from it, with its caller, as the gateway stamps them in H7. So `inv:Open`, `inv:Reply`, `UI:Notify` and the mounts your handlers make all go to that window, and your plugin may address only callers it was given.

`h:Intents()` lists every intent your plugin sent, oldest first: those a reply carried and those it sent on its own. Each is an `Intent` as clients read it (`Kind`, `From`, `View`, `Ask`, `Reply`, `Note`, `Request`) with one more field, `To`: `"window"` (the spec's window), `"all"` or `"default"` (no caller: the person's most recently active window). `h:Replies()` is the `Reply` of each reply intent, with its `Request` and `To`. A handler's return value is its reply, and a reply given later from a task comes with the request it answers:

```luau-fragment
h:Command("manager")
local open = h:Intents()[1]
expect(open.Kind):toBe("open")
expect(open.View.Mount):toBe("panel.plugins")
expect(open.To):toBe("window")
h:Command("rename", "notes")
expect(h:Replies()[1].Text):toBe("Renamed to notes")
```

A UI event goes through the real `plugin.ui_event` path. `path` names a node as clients do: child indices from the root joined by dots (`"0.1"`, and `""` for the root), as `h:Mount(id).Nodes[n].Path` shows. For a panel (`"panel.<id>"`), `path` is the element's index, from 0. A node that has no such event raises `h7/plugin_ui_unknown`:

```luau-fragment
h:Command("form")
h:Change("form", "0", "notes")    -- the Input, the Stack's first child
h:Submit("form", "0")
h:Press("panel.plugins", 2)       -- the panel's third element, a button
```

An ask waits until the spec answers it. `h:Answer` takes the prompt's address or the ask intent, and the answer: `"yes"` or `"no"` for a confirm, a choice's `Id` for a pick, the text for a text. Answering an ask that is no longer open raises an error. An ask nobody answers ends as `timeout` 5 seconds after its `TimeoutMs` (5 minutes by default), once `h:Advance` moves the clock that far:

```luau-fragment
h:Command("ask")
local ask = h:Intents()[1]
expect(ask.Ask.Question):toBe("Delete it?")
h:Answer(ask, "yes")
```

`h:Close(view)` closes a view as the person does with esc: one of your mounts by id (`"panel.<id>"` for a panel), or a `View` from `h:Intents()`. Its `OnClose` runs. `h:EndSession()` closes the spec's window: the mounts only it drew go and run their `OnClose`, the asks shown there end as `declined`, and an intent to its caller fails `h7/intent_caller_gone`, as in H7. The next command, key or UI event comes from a new window.

## In CI

The plugins workflow runs `h7-server plugin check` and then `h7-server plugin test` on every plugin a pull request changes, and before every publish. A plugin with no specs fails the test step.
