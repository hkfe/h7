# Named interfaces

A named interface is a job H7 calls on whichever plugin does it best. H7
defines each one; plugins provide it or use it by name and version.

| Interface | Version | Kind | What the provider gives |
|---|---|---|---|
| `picker` | 1.0 | mount | A mount named `picker` that draws pick and multi asks |

H7 defines no export interface yet.

Each interface's types are in
`server/plugins/interfaces/<name>/<major>.d.luau`.

## Providing one

```toml
[provides]
picker = "1.0"
```

The version is `<major>.<minor>`. H7 must define that major, at that
minor or a newer one. `h7 plugin check` then asks for what the interface
needs:

- a **mount interface** (`picker`): the code makes the mount it names,
  `UI:Mount({ Id = "picker", ... })`;
- an **export interface**: `[exports]`, and an `Exports` type in
  `src/exports.luau` with every field of the interface's `Interface`
  type.

A mount id the check cannot read (one built at run time) is not judged.

## Using one

```toml
[uses]
picker = "^1.0"
```

The range must take a version H7 defines. For an export interface,
`Plugins:Interface(name)` returns the provider's exports, called as
`Plugins:Get` calls a dependency's: each field is a function that returns
a Future. It is refused with:

- `h7/dep_missing` when the interface is not under `[uses]`;
- `h7/plugin_export_missing` when no installed plugin provides it;
- `h7/plugin_export_version` when the provider's version is outside the
  range;
- `h7/bad_argument` for a mount interface, which has nothing to call.

## When several plugins provide one

The setting `interfaces/<name>` picks the one used. It is offered once a
second plugin provides the interface, with each provider as a choice. With
no value, the first provider by name is used. The others are listed in the
catalog's conflicts under the setting's id, so `/plugin` shows them.
The picker has no `interfaces/picker`: `ui/picker` lists every provider
(see below).

## The picker

A `picker` provider draws the choices of a question. It never answers
one: the person moves and confirms in the window, and the window sends
the answer.

The setting `ui/picker` picks who draws. It is offered once a plugin
provides `picker`, with the window's own picker (`client`, the default)
and each provider as choices. When it names a plugin, a window draws a
`pick` or `multi` ask that a plugin sent with that plugin's mount. A
`confirm`, a `text`, and the server's own asks (consent, install, trust,
the team pack) always use the window's own picker.

The provider's mount is named `picker` and has an `OnAsk`. The window
feeds it through `plugin.ui_event`, and `OnAsk(kind, event)` hears:

| Kind | Event | When |
|---|---|---|
| `ask_shown` | `PickerShown`: `Prompt`, `Form`, `Question`, and `Choices` or, for a paged ask, `Source` | The window shows the ask |
| `ask_query` | `PickerQuery`: `Text`, what the person typed in the filter. For a paged ask, the window also sends, once, the `Choices` it lists and `More` when more were left, with empty `Text` | The person typed, or the window listed a paged ask's choices |
| `ask_highlight` | `PickerHighlight`: `Id` | The window's highlight moved |

```luau
local Rows = h7.Root:Value({})
local Lit = h7.Root:Value("")

UI:Mount({
	Id = "picker",
	Slot = "sidebar",
	OnAsk = function(kind, event)
		if kind == "ask_shown" and event.Choices then
			local items = {}
			for _, c in event.Choices do
				table.insert(items, { Id = c.Id, Label = c.Label, Detail = c.Help })
			end
			Rows:Set(items)
		elseif kind == "ask_highlight" then
			Lit:Set(event.Id)
		end
	end,
	Render = function()
		return UI.List({ Items = Rows:Get(), Selected = Lit:Get() })
	end,
})
```

Each row carries its choice id. The window checks every id it sends
against the ask's choices, or the pages it got for a paged ask, and the
line it shows for the choice uses the ask's own label. An id the provider
made up is never sent.

When the provider's `OnAsk` fails, or the mount does not draw within
500 ms of `ask_shown`, the window draws its own picker for that ask. A
mount that was already drawn when it heard `ask_shown` counts as drawn,
since the same tree is not sent again. The window reports it. An error in
`OnAsk` is counted once, when it is raised. A slow draw counts as a fault
of the provider once per ask, however many windows report it, and only
for an open ask shown in the window that reports it.
