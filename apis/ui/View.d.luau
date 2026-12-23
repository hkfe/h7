--!strict
-- View: the component set. A component call returns a Node description; the
-- server keeps the tree per window, diffs it when a bound value changes and
-- sends patches. Props marked CanBeState take live values. Colours are Tokens.
--
-- Collection props (List Items, Table Rows, Tree Nodes, Tabs Tabs) are
-- CanBeState of an item type with optional fields. Luau (luau-lsp 1.71.0)
-- does not push the item type into an inline literal through that union,
-- so annotate the items: a local typed { ListItem }, or each item cast
-- with `:: ListItem`. ui/examples/collections.luau shows both;
-- apis/_fail/inline-list-items.luau tracks the gap.

--- An element of a view tree. Opaque: only UI's components make one, so a
--- table literal is not a Node (apis/_fail/node-is-opaque.luau).
--- @since 2.0
declare extern type Node with
end

--- What a container accepts as children: nodes, or a live list of them
--- (from Scope:ForValues).
--- @since 2.0
export type Children = { Node } | ReadValue<{ Node }>

--- @since 2.0
export type Length = number | "fill" | "fit"

--- Props every component takes.
--- @since 2.0
export type Common = {
	--- Keeps a child's identity across redraws in a live list.
	Key: string?,
	Visible: CanBeState<boolean>?,
	Width: CanBeState<Length>?,
	Height: CanBeState<Length>?,
	--- Share spare room with siblings that also grow.
	Grow: number?,
	--- Text a client without this component draws instead.
	Fallback: string?,
}

--- @since 2.0
export type TextStyle = {
	Color: CanBeState<Token>?,
	Bg: CanBeState<Token>?,
	Bold: CanBeState<boolean>?,
	Dim: CanBeState<boolean>?,
	Italic: CanBeState<boolean>?,
	Underline: CanBeState<boolean>?,
	--- Runs on the client's frame clock; nil for none.
	Anim: CanBeState<Preset?>?,
}

--- @since 2.0
export type TextProps = Common & TextStyle & {
	Text: CanBeState<string>,
	--- What happens when the text is wider than its room. Default "ellipsis".
	Overflow: ("wrap" | "clip" | "ellipsis")?,
}

--- @since 2.0
export type StackProps = Common & {
	Children: Children,
	--- Cells between children.
	Gap: number?,
	Align: ("start" | "center" | "end")?,
}

--- A bordered box.
--- @since 2.0
export type BoxProps = Common & {
	Children: Children,
	Title: CanBeState<string>?,
	--- Shown at the right of the top edge.
	Right: CanBeState<string>?,
	--- Shown on the bottom edge.
	Footer: CanBeState<string>?,
	Border: ("round" | "single" | "none")?,
	BorderColor: CanBeState<Token>?,
	Bg: CanBeState<Token>?,
	Padding: number?,
}

--- One row of a List. Activating it (Enter, click) calls OnActivate.
--- @since 2.0
export type ListItem = {
	Id: string,
	Content: Node,
	Depth: number?,
	--- Headings are skipped by the selection.
	Heading: boolean?,
	Dim: boolean?,
}

--- @since 2.0
export type ListProps = Common & {
	Items: CanBeState<{ ListItem }>,
	--- Two-way: the client moves it, the plugin may set it.
	Selected: Value<string?>?,
	OnActivate: ((id: string) -> ())?,
	Empty: CanBeState<string>?,
}

--- @since 2.0
export type Column = {
	Key: string,
	Title: string?,
	Align: ("left" | "right")?,
	Min: number?,
	Max: number?,
	--- Takes a share of spare width.
	Flex: boolean?,
	--- Higher numbers drop first when the window is narrow; 0 never drops.
	Drop: number?,
}

--- @since 2.0
export type TableRow = {
	Id: string,
	--- Read-only, so a typed { [string]: string } or { [string]: Node } is
	--- accepted too.
	Cells: { read [string]: Node | string },
	Glyph: Node?,
	Mark: Node?,
	Depth: number?,
	Heading: boolean?,
	Dim: boolean?,
}

