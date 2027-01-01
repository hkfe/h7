--!strict
-- UI and Input: a plugin's mounts, accents and panels (spec 9.6) and its
-- commands and keys (spec 12). Plugins run on the server only. A mount's
-- Render builds a tree of fixed components; every client draws it in its
-- own look. The plugin says what to show, never how: there are no
-- colours, sizes, borders or positions, only a Tone that gives a meaning.
-- When a value the Render read changes, it runs again, and the tree goes
-- out only when it changed. Props marked CanBeState take live values.
-- Scope, ReadValue, Value, CanBeState and Handle are in
-- server/plugins/runtime/types/Core.d.luau.

--- An element of a tree. Opaque: only UI's components make one, so a
--- table literal is not a Node.
--- @since 2.0
declare extern type Node with
end

--- What a layout component takes as children: nodes, or a live list of
--- them (from Scope:ForValues).
--- @since 2.0
export type Children = { Node } | ReadValue<{ Node }>

--- What a node means. The client picks the colour.
--- @since 2.0
export type Tone = "normal" | "dim" | "accent" | "ok" | "warn" | "error"

--- How a Text or Badge moves: a preset the client runs on its own clock
--- (spec 9.6). spin and twinkle put a turning glyph before the words,
--- pulse breathes their colour towards the accent, sweep moves a light
--- across them. Reduced motion shows the still frame.
--- @since 2.0
export type Motion = "spin" | "pulse" | "sweep" | "twinkle"

--- Props every component takes.
--- @since 2.0
export type Common = {
	--- Keeps a node's identity across redraws (at most 128 bytes).
	Key: string?,
	--- false leaves the node out.
	Visible: CanBeState<boolean>?,
	--- Text a client without this component draws instead.
	Fallback: string?,
}

--- One entry of a list, tabs or select. Ids are unique in their node.
--- @since 2.0
export type Item = {
	Id: string,
	Label: string,
	Detail: string?,
	Tone: Tone?,
}

--- One entry of a tree: an item with nested children.
--- @since 2.0
export type TreeItem = {
	Id: string,
	Label: string,
	Detail: string?,
	Tone: Tone?,
	Children: { TreeItem }?,
}

--- One series of a chart.
--- @since 2.0
export type Series = { Label: string?, Values: { number } }

--- Layout. Only these take Children.
--- @since 2.0
export type StackProps = Common & { Title: CanBeState<string>?, Children: Children }
--- @since 2.0
export type RowProps = Common & { Children: Children }
--- Two children side by side, or one over the other.
--- @since 2.0
export type SplitProps = Common & {
	--- The first child's share, 0 to 1. Default (0) is half.
	Ratio: CanBeState<number>?,
	Vertical: CanBeState<boolean>?,
	Children: Children,
}
--- @since 2.0
export type ScrollProps = Common & { Children: Children }
--- One child per tab, in order. Only the selected one needs content.
--- @since 2.0
export type TabsProps = Common & {
	Tabs: CanBeState<{ { Id: string, Label: string } }>,
	--- The selected tab's Id. A Value: the client sets it.
	Selected: CanBeState<string>?,
	Children: Children,
}

