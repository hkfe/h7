---
title: Testing
order: 3
description: Specs, the H7Test harness, its mocks, the clock and snapshots.
---

Every plugin has at least one spec in `tests/*.spec.luau`. `h7 plugin test` runs them headless: no network, no real Claude, no terminal. Registry CI runs exactly the same command, so a plugin that passes locally passes there.

```
h7 plugin test               every spec
h7 plugin test -k counts     only tests whose name matches
h7 plugin test --update      write the snapshots again
```

## Specs

A spec file uses `describe`, `it`, `beforeEach` and `expect`. The matchers are `toBe`, `toEqual`, `toMatch`, `toContain`, `toBeNil`, `toBeTruthy`, `toThrow` and `toMatchSnapshot`, and `.never` turns any of them around.

Pure modules need no harness at all. Require them from the spec and call them:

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

## The harness

`H7Test.new()` loads your plugin's `src/init.luau` in a fresh VM, as H7 would. It gives a mock for every service the manifest declares and refuses the others, exactly as H7 does, so a missing `[services]` entry fails the test too.

```luau
--!strict
-- tests/waiting.spec.luau
describe("the waiting list", function()
	it("lists threads that wait, and opens one", function()
		local h = H7Test.new()
		local a = h:Session({ Cwd = "/repo", Title = "fix the login", State = "waiting" })
		h:Session({ Cwd = "/repo", Title = "docs", State = "busy" })
		local win = h:Window({ Columns = 80, Rows = 24 })
		h:Start()

		win:Command("/waiting")
		expect(win:Front()):toContain("fix the login")
		expect(win:Front()).never:toContain("docs")

		win:Press("enter")
		expect(win.Actions[1]):toContain(a.Id)
	end)
end)
```

- `h:Session{...}` makes a fake thread; `session:Set("State", "busy")` changes one of its live values. `h:Window{...}` makes a fake window.
- `h:Start()` loads the plugin. Lazy triggers are ignored, so it loads at once.
- A fake window draws text: `win:Bar("status")`, `win:Transcript()`, `win:Front()` (the top float or screen) and `win:Screen()` (everything).
- It acts as the user would: `win:Command("/name args")`, `win:Press("ctrl+b")`, `win:FocusRow(id)`.
- What the plugin did is recorded: `win.Actions`, `win.Toasts`, and on the harness `h.Logs`, `h.Problems` and `h.Notes`.

## Signals and async code

`h:Fire("Sessions.TurnEnded", session, result)` runs every handler and every task they start until all of them are done or waiting on the clock. Mocked calls (`Model`, `Exec`, `Net`, `Git`) resolve at once, so async code reads straight through in a test.

## Time

The clock is fake. `h.Clock:Advance(ms)` moves it on and runs the timers that fall due, in order:

```luau-fragment
h:Start()
h.Clock:Advance(5 * 60_000)        -- five idle minutes pass
expect(win:Front()):toContain("screensaver")
```

## Mocks

| Mock | Use |
| --- | --- |
| `h.Model:Reply(fn)` | answer every `Model:Complete` with `fn`'s text, an `Answer`, or an `H7Error` to fail with; a spec H7 refuses fails with `h7/model_invalid` first; `h.Model.Calls` lists what was asked |
| `h.Model:SetModels(models)` | what `Model:List` gives |
| `h.Exec:Stub(program, args, result)` | what `Exec:Run` returns; `h.Exec.Calls` |
| `h.Net:Stub(url, response)` | what a request gets; `h.Net.Calls` |
| `h.Git:SetStatus(folder, status)` | what `Git:Watch` and `Git:Status` return (nil: not a repository) |
| `h.History:SetChats(chats)`, `h.History:SetEntries(chatId, entries)` | the stored chats `History:Scan` lists and the entries `History:Read` returns; `h.History.Calls` |
| `h:SetSetting(key, value)` | a setting, as `config.toml` would set it |

Nothing in a test reaches the network, the disk outside a temporary home, or a real program.

`h:Deny(item)` declines what a user can decline at install: a service (`"net"`) or a parameter (`"fs.write"`) leaves the service out, so `GetService` fails with `h7/service_undeclared`. A scope (`"history.read"`) keeps the service, and what needs that scope fails with `h7/scope_denied` as in H7, unless another granted scope implies it. `h:Grant(item)` undoes it. Only History's scopes can be declined this way so far; for any other service, decline the whole service.

## Persistence

`h:Restart()` unloads the plugin and loads it again with the same store contents. Use it to test that state survives, and that a store migration (`Storage:Migrate`) turns old data into new. `h:Store(name)` shows a store's raw contents.

## Snapshots

`expect(win:Screen()):toMatchSnapshot("open")` compares against `tests/snapshots/<spec>.open.txt`. Run `h7 plugin test --update` to write it the first time, or after a change you meant, and commit the file. The text is what the TUI draws, so a snapshot diff in review shows exactly what changed on screen.

## Trying it by hand

`h7 plugin play` starts a sandboxed H7 with a fake Claude, your plugin loaded and hot reload on. `--scenario` picks a scripted session (a turn with tools, a batch of subagents, an approval, a long turn), and `--list` lists them. To get the screenshot the registry asks for, take one of the playground by hand and save it in `assets/` (PNG or GIF): `--record`, which will write one for you, is not available in 0.5.0.
