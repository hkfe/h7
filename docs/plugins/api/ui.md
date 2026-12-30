# UI

Draws bars, panels, floats, screens and chat-row decorations in H7's windows

UI and Input: a plugin's mounts, accents and panels (spec 9.6) and its
commands and keys (spec 12). Plugins run on the server only. A mount's
Render builds a tree of fixed components; every client draws it in its
own look. The plugin says what to show, never how: there are no
colours, sizes, borders or positions, only a Tone that gives a meaning.
When a value the Render read changes, it runs again, and the tree goes
out only when it changed. Props marked CanBeState take live values.
Scope, ReadValue, Value, CanBeState and Handle are in
apis/_shared/Core.d.luau.

| | |
|---|---|
| Version | 2.0.0 |
| Set | core |
| Stability | stable |
| Sensitivity | basic: listed together |
| Needs | [Theme](theme.md), [Windows](windows.md) |

## UI

Since 2.0.

### `UI:Mount`

```luau
function Mount(self, spec: MountSpec): MountHandle
```

Shows a tree in a slot.

Since 2.0.

### `UI:Unmount`

```luau
function Unmount(self, id: string)
```

Takes mount `id` down. An id with no mount does nothing.

Since 2.0.

### `UI:Palette`

```luau
function Palette(self, id: string, spec: PaletteSpec)
```

Offers a palette the person can pick in a client. Set it whole; only a change goes out.

Since 2.0.

### `UI:Words`

```luau
function Words(self, id: string, spec: WordsSpec)
```

Offers working-line words the person can pick in a client.

Since 2.0.

### `UI:RemoveAccent`

```luau
function RemoveAccent(self, id: string)
```

Takes palette or words `id` away.

Since 2.0.

### `UI:SetPanel`

```luau
function SetPanel(self, id: string, panel: PanelSpec)
```

Shows panel `id` (one address segment, at most 122 characters) with this title and these elements, replacing the last one set for `id`. Set the whole panel again on every change: only a panel that differs from the last one goes out. Clients show it as a screen mount "panel.<id>", so UI:Open("panel.<id>") opens it. A plugin has at most 32 panels. The panel's To, OnClose and Show work as a mount's: To picks the window that draws it (by default the caller of the handler that sets it), OnClose runs when the person closes it or that window's session ends, and Show (default "listed") says when it shows.

Since 2.0.

### `UI:RemovePanel`

```luau
function RemovePanel(self, id: string)
```

Takes panel `id` down. An id with no panel does nothing.

Since 2.0.

### `UI.Stack`

```luau
Stack: (props: StackProps) -> Node
```

Components. Call them with a dot: UI.Text{ Text = "hi" }. Top to bottom.

Since 2.0.

### `UI.Row`

```luau
Row: (props: RowProps) -> Node
```

Left to right.

Since 2.0.

### `UI.Split`

```luau
Split: (props: SplitProps) -> Node
```

Since 2.0.

### `UI.Scroll`

```luau
Scroll: (props: ScrollProps) -> Node
```

Since 2.0.

### `UI.Tabs`

```luau
Tabs: (props: TabsProps) -> Node
```

Since 2.0.

### `UI.Text`

```luau
Text: (props: TextProps) -> Node
```

Since 2.0.

### `UI.Markdown`

```luau
Markdown: (props: MarkdownProps) -> Node
```

Since 2.0.

### `UI.Code`

```luau
Code: (props: CodeProps) -> Node
```

Since 2.0.

### `UI.Table`

```luau
Table: (props: TableProps) -> Node
```

Since 2.0.

### `UI.List`

```luau
List: (props: ListProps) -> Node
```

Since 2.0.

### `UI.Tree`

```luau
Tree: (props: TreeProps) -> Node
```

Since 2.0.

### `UI.Progress`

```luau
Progress: (props: ProgressProps) -> Node
```

Since 2.0.

### `UI.Badge`

```luau
Badge: (props: BadgeProps) -> Node
```

Since 2.0.