--- Content.
--- @since 2.0
export type TextProps = Common & { Text: CanBeState<string | number>, Tone: CanBeState<Tone>?, Motion: CanBeState<Motion>? }
--- @since 2.0
export type MarkdownProps = Common & { Text: CanBeState<string> }
--- @since 2.0
export type CodeProps = Common & { Text: CanBeState<string>, Language: string? }
--- One cell per column in every row.
--- @since 2.0
export type TableProps = Common & {
	Columns: CanBeState<{ string }>,
	Rows: CanBeState<{ { string | number } }>,
}
--- @since 2.0
export type ListProps = Common & {
	Items: CanBeState<{ Item }>,
	--- The selected Id. A Value: the client sets it.
	Selected: CanBeState<string>?,
	--- Runs when the person opens an item, with its Id.
	OnActivate: ((id: string) -> ())?,
}
--- @since 2.0
export type TreeProps = Common & {
	Items: CanBeState<{ TreeItem }>,
	Selected: CanBeState<string>?,
	OnActivate: ((id: string) -> ())?,
}
--- @since 2.0
export type ProgressProps = Common & {
	--- 0 to 1.
	Value: CanBeState<number>,
	Label: CanBeState<string>?,
	Detail: CanBeState<string>?,
}
--- @since 2.0
export type BadgeProps = Common & { Text: CanBeState<string | number>, Tone: CanBeState<Tone>?, Motion: CanBeState<Motion>? }
--- @since 2.0
export type ChartProps = Common & {
	Kind: "line" | "bar" | "sparkline",
	Series: CanBeState<{ Series }>,
}
--- A grid of cells: one string per row, one character per cell, a space
--- for an empty cell. At most 256 by 256.
--- @since 2.0
export type GridProps = Common & {
	Cells: CanBeState<{ string }>,
	--- The tone of each character, as { ["#"] = "accent" }.
	Legend: { [string]: Tone }?,
	--- Draw each cell in the legend as a filled block, not as its character.
	Pixels: CanBeState<boolean>?,
}
--- @since 2.0
export type DividerProps = Common & { Text: CanBeState<string>? }

--- Input. A two-way prop takes a Value: the client sets it, and the
--- tree draws again.
--- @since 2.0
export type ButtonProps = Common & { Text: CanBeState<string>, OnPress: (() -> ())? }
--- @since 2.0
export type ToggleProps = Common & {
	Label: CanBeState<string>?,
	Value: CanBeState<boolean>?,
	OnChange: ((on: boolean) -> ())?,
}
--- @since 2.0
export type SelectProps = Common & {
	Label: CanBeState<string>?,
	Items: CanBeState<{ Item }>,
	--- The selected Id.
	Value: CanBeState<string>?,
	OnChange: ((id: string) -> ())?,
}
--- @since 2.0
export type InputProps = Common & {
	Label: CanBeState<string>?,
	--- The text; the client sets it as the person types.
	Value: CanBeState<string>?,
	Placeholder: CanBeState<string>?,
	Multiline: boolean?,
	--- Runs on Enter, with the text.
	OnSubmit: ((text: string) -> ())?,
}
--- The plugin's own catalog Options, drawn as in the settings form. A
--- change sets the Option as usual.
--- @since 2.0
export type FormProps = Common & {
	--- The plugin's own setting keys (`model`, not `<plugin>/model`).
	Options: { string },
	--- The submit label; none when nil.
	Submit: string?,
	OnSubmit: (() -> ())?,
}

--- Where a mount shows.
---   screen      the whole window (see Show)
---   sidebar     a section of the side area, ordered by Order
---   status      a short segment of the status line (Target: only while
---               that thread is on screen)
---   toast       a short note the client hides after a few seconds
---   decoration  under a transcript entry (Target, At)
---   card        a card in a thread after entry At, 0 for the end (Target, At)
--- @since 2.0
export type Slot = "screen" | "sidebar" | "status" | "toast" | "decoration" | "card"

--- When a screen mount shows: in the plugin UI list (default), now over
--- the chat until the person closes it, or when the person is idle.
--- @since 2.0
export type Show = "listed" | "now" | "idle"

