---
title: Reactive UI
order: 2
description: Live values, mounts, slots, components and tones: how a plugin shows things on H7 0.6.
---

A plugin describes its UI as a tree of fixed components bound to live values, and mounts it in a slot. When a live value changes, H7 runs the render again and sends the tree only when it changed. Every client (the TUI, the desktop app) draws the tree in its own look: a plugin says what to show, never how. There are no colours, sizes, borders or positions, only a tone that gives a meaning.

## Live values

Anything with a current value is a `ReadValue`: a setting, a value the plugin keeps, a `Computed` made from others. Read one in two ways:

- `value:Get()` reads it now. Inside a mount's `Render` that is enough: a mount draws again when any of the plugin's live values changes (or on the handle's `Refresh`), and its tree goes out only when it changed.
- `use(value)` reads it inside a `Computed` or a `ForValues` callback, and records it as a dependency. When it changes, that callback runs again.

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

- A mount's `Render` gets a fresh scope each time it runs. What it makes there lives until the next render, or until the mount goes.
- `h7.Root` lasts as long as the plugin. Make state you keep across renders there.
- A `Computed` callback gets its own inner scope too. Make a conditional subtree's values there, and they are cleaned when the condition changes.

## Mounts and slots

`UI:Mount` shows a tree in a slot. A second mount with the same `Id` replaces the first, and `UI:Unmount(id)` or the handle's `Remove` takes it down. A `Render` that returns nil takes the mount down until it returns a node again.

| Slot | Where it shows |
| --- | --- |
| `screen` | the whole window: in the plugin UI list, now over the chat (`Show = "now"`), or when the person is idle (`Show = "idle"`) |
| `sidebar` | a section of the side area, ordered by `Order` |
| `status` | a short segment of the status line; with `Target` (a thread, `h7://...`) only while that thread is on screen |
| `toast` | a short note the client hides after a few seconds |
| `decoration` | under a transcript entry: `Target` (the thread, `h7://...`) and `At` (the entry's seq) are needed |
| `card` | a card in a thread after entry `At`, or at the end; `Target` is needed |

Approval and question cards always stay on top: nothing a plugin mounts can cover or replace them. A client that cannot draw a slot or a component shows the node's `Fallback` text, or leaves it out.

## A sidebar section with a list

This plugin keeps a list of notes. `/note <text>` adds one, a sidebar section lists them, and opening a note in the list removes it.

```luau-fragment
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")

local notes = h7.Root:Value({} :: { string })

local function add(text: string)
	local list = table.clone(notes:Get())
	table.insert(list, text)
	notes:Set(list)
end

UI:Mount({
	Id = "notes",
	Slot = "sidebar",
	Title = "Notes",
	Render = function(scope: Scope)
		local list = notes:Get()
		if #list == 0 then
			return nil -- no section while there is nothing to show
		end
		local items = {}
		for i, text in list do
			table.insert(items, { Id = tostring(i), Label = text })
		end
		return UI.Stack({
			Children = {
				UI.List({
					Items = items,
					Selected = scope:Value(nil :: string?),
					OnActivate = function(id: string)
						local left = table.clone(notes:Get())
						table.remove(left, tonumber(id) :: number)
						notes:Set(left)
					end,
				}),
				UI.Text({ Text = `{#list} notes`, Tone = "dim" }),
			},
		})
	end,
})

Input:Command("note", function(inv: Invocation)
	add(inv.Args)
	UI:Mount({
		Id = "added",
		Slot = "toast",
		Render = function(_scope: Scope)
			return UI.Text({ Text = "Note added", Tone = "ok" })
		end,
	})
end)
```

Things to notice:

- `Render` reads `notes` with `Get`. When `notes` changes the mount draws again, and the client gets the new tree.
- `Selected` is two-way: the client moves it as the person presses the arrows, and the plugin may set it.
- `OnActivate` runs on the server when the person opens an item. Events reach only the plugin that mounted the tree.

## Components

There are 21 components, and the set is fixed.

- Layout, the only ones that take `Children`: `Stack`, `Row`, `Split` (exactly two children), `Scroll` and `Tabs` (one child per tab).
- Content: `Text`, `Markdown`, `Code`, `Table`, `List`, `Tree`, `Progress`, `Badge`, `Chart` (`line`, `bar` or `sparkline`), `Grid` (one string per row, one character per cell; `Legend` gives each character a tone, `Pixels` draws it as a filled block) and `Divider`.
- Input: `Button` (`OnPress`), `Toggle` and `Select` (`OnChange`), `Input` (`OnSubmit` with the text) and `Form` (the plugin's own catalog Options, drawn as in the settings form).

Every component takes `Key`, `Visible` and `Fallback`. `Fallback` is the text a client that lacks the component draws instead. Two-way props (`Tabs`, `List` and `Tree` `Selected`; `Toggle`, `Select` and `Input` `Value`) take a `Value`: the client sets it, and the tree draws again.

## Tones, not colours

`Text`, `Badge` and list items take a `Tone`: `normal`, `dim`, `accent`, `ok`, `warn` or `error`. The client picks the colour from the person's chosen palette. A `"#rrggbb"` string anywhere else is refused by `h7 plugin check` (`h7/check_raw_colour`).

## Motion

`Text` and `Badge` take a `Motion` preset: `spin` (a spinner before the words, for work in progress), `twinkle` (a glinting star before them), `pulse` (the colour breathes towards the accent) or `sweep` (a light crosses the words). The client runs it on its own clock, and shows the still frame when the person turned motion down. You never send frames or speeds.

```luau-fragment
UI.Text({ Text = "Indexing", Tone = "dim", Motion = "spin" })
UI.Badge({ Text = "4 done", Tone = "ok", Motion = "twinkle" })
```

## Accents

A plugin can offer the person a palette or working-line words. The person picks one in their client.

```luau-fragment
UI:Palette("ember", {
	Label = "ember (dark)",
	Colors = { normal = "#cccccc", dim = "#5f5f5f", accent = "#ff6a1f" },
})
UI:Words("playful", { Label = "Playful", Words = { "Pondering", "Scheming" } })
```

`UI:Palette` is the one place raw colours belong. `UI:RemoveAccent(id)` takes either kind away.

## Panels

`UI:SetPanel(id, { Title, Elements })` is the short form for a simple screen of text, lists, tables, progress, forms and command buttons, set whole on every change. Use a mount for anything live or interactive.

A panel shows as a listed screen mount with the Id `panel.<id>`: a stack of the matching components, each keyed by its element Id. A button runs its command with its `Args` when pressed. Mount Ids that start with `panel.` are kept for panels.

## Limits

- A plugin has at most 64 mounts, 16 accents and 32 panels.
- A tree has at most 2048 nodes, 64 levels and 128 KiB of text; a grid is at most 256 by 256. A tree over a limit is refused with `h7/bad_argument`, naming the mount, the node and the field, and the last good tree stays; clients show that error with the mount until a draw succeeds.
- H7 sends at most 10 changes a second per plugin; the latest tree of each mount wins.
- A render runs under the event budget, like any handler. Keep it cheap: do slow work in a timer (`Tasks:Delay`) and set a `Value` when it is done.
- When a plugin stops, everything it mounted goes with it.