### `UI.Chart`

```luau
Chart: (props: ChartProps) -> Node
```

Since 2.0.

### `UI.Grid`

```luau
Grid: (props: GridProps) -> Node
```

Since 2.0.

### `UI.Divider`

```luau
Divider: (props: DividerProps?) -> Node
```

Since 2.0.

### `UI.Button`

```luau
Button: (props: ButtonProps) -> Node
```

Since 2.0.

### `UI.Toggle`

```luau
Toggle: (props: ToggleProps) -> Node
```

Since 2.0.

### `UI.Select`

```luau
Select: (props: SelectProps) -> Node
```

Since 2.0.

### `UI.Input`

```luau
Input: (props: InputProps) -> Node
```

Since 2.0.

### `UI.Form`

```luau
Form: (props: FormProps) -> Node
```

Since 2.0.

## Types

### `Children`

```luau
export type Children = { Node } | ReadValue<{ Node }>
```

What a layout component takes as children: nodes, or a live list of them (from Scope:ForValues).

Since 2.0.

### `Tone`

```luau
export type Tone = "normal" | "dim" | "accent" | "ok" | "warn" | "error"
```

What a node means. The client picks the colour.

Since 2.0.

### `Motion`

```luau
export type Motion = "spin" | "pulse" | "sweep" | "twinkle"
```

How a Text or Badge moves: a preset the client runs on its own clock (spec 9.6). spin and twinkle put a turning glyph before the words, pulse breathes their colour towards the accent, sweep moves a light across them. Reduced motion shows the still frame.

Since 2.0.

### `Common`

```luau
export type Common = {
	--- Keeps a node's identity across redraws (at most 128 bytes).
	Key: string?,
	--- false leaves the node out.
	Visible: CanBeState<boolean>?,
	--- Text a client without this component draws instead.
	Fallback: string?,
}
```

Props every component takes.

Since 2.0.

### `Item`

```luau
export type Item = {
	Id: string,
	Label: string,
	Detail: string?,
	Tone: Tone?,
}
```

One entry of a list, tabs or select. Ids are unique in their node.

Since 2.0.

### `TreeItem`

```luau
export type TreeItem = {
	Id: string,
	Label: string,
	Detail: string?,
	Tone: Tone?,
	Children: { TreeItem }?,
}
```

One entry of a tree: an item with nested children.

Since 2.0.

### `Series`

```luau
export type Series = { Label: string?, Values: { number } }
```

One series of a chart.

Since 2.0.

### `StackProps`

```luau
export type StackProps = Common & { Title: CanBeState<string>?, Children: Children }
```

Layout. Only these take Children.

Since 2.0.

### `RowProps`

```luau
export type RowProps = Common & { Children: Children }
```

Since 2.0.

### `SplitProps`

```luau
export type SplitProps = Common & {
	--- The first child's share, 0 to 1. Default (0) is half.
	Ratio: CanBeState<number>?,
	Vertical: CanBeState<boolean>?,
	Children: Children,
}
```

Two children side by side, or one over the other.

Since 2.0.

### `ScrollProps`

```luau
export type ScrollProps = Common & { Children: Children }
```

Since 2.0.

### `TabsProps`

```luau
export type TabsProps = Common & {
	Tabs: CanBeState<{ { Id: string, Label: string } }>,
	--- The selected tab's Id. A Value: the client sets it.
	Selected: CanBeState<string>?,
	Children: Children,
}
```

One child per tab, in order. Only the selected one needs content.

Since 2.0.

### `TextProps`

```luau
export type TextProps = Common & { Text: CanBeState<string | number>, Tone: CanBeState<Tone>?, Motion: CanBeState<Motion>? }
```

Content.

Since 2.0.

### `MarkdownProps`

```luau
export type MarkdownProps = Common & { Text: CanBeState<string> }
```

Since 2.0.

### `CodeProps`

```luau
export type CodeProps = Common & { Text: CanBeState<string>, Language: string? }
```

Since 2.0.