--- @since 2.0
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
	--- The window that draws it: a Caller, or "all" for every window.
	--- Default: the caller of the handler that mounts it, or every
	--- window outside a handler.
	--- @since 2.0
	To: (Caller | "all")?,
	--- Runs when the person closes it, or when the session of the only
	--- window that draws it ends (the mount then goes).
	--- @since 2.0
	OnClose: (() -> ())?,
	--- A picker provider's mount (the interface picker 1.0) hears the ask
	--- a window shows here: "ask_shown", "ask_query" or "ask_highlight",
	--- with the event as the interface types it. The mount draws again
	--- after it. It draws only: no call answers the ask.
	--- @since 3.0
	OnAsk: ((kind: string, event: { [string]: any }) -> ())?,
	--- Builds the tree. It runs again when a value it read changes; what
	--- it makes in `scope` lives until the next render. nil takes the
	--- mount down until it returns a node again. A tree has at most 2048
	--- nodes, 64 levels and 128 KiB of text; a refused tree is an
	--- h7/bad_argument and the last good one stays.
	Render: (scope: Scope) -> Node?,
}

--- @since 2.0
export type MountHandle = {
	--- Take the mount down for good.
	Remove: (self: MountHandle) -> (),
	--- Render it again at the next frame.
	Refresh: (self: MountHandle) -> (),
}

--- A palette: colours as #rrggbb, per tone. A plugin has at most 16
--- accents.
--- @since 2.0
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

--- Working-line words: 1 to 64, each at most 64 bytes.
--- @since 2.0
export type WordsSpec = { Label: string, Words: { string } }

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
---   form      Options: the plugin's own setting keys (at most 64)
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
	--- The window that draws it: a Caller, or "all" for every window.
	--- Default: the window it already has; for a new panel, the caller
	--- of the handler that sets it, or every window outside a handler.
	--- @since 2.0
	To: (Caller | "all")?,
	--- Runs when the person closes it, or when the session of the only
	--- window that draws it ends (the panel then goes).
	--- @since 2.0
	OnClose: (() -> ())?,
	--- When it shows, as a screen mount's Show. Default "listed".
	--- @since 2.0
	Show: Show?,
}

--- @since 2.0

--- The window that started the work: opaque. Compare two with ==, and
--- pass one to UI calls as `to`.
--- @since 2.0
declare extern type Caller with
end

--- A view a window shows: one of this plugin's mounts by id (a panel is
--- "panel.<id>"), a thread, a picker (a catalog Option id such as
--- "model"), or "settings", "plugins" or "help".
--- @since 2.0
export type ViewRef = string | { Thread: string } | { Picker: string }

--- One answer a pick or a multi offers.
--- @since 2.0
export type Choice = {
	Id: string,
	Label: string,
	Detail: string?,
	--- The heading the window lists it under.
	--- @since 3.0
	Group: string?,
	--- More words a search finds it by. At most 16.
	--- @since 3.0
	Keywords: { string }?,
}

--- One page of a paged ask's choices: at most 200, and whether a next
--- page has more.
--- @since 3.0
export type AskPage = {
	Choices: { Choice },
	More: boolean?,
}

--- A question for the person. A pick and a multi need Choices or a Source.
--- @since 2.0
export type AskSpec = {
	--- "multi" (since 3.0): the person picks any number of the choices.
	Form: "confirm" | "pick" | "multi" | "text",
	--- At most 4096 bytes.
	Question: string,
	--- pick and multi only: at most 200. Page a longer list with Source.
	Choices: { Choice }?,
	--- pick and multi only, instead of Choices: gives one page of the
	--- choices for what the person typed (empty for all). Page 1 is the
	--- first. A window asks for pages from the first, with an empty query,
	--- until one has no More or it has listed enough; the TUI lists up to
	--- 1,000 and says when more are left. It may wait.
	--- @since 3.0
	Source: ((query: string, page: number) -> AskPage)?,
	Default: string?,
	Placeholder: string?,
	TimeoutMs: number?,
	--- pick and multi only: the id of one of this plugin's mounts, which
	--- the window draws beside the list. It hears the highlighted id as a
	--- UI event, and redraws as the highlight moves.
	--- @since 3.0
	Preview: string?,
	--- text only: a regex the whole answer must match, at most 512 bytes.
	--- The window checks it before it sends, and the server checks it again.
	--- @since 3.0
	Pattern: string?,
	--- Who may answer: any window (the default), or only the caller's.
	--- "caller" needs a caller.
	--- @since 3.0
	Who: ("any" | "caller")?,
}

