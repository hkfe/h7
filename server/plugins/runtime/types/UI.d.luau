--!strict
-- UI and Input: a plugin's surfaces, its panels (spec 9.6) and its
-- commands and keys (spec 9.3, 12). Plugins run on the server only: a
-- surface's Render builds a view tree, the server sends it, and every
-- client draws the same tree. When a value changes the surface renders
-- again, and only what changed goes out.
-- Component props marked CanBeState take live values. Colours are Tokens and
-- animations Presets (apis/theme/Theme.d.luau); Scope, ReadValue, Value,
-- CanBeState and Handle are in apis/_shared/Core.d.luau.
--
-- Collection props (List Items, Table Rows, Tree Nodes, Tabs Tabs) are
-- CanBeState of an item type with optional fields. Luau (luau-lsp 1.71.0)
-- does not push the item type into an inline literal through that union,
-- so annotate the items: a local typed { ListItem }, or each item cast
-- with `:: ListItem`.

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

--- A button. Activating it (Enter, click) calls OnActivate.
--- @since 2.0
export type ButtonProps = Common & {
	Text: CanBeState<string>,
	OnActivate: (() -> ())?,
}

--- Where a surface shows.
---   status   a segment of the status line
---   top      a segment of the top line
---   split    beside or under the chat
---   float    over the chat
---   screen   the whole window
---   panel    a side panel
---   toast    a short line that fades
--- @since 2.0
export type Place = "status" | "top" | "split" | "float" | "screen" | "panel" | "toast"

--- @since 2.0
export type SurfaceSpec = {
	--- One address segment: A-Z a-z 0-9 - _ . ~ (1 to 128 characters). A
	--- second surface with the same Id replaces the first (a new Title,
	--- Place or Order shows at once). A plugin has at most 64 surfaces.
	Id: string,
	--- At most 256 bytes.
	Title: string,
	Place: Place,
	--- Orders the surfaces of one place, lowest first. Default 0. A
	--- finite number.
	Order: number?,
	--- Builds the tree. It runs again whenever a value the plugin holds
	--- changes; what it makes in `scope` lives until the next render. nil
	--- takes the surface down until it renders a node again.
	Render: (scope: Scope) -> Node?,
}

--- @since 2.0
export type SurfaceHandle = {
	--- Take the surface down for good.
	Remove: (self: SurfaceHandle) -> (),
	--- Render it again at the next frame.
	Refresh: (self: SurfaceHandle) -> (),
}

--- A panel element's kind (spec 9.6). The set is fixed: clients choose
--- how each kind looks.
--- @since 2.0
export type PanelElementKind = "text" | "list" | "table" | "progress" | "form" | "button"

--- What a text element means. A meaning, not a colour.
--- @since 2.0
export type PanelTone = "normal" | "dim" | "ok" | "warn" | "error"

--- One entry of a list element.
--- @since 2.0
export type PanelItem = {
	Label: string,
	Detail: string?,
}

--- One panel element. Set Id, Kind and only the fields of that kind; any
--- other field is refused.
---   text      Text; Tone (default "normal")
---   list      Items (at most 256)
---   table     Columns (at most 16); Rows (at most 256), one cell per column
---   progress  Value from 0 to 1; Label; Detail
---   form      Options: ids of the plugin's own catalog Options (at most 64)
---   button    Label; Command, one of the plugin's own commands, registered
---             with Input:Command before the panel is set; Args
--- Id is A-Z a-z 0-9 - _ . ~ (at most 64 bytes), unique in its panel. A
--- string is at most 4096 bytes.
--- @since 2.0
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

--- A whole panel. At most 256 bytes of Title, 64 elements, and 128 KiB of
--- strings in all.
--- @since 2.0
export type PanelSpec = {
	Title: string,
	--- Shown top to bottom.
	Elements: { PanelElement },
}

--- @since 2.0
declare extern type UI with
	--- A surface every client draws.
	--- @since 2.0
	function Surface(self, spec: SurfaceSpec): SurfaceHandle

	--- Shows panel `id` (one address segment, as for a surface Id) with
	--- this title and these elements, replacing the last one set for `id`.
	--- Set the whole panel again on every change: only a panel that differs
	--- from the last one goes out. A plugin has at most 32 panels.
	--- @since 2.0
	function SetPanel(self, id: string, panel: PanelSpec)
	--- Takes panel `id` down. An id with no panel does nothing.
	--- @since 2.0
	function RemovePanel(self, id: string)

	--- Components. Call them with a dot: UI.Text{ Text = "hi" }.
	--- @since 2.0
	Text: (props: TextProps) -> Node
	--- Children left to right.
	--- @since 2.0
	Row: (props: StackProps) -> Node
	--- Children top to bottom.
	--- @since 2.0
	Column: (props: StackProps) -> Node
	--- Children over each other, the last on top.
	--- @since 2.0
	Stack: (props: StackProps) -> Node
	--- @since 2.0
	Box: (props: BoxProps) -> Node
	--- @since 2.0
	Spacer: (props: Common?) -> Node
	--- @since 2.0
	Badge: (props: BadgeProps) -> Node
	--- @since 2.0
	KeyHint: (props: KeyHintProps) -> Node
	--- @since 2.0
	Time: (props: TimeProps) -> Node
	--- @since 2.0
	Spinner: (props: SpinnerProps) -> Node
	--- @since 2.0
	Progress: (props: ProgressProps) -> Node
	--- @since 2.0
	Markdown: (props: MarkdownProps) -> Node
	--- @since 2.0
	Code: (props: CodeProps) -> Node
	--- @since 2.0
	Diff: (props: DiffProps) -> Node
	--- @since 2.0
	List: (props: ListProps) -> Node
	--- @since 2.0
	Table: (props: TableProps) -> Node
	--- @since 2.0
	Tree: (props: TreeProps) -> Node
	--- @since 2.0
	Tabs: (props: TabsProps) -> Node
	--- @since 2.0
	Form: (props: FormProps) -> Node
	--- @since 2.0
	TextField: (props: TextFieldProps) -> Node
	--- @since 2.0
	NumberField: (props: NumberFieldProps) -> Node
	--- @since 2.0
	Toggle: (props: ToggleProps) -> Node
	--- @since 2.0
	Select: (props: SelectProps) -> Node
	--- @since 2.0
	Button: (props: ButtonProps) -> Node
end

--- What a command's handler gets.
--- @since 2.0
export type Invocation = {
	--- Everything after the command's name.
	Args: string,
	--- The thread it was typed in (h7://...), nil outside a thread.
	Thread: string?,
}

--- What a key action's handler gets.
--- @since 2.0
export type KeyInvocation = {
	Thread: string?,
}

--- @since 2.0
declare extern type Input with
	--- Runs `run` for /name. The manifest declares the command. A second
	--- handler for the same name replaces the first. A name is at most 64
	--- bytes; a plugin registers at most 256 commands and 256 keys.
	--- @since 2.0
	function Command(self, name: string, run: (inv: Invocation) -> ()): Handle
	--- Runs `run` for the manifest's [keys.<name>] action.
	--- @since 2.0
	function Key(self, name: string, run: (inv: KeyInvocation) -> ()): Handle
end