### `TableProps`

```luau
export type TableProps = Common & {
	Columns: CanBeState<{ string }>,
	Rows: CanBeState<{ { string | number } }>,
}
```

One cell per column in every row.

Since 2.0.

### `ListProps`

```luau
export type ListProps = Common & {
	Items: CanBeState<{ Item }>,
	--- The selected Id. A Value: the client sets it.
	Selected: CanBeState<string>?,
	--- Runs when the person opens an item, with its Id.
	OnActivate: ((id: string) -> ())?,
}
```

Since 2.0.

### `TreeProps`

```luau
export type TreeProps = Common & {
	Items: CanBeState<{ TreeItem }>,
	Selected: CanBeState<string>?,
	OnActivate: ((id: string) -> ())?,
}
```

Since 2.0.

### `ProgressProps`

```luau
export type ProgressProps = Common & {
	--- 0 to 1.
	Value: CanBeState<number>,
	Label: CanBeState<string>?,
	Detail: CanBeState<string>?,
}
```

Since 2.0.

### `BadgeProps`

```luau
export type BadgeProps = Common & { Text: CanBeState<string | number>, Tone: CanBeState<Tone>?, Motion: CanBeState<Motion>? }
```

Since 2.0.

### `ChartProps`

```luau
export type ChartProps = Common & {
	Kind: "line" | "bar" | "sparkline",
	Series: CanBeState<{ Series }>,
}
```

Since 2.0.

### `GridProps`

```luau
export type GridProps = Common & {
	Cells: CanBeState<{ string }>,
	--- The tone of each character, as { ["#"] = "accent" }.
	Legend: { [string]: Tone }?,
	--- Draw each cell in the legend as a filled block, not as its character.
	Pixels: CanBeState<boolean>?,
}
```

A grid of cells: one string per row, one character per cell, a space for an empty cell. At most 256 by 256.

Since 2.0.

### `DividerProps`

```luau
export type DividerProps = Common & { Text: CanBeState<string>? }
```

Since 2.0.

### `ButtonProps`

```luau
export type ButtonProps = Common & { Text: CanBeState<string>, OnPress: (() -> ())? }
```

Input. A two-way prop takes a Value: the client sets it, and the tree draws again.

Since 2.0.

### `ToggleProps`

```luau
export type ToggleProps = Common & {
	Label: CanBeState<string>?,
	Value: CanBeState<boolean>?,
	OnChange: ((on: boolean) -> ())?,
}
```

Since 2.0.

### `SelectProps`

```luau
export type SelectProps = Common & {
	Label: CanBeState<string>?,
	Items: CanBeState<{ Item }>,
	--- The selected Id.
	Value: CanBeState<string>?,
	OnChange: ((id: string) -> ())?,
}
```

Since 2.0.

### `InputProps`

```luau
export type InputProps = Common & {
	Label: CanBeState<string>?,
	--- The text; the client sets it as the person types.
	Value: CanBeState<string>?,
	Placeholder: CanBeState<string>?,
	Multiline: boolean?,
	--- Runs on Enter, with the text.
	OnSubmit: ((text: string) -> ())?,
}
```

Since 2.0.

### `FormProps`

```luau
export type FormProps = Common & {
	--- Ids of the plugin's own Options.
	Options: { string },
	--- The submit label; none when nil.
	Submit: string?,
	OnSubmit: (() -> ())?,
}
```

The plugin's own catalog Options, drawn as in the settings form. A change sets the Option as usual.

Since 2.0.

### `Slot`

```luau
export type Slot = "screen" | "sidebar" | "status" | "toast" | "decoration" | "card"
```

Where a mount shows.

```text
screen      the whole window (see Show)
sidebar     a section of the side area, ordered by Order
status      a short segment of the status line (Target: only while
            that thread is on screen)
toast       a short note the client hides after a few seconds
decoration  under a transcript entry (Target, At)
card        a card in a thread after entry At, 0 for the end (Target, At)
```

Since 2.0.