--- How an ask ended. Value is the answer: "yes" or "no" for a confirm,
--- the choice's Id for a pick, the text for a text, and for a multi the
--- JSON list of the ids picked. Values is that list as a table, for a
--- multi only. Ok is true when the person answered (a confirm: with
--- "yes").
--- @since 2.0
export type Answer = {
	Ok: boolean,
	Value: string?,
	--- @since 3.0
	Values: { string }?,
	Outcome: "answered" | "timeout" | "cancelled" | "declined",
}

--- A reply: its text, or the text and a tone.
--- @since 2.0
export type ReplySpec = string | { Text: string, Tone: ("normal" | "ok" | "warn" | "error")? }

--- How a note shows. TtlMs: 0 means 5000, at most 60000. A newer note
--- of the same Group replaces the older one.
--- @since 2.0
export type NotifyOpts = {
	Tone: ("normal" | "ok" | "warn" | "error")?,
	TtlMs: number?,
	Group: string?,
	To: (Caller | "all")?,
}

--- @since 2.0
declare extern type UI with
	--- Shows a tree in a slot.
	--- @since 2.0
	function Mount(self, spec: MountSpec): MountHandle
	--- Takes mount `id` down. An id with no mount does nothing.
	--- @since 2.0
	function Unmount(self, id: string)

	--- Offers a palette the person can pick in a client. Set it whole;
	--- only a change goes out.
	--- @since 2.0
	function Palette(self, id: string, spec: PaletteSpec)
	--- Offers working-line words the person can pick in a client.
	--- @since 2.0
	function Words(self, id: string, spec: WordsSpec)
	--- Takes palette or words `id` away.
	--- @since 2.0
	function RemoveAccent(self, id: string)

	--- Shows panel `id` (one address segment, at most 122 characters)
	--- with this title and these elements, replacing the last one set for
	--- `id`. Set the whole panel again on every change: only a panel that
	--- differs from the last one goes out. Clients show it as a screen
	--- mount "panel.<id>", so UI:Open("panel.<id>") opens it. A plugin
	--- has at most 32 panels.
	--- @since 2.0
	function SetPanel(self, id: string, panel: PanelSpec)
	--- Takes panel `id` down. An id with no panel does nothing.
	--- @since 2.0
	function RemovePanel(self, id: string)

	--- Shows a view in a window and moves focus to it. `to` defaults to
	--- the caller of the handler this runs in, else the person's most
	--- recently active window. "all" needs the ui scope broadcast. A
	--- string names one of this plugin's own mounts; another plugin's is
	--- h7/intent_not_yours.
	--- @since 2.0
	function Open(self, view: ViewRef, to: (Caller | "all")?)
	--- Brings an open view forward; one that is not open is opened.
	--- @since 2.0
	function Focus(self, view: ViewRef, to: (Caller | "all")?)
	--- Closes a view. Closing a closed view does nothing.
	--- @since 2.0
	function Close(self, view: ViewRef, to: (Caller | "all")?)
	--- Asks the person and waits for the answer. Call it in a handler or
	--- a task: it yields.
	--- @since 2.0
	function Ask(self, spec: AskSpec, to: Caller?): Answer
	--- A short note that goes away by itself. With no caller it shows in
	--- every window.
	--- @since 2.0
	function Notify(self, text: string, opts: NotifyOpts?)

	--- Components. Call them with a dot: UI.Text{ Text = "hi" }.
	--- Top to bottom.
	--- @since 2.0
	Stack: (props: StackProps) -> Node
	--- Left to right.
	--- @since 2.0
	Row: (props: RowProps) -> Node
	--- @since 2.0
	Split: (props: SplitProps) -> Node
	--- @since 2.0
	Scroll: (props: ScrollProps) -> Node
	--- @since 2.0
	Tabs: (props: TabsProps) -> Node
	--- @since 2.0
	Text: (props: TextProps) -> Node
	--- @since 2.0
	Markdown: (props: MarkdownProps) -> Node
	--- @since 2.0
	Code: (props: CodeProps) -> Node
	--- @since 2.0
	Table: (props: TableProps) -> Node
	--- @since 2.0
	List: (props: ListProps) -> Node
	--- @since 2.0
	Tree: (props: TreeProps) -> Node
	--- @since 2.0
	Progress: (props: ProgressProps) -> Node
	--- @since 2.0
	Badge: (props: BadgeProps) -> Node
	--- @since 2.0
	Chart: (props: ChartProps) -> Node
	--- @since 2.0
	Grid: (props: GridProps) -> Node
	--- @since 2.0
	Divider: (props: DividerProps?) -> Node
	--- @since 2.0
	Button: (props: ButtonProps) -> Node
	--- @since 2.0
	Toggle: (props: ToggleProps) -> Node
	--- @since 2.0
	Select: (props: SelectProps) -> Node
	--- @since 2.0
	Input: (props: InputProps) -> Node
	--- @since 2.0
	Form: (props: FormProps) -> Node
