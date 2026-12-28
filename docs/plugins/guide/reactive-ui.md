---
title: Reactive UI
order: 2
description: Live values, render functions, scopes, and the surfaces a plugin can draw.
---

A plugin describes its UI once, as a tree of components bound to live values. When a value changes, H7 recomputes only what read it and sends the client a small patch. You never redraw by hand, and the server never sends frames.

## Live values

Anything with a current value is a `ReadValue`: a thread's `State` and `Model`, a window's `Session`, a setting, a git status. Read one in two ways:

- `value:Get()` reads it now, once.
- `use(value)` reads it inside a `Computed`, a `ForValues` callback or a render function, and records it as a dependency. When it changes, that code runs again.

State the plugin owns is a `Value`, made on a scope:

```luau-fragment
local open = scope:Value(false)
open:Set(true)            -- anything that used it recomputes
local label = scope:Computed(function(use)
	return if use(open) then "hide" else "show"
end)
```

Setting an equal value does nothing. Changes made in one handler are batched, so a `Computed` runs once after the handler returns, not once per change.

## Scopes

Every reactive object lives on a `Scope`, and is cleaned up with it.

- A render function gets a fresh scope each time its surface opens. It is cleaned when the surface closes, the window goes, or the plugin unloads.
- `h7.Root` lasts as long as the plugin. Use it for values shared by every window.
- A `Computed` callback gets its own inner scope too. Make a conditional subtree's values there, and they are cleaned when the condition changes.

## Surfaces

| Surface | Call | Where it shows |
| --- | --- | --- |
| Bar segment | `UI:Segment` | the status line, the top line, the composer's edges |
| Row decoration | `UI:Decorate` | on a transcript row: replace it, a line below, a label, a gutter cell |
| Split | `UI:Split` | beside or below the chat; a float on narrow windows |
| Float | `UI:Float` | over the chat; takes the keys until closed |
| Screen | `UI:Screen` | the whole window; Esc goes back |
| Toast, notice | `UI:Toast`, `UI:Notice` | a line that fades; a line in the transcript |

Each window renders its own tree, so two windows on two repositories each show their own branch. Approval and question cards always stay on top: nothing a plugin draws can cover or replace them.

## A float with a list

This float lists every thread that is waiting for you. Enter opens one.

```luau
--!strict
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Sessions = h7:GetService("Sessions")

local waiting = UI:Float({
	Id = "waiting",
	Anchor = "center",
	Width = 60,
	Title = "Waiting for you",
	Footer = "enter open · esc close",
	Render = function(scope: Scope, win: Window, _props: any): Rendered
		local selected = scope:Value(nil :: string?)
		local items = scope:Computed(function(use: Use): { ListItem }
			local out: { ListItem } = {}
			for _, session in use(Sessions.All) do
				if use(session.State) == "waiting" then
					table.insert(out, {
						Id = session.Id,
						Content = UI.Row({
							Gap = 1,
							Children = {
								UI.Text({ Text = session.Title, Grow = 1 }),
								UI.Time({ AtMs = session.SinceMs, Format = "ago", Color = "t3" }),
							},
						}),
					})
				end
			end
			return out
		end)
		return UI.List({
			Items = items,
			Selected = selected,
			Empty = "Nothing is waiting.",
			OnActivate = function(id: string)
				local session = Sessions:Get(id)
				if session then
					win:OpenSession(session)
				end
			end,
		})
	end,
})

Input:Command({
	Name = "waiting",
	Description = "Threads waiting for you",
	Run = function(inv: Invocation)
		waiting:Toggle(inv.Window)
	end,
})
```

Things to notice:

- `Sessions.All` and each `session.State` are read with `use`, so the list updates as threads start and stop waiting.
- `UI.Text`'s `Text` takes a constant or a live value (`session.Title` is live), so a renamed thread updates in place without rebuilding the list.
- `Selected` is two-way: the client moves it as you press the arrows, and the plugin may set it.
- `Time` is kept current by the client. Nothing re-renders each second.

## Components

The layout components are `Row`, `Column`, `Stack`, `Box` and `Spacer`. For text there are `Text`, `Badge`, `KeyHint` and `Time`; for collections, `List`, `Table`, `Tree` and `Tabs`. Then `Progress` and `Spinner`, the content views `Markdown`, `Code` and `Diff`, and forms: `Form`, `TextField`, `NumberField`, `Toggle` and `Select`. The [components gallery](/docs/plugins/components) shows a text render of each.

Every component takes `Key`, `Visible`, `Width`, `Height`, `Grow` and `Fallback`. `Fallback` is the text a client that lacks the component draws instead.

## Colours are theme tokens

A `Color` or `Bg` prop is a token such as `accent`, `t2`, `warn` or `err`, never a `#rrggbb` string. `h7 plugin check` rejects raw colours. Tokens follow the user's theme, and a client without colour draws them by role: `accent` turns bold and `t3` turns dim.

## Budgets

- A render function and each recompute run under a budget of 200 ms. Three overruns turn the plugin off.
- In the nightly builds the budget counts CPU time only, so waiting for a turn on a busy computer does not use it up; on the clock an entry ends after 2 seconds. In 0.5.0 it is 200 ms on the clock.
- A plugin can recompute at most 120 times a second. Above that, changes wait for the next 33 ms frame.
- A mounted tree larger than 256 KiB is refused with `h7/view_too_large`.

Keep render functions cheap: do slow work in a signal handler or a timer (`Tasks:Delay`), and set a `Value` when it is done.