### `Show`

```luau
export type Show = "listed" | "now" | "idle"
```

When a screen mount shows: in the plugin UI list (default), now over the chat until the person closes it, or when the person is idle.

Since 2.0.

### `MountSpec`

```luau
export type MountSpec = {
	--- One address segment: A-Z a-z 0-9 - _ . ~ (1 to 128 characters),
	--- not starting with "panel." (kept for panels). A second mount with
	--- the same Id replaces the first. A plugin has at most 64 mounts.
	Id: string,
	Slot: Slot,
	--- At most 256 bytes.
	Title: string?,
	--- Orders the mounts of one slot, lowest first. Default 0.
	Order: number?,
	--- screen only.
	Show: Show?,
	--- The thread (h7://...): needed for decoration and card; optional for
	--- status, which then shows only while that thread is on screen. Not
	--- for the other slots.
	Target: string?,
	--- decoration (needed) and card only: the entry seq.
	At: number?,
	--- Builds the tree. It runs again when a value it read changes; what
	--- it makes in `scope` lives until the next render. nil takes the
	--- mount down until it returns a node again. A tree has at most 2048
	--- nodes, 64 levels and 128 KiB of text; a refused tree is an
	--- h7/bad_argument and the last good one stays.
	Render: (scope: Scope) -> Node?,
}
```

Since 2.0.

### `MountHandle`

```luau
export type MountHandle = {
	--- Take the mount down for good.
	Remove: (self: MountHandle) -> (),
	--- Render it again at the next frame.
	Refresh: (self: MountHandle) -> (),
}
```

Since 2.0.

### `PaletteSpec`

```luau
export type PaletteSpec = {
	Label: string,
	Colors: {
		normal: string?,
		dim: string?,
		accent: string?,
		ok: string?,
		warn: string?,
		error: string?,
		bg: string?,
		border: string?,
	},
}
```

A palette: colours as #rrggbb, per tone. A plugin has at most 16 accents.

Since 2.0.

### `WordsSpec`

```luau
export type WordsSpec = { Label: string, Words: { string } }
```

Working-line words: 1 to 64, each at most 64 bytes.

Since 2.0.

### `PanelElementKind`

```luau
export type PanelElementKind = "text" | "list" | "table" | "progress" | "form" | "button"
```

A panel element's kind (spec 9.6). The set is fixed: clients choose how each kind looks.

Since 2.0.

### `PanelTone`

```luau
export type PanelTone = "normal" | "dim" | "ok" | "warn" | "error"
```

What a text element means. A meaning, not a colour.

Since 2.0.

### `PanelItem`

```luau
export type PanelItem = {
	Label: string,
	Detail: string?,
}
```

One entry of a list element.

Since 2.0.

### `PanelElement`

```luau
export type PanelElement = {
	Id: string,
	Kind: PanelElementKind,
	Text: string?,
	Tone: PanelTone?,
	Items: { PanelItem }?,
	Columns: { string }?,
	Rows: { { string } }?,
	Label: string?,
	Value: number?,
	Detail: string?,
	Options: { string }?,
	Command: string?,
	Args: string?,
}
```

One panel element. Set Id, Kind and only the fields of that kind; any other field is refused.

```text
text      Text; Tone (default "normal")
list      Items (at most 256)
table     Columns (at most 16); Rows (at most 256), one cell per column
progress  Value from 0 to 1; Label; Detail
form      Options: ids of the plugin's own catalog Options (at most 64)
button    Label; Command, one of the plugin's own commands, registered
          with Input:Command before the panel is set; Args
```

Id is A-Z a-z 0-9 - _ . ~ (at most 64 bytes), unique in its panel. A string is at most 4096 bytes.

Since 2.0.

### `PanelSpec`

```luau
export type PanelSpec = {
	Title: string,
	--- Shown top to bottom.
	Elements: { PanelElement },
}
```

A whole panel. At most 256 bytes of Title, 64 elements, and 128 KiB of strings in all.

Since 2.0.