end

--- What a command's or key's handler gets. The handler's return value
--- is its reply: return "Saved" or { Text = ..., Tone = "warn" }, or
--- nothing. Reply and Fail answer once, also later from a spawned task;
--- a reply not given within 60 s is closed with
--- h7/plugin_command_unhandled.
--- @since 2.0
export type Invocation = {
	--- Everything after the command's name; "" for a key.
	Args: string,
	--- The thread it was typed in (h7://...), nil outside a thread.
	Thread: string?,
	--- The window that ran it; nil when no window did.
	--- @since 2.0
	Caller: Caller?,
	--- @since 2.0
	Reply: (self: Invocation, reply: ReplySpec) -> (),
	--- Replies with an error: text, or an H7Error (h7:Error), whose code
	--- and next step the reply carries.
	--- @since 2.0
	Fail: (self: Invocation, err: string | H7Error) -> (),
	--- As UI:Open, to this caller.
	--- @since 2.0
	Open: (self: Invocation, view: ViewRef) -> (),
	--- @since 2.0
	Focus: (self: Invocation, view: ViewRef) -> (),
	--- @since 2.0
	Close: (self: Invocation, view: ViewRef) -> (),
	--- As UI:Ask, to this caller. It yields.
	--- @since 2.0
	Ask: (self: Invocation, spec: AskSpec) -> Answer,
	--- @since 2.0
	Notify: (self: Invocation, text: string, tone: ("normal" | "ok" | "warn" | "error")?) -> (),
}

--- What a key action's handler gets: an Invocation whose Args is "".
--- @since 2.0
export type KeyInvocation = Invocation

--- @since 2.0
declare extern type Input with
	--- Runs `run` for /name. The manifest declares the command. A second
	--- handler for the same name replaces the first. A name is at most 64
	--- bytes; a plugin registers at most 256 commands and 256 keys.
	--- @since 2.0
	function Command(self, name: string, run: (inv: Invocation) -> ...any): Handle
	--- Runs `run` for the manifest's [keys.<name>] action.
	--- @since 2.0
	function Key(self, name: string, run: (inv: KeyInvocation) -> ...any): Handle
	--- Completes the arguments of /command that the manifest marks
	--- `complete = true`. `complete` gets the argument's name, what the
	--- person typed of it so far (empty for all) and the thread the window
	--- shows, and returns at most 200 choices. It may wait. A second
	--- completer for the same command replaces the first.
	--- @since 3.0
	function Complete(
		self,
		command: string,
		complete: (arg: string, partial: string, thread: string?) -> { Choice }
	): Handle
end