--- @since 2.0
export type TableProps = Common & {
	Columns: { Column },
	Rows: CanBeState<{ TableRow }>,
	Selected: Value<string?>?,
	OnActivate: ((id: string) -> ())?,
	--- Show column titles. Default false.
	Header: boolean?,
	Empty: CanBeState<string>?,
}

--- @since 2.0
export type TreeNode = {
	Id: string,
	Content: Node,
	Children: { TreeNode }?,
}

--- @since 2.0
export type TreeProps = Common & {
	Nodes: CanBeState<{ TreeNode }>,
	--- Ids of open nodes; two-way.
	Open: Value<{ [string]: boolean }>?,
	Selected: Value<string?>?,
	OnActivate: ((id: string) -> ())?,
}

--- @since 2.0
export type Tab = { Id: string, Title: string, Badge: CanBeState<string?>? }

--- Tab and shift+tab move between tabs while the tabs have focus.
--- @since 2.0
export type TabsProps = Common & {
	Tabs: CanBeState<{ Tab }>,
	Selected: Value<string>,
	--- The selected tab's content.
	Content: CanBeState<Node>,
}

--- @since 2.0
export type ProgressProps = Common & {
	--- 0 to 1.
	Progress: CanBeState<number>,
	Color: CanBeState<Token>?,
	Track: CanBeState<Token>?,
	Label: CanBeState<string>?,
}

--- @since 2.0
export type SpinnerProps = Common & {
	Preset: Preset?,
	Color: CanBeState<Token>?,
	--- False shows the still frame.
	Spinning: CanBeState<boolean>?,
}

--- @since 2.0
export type BadgeProps = Common & {
	Text: CanBeState<string>,
	Color: CanBeState<Token>?,
	Bg: CanBeState<Token>?,
}

--- "enter open · esc back", in the hint style.
--- @since 2.0
export type KeyHintProps = Common & {
	Keys: CanBeState<{ { string } }>,
}

--- A time the client keeps current.
--- @since 2.0
export type TimeProps = Common & TextStyle & {
	AtMs: CanBeState<number>,
	--- "ago": 3m · "elapsed": 1:12 · "clock": 14:05.
	Format: ("ago" | "elapsed" | "clock")?,
}

--- @since 2.0
export type MarkdownProps = Common & { Text: CanBeState<string> }

--- @since 2.0
export type CodeProps = Common & {
	Text: CanBeState<string>,
	Language: string?,
	LineNumbers: boolean?,
	StartLine: number?,
}

--- @since 2.0
export type DiffProps = Common & {
	--- A unified diff.
	Patch: CanBeState<string>,
	Path: string?,
	--- Lines of context to keep around each hunk. Default 3.
	Context: number?,
}

--- Fields bind to Values: the client edits them and the server sets them.
--- @since 2.0
export type FieldCommon = Common & {
	Label: string,
	Help: string?,
	--- Shown under the field; a check error, say.
	Error: CanBeState<string?>?,
}

--- @since 2.0
export type TextFieldProps = FieldCommon & {
	Value: Value<string>,
	Placeholder: string?,
	Multiline: boolean?,
}

--- @since 2.0
export type NumberFieldProps = FieldCommon & {
	Value: Value<number>,
	Min: number?,
	Max: number?,
	Step: number?,
}

--- @since 2.0
export type ToggleProps = FieldCommon & { Value: Value<boolean> }

--- @since 2.0
export type SelectProps = FieldCommon & {
	Value: Value<string>,
	Options: CanBeState<{ { Value: string, Label: string } }>,
}

--- ctrl+s or the submit button calls OnSubmit; Esc calls OnCancel.
--- @since 2.0
export type FormProps = Common & {
	Fields: Children,
	SubmitLabel: string?,
	OnSubmit: () -> (),
	OnCancel: (() -> ())?,
}
