--!strict
-- UI: surfaces and components. Plugin UI runs on the server: a render function
-- builds a tree once per window, bound values keep it current, and every
-- client gets the same view description. See View.d.luau for the components.

--- Bars that take segments.
---   status          right side of the status line under the composer
---   top             right corner of the top line
---   composer.left   bottom-left edge of the composer box
---   composer.right  bottom-right edge of the composer box
---   winbar          a line at the top of the transcript (per window)
--- @since 2.0
export type BarName = "status" | "top" | "composer.left" | "composer.right" | "winbar"

--- Transcript rows a decoration can attach to. "batch" is a folded batch:
--- three or more tool calls with nothing between them fold into one row
--- once the model moves on. Its calls keep their own "tool" rows, shown
--- when the batch is opened.
--- @since 2.0
export type RowKind = "user" | "assistant" | "thinking" | "tool" | "batch" | "notice" | "custom"

--- Where a decoration draws relative to its row.
---   replace  instead of the row's body (the base row stays as the fallback)
---   below    lines under the row
---   label    a few words after the row's summary (today's ctx.label)
---   gutter   a one-cell marker left of the row
--- Any plugin with the UI service may replace any row, tool rows included.
--- Rows with a pending approval are refused: approval cards are core's and
--- can never be decorated, hidden or replaced (spec 9.5).
--- @since 2.0
export type Placement = "replace" | "below" | "label" | "gutter"

--- A transcript row as a decoration (or a transcript-mode key) sees it.
--- The UI service alone sees a row's kind and id; its content (the tool
--- call, its result, the thinking text) needs sessions.read, like the
--- Session fields.
--- @since 2.0
declare extern type ChatRow with
	--- The entry id: a tool call id, a thinking block id or a message id.
	--- A batch row has its own id, "batch:" and its first tool call's id,
	--- so it never shares one with that call's own "tool" row (both show
	--- when the batch is open).
	--- @since 2.0
	Id: string
	--- @since 2.0
	Kind: RowKind
	--- @since 2.0
	Session: Session
	--- For tool rows.
	--- @scope sessions.read
	--- @since 2.0
	Tool: ToolCall?
	--- For tool rows: nil until the result comes.
	--- @scope sessions.read
	--- @since 2.0
	Result: ReadValue<ToolResult?>
	--- For batch rows: its tool calls, in order (for a "6 Task · 3 Read"
	--- label). A batch row is made once folded, so the list does not change.
	--- @scope sessions.read
	--- @since 2.0
	Batch: { ToolCall }?
	--- For thinking rows.
	--- @scope sessions.read
	--- @since 2.0
	Thinking: ThinkingBlock?
	--- For a tool row that started a subagent (Task/Agent): its id.
	--- @since 2.0
	AgentId: string?
	--- True while the row's item is still running or streaming.
	--- @since 2.0
	Live: ReadValue<boolean>
end

--- What a render function may return: a node, nothing, or live either. A
--- render function runs once per surface and has no use(); for a part that
--- follows live values, return scope:Computed(function(use, scope) ... end).
--- @since 2.0
export type Rendered = CanBeState<Node?>

--- Keys handled while a surface has focus, by key name ("enter", "q",
--- "ctrl+e"). Each becomes an Input action "<plugin>.<surface>.<key>" the user
--- can remap; which-key lists them. Esc always closes floats and screens.
--- A key H7 reserves (ctrl+c, ctrl+d and the rest Input:Map lists) is never
--- a surface key, as with Map and Rebind: it is dropped from Keys, and
--- core's action runs.
--- @since 2.0
export type SurfaceKeys = { [string]: { Desc: string, Run: (win: Window) -> () } }

--- @since 2.0
export type SegmentSpec = {
	Id: string,
	Bar: BarName,
	--- Lower first. Ties sort by plugin name.
	Order: number?,
	Render: (scope: Scope, win: Window) -> Rendered,
}

--- @since 2.0
export type DecorationSpec = {
	Id: string,
	Rows: RowKind | { RowKind },
	--- For tool rows: only these kinds. For batch rows: batches with at
	--- least one call of these kinds.
	ToolKinds: { ToolKind }?,
	Place: Placement,
	--- Called once per row per window while the row is on screen.
	--- Return nil to leave a row undecorated.
	Render: (scope: Scope, row: ChatRow, win: Window) -> Rendered,
	--- Enter on the focused row, or a click on it.
	OnActivate: ((row: ChatRow, win: Window) -> ())?,
}

--- @since 2.0
export type SplitSpec = {
	Id: string,
	Side: "left" | "right" | "bottom",
	--- Columns (or rows for bottom); a number below 1 is a fraction.
	Size: number,
	--- Below this window width the split shows as a float instead.
	MinColumns: number?,
	Title: CanBeState<string>?,
	Keys: SurfaceKeys?,
	--- props is what Open or Toggle passed.
	Render: (scope: Scope, win: Window, props: any) -> Rendered,
}

--- @since 2.0
export type FloatSpec = {
	Id: string,
	Anchor: ("center" | "top" | "bottom" | "bottom-right" | "cursor")?,
	Width: number?,
	Height: number?,
	Title: CanBeState<string>?,
	Right: CanBeState<string>?,
	Footer: CanBeState<string>?,
	--- True (default): takes the keys until closed.
	Focus: boolean?,
	Keys: SurfaceKeys?,
	--- props is what Open or Toggle passed.
	Render: (scope: Scope, win: Window, props: any) -> Rendered,
}

--- A full-window screen over the chat (stacked; Esc pops).
--- @since 2.0
export type ScreenSpec = {
	Id: string,
	Title: CanBeState<string>?,
	Keys: SurfaceKeys?,
	--- True: any key closes the screen, a screen saver. That key goes
	--- nowhere else: not to Keys, not to the action it is bound to. A key
	--- H7 reserves (ctrl+c, ctrl+d and the rest Input:Map lists) closes the
	--- screen and still runs its own action, so quit and interrupt always
	--- work. A card shown over the screen still takes its own keys first.
	AnyKeyCloses: boolean?,
	Render: (scope: Scope, win: Window, props: any) -> Rendered,
}

--- @since 2.0
export type CustomRowSpec = {
	Id: string,
	--- The entry id to place it after; nil for the end of the transcript.
	After: string?,
	Render: (scope: Scope, win: Window) -> Rendered,
}

--- A surface registered once that each window can open.
--- @since 2.0
export type Openable = Handle & {
	Open: (self: Openable, win: Window, props: any?) -> (),
	Close: (self: Openable, win: Window) -> (),
	Toggle: (self: Openable, win: Window, props: any?) -> (),
	IsOpen: (self: Openable, win: Window) -> ReadValue<boolean>,
	--- Fires when the user or the plugin closed it in a window.
	Closed: Signal<Window>,
}

--- @since 2.0
export type WorkingWordsOptions = {
	EveryMs: number?,
	Anim: Preset?,
}

declare extern type UI with
	--- A segment in a bar, rendered once per window.
	--- @since 2.0
	function Segment(self, spec: SegmentSpec): Handle
	--- Decorate transcript rows.
	--- @since 2.0
	function Decorate(self, spec: DecorationSpec): Handle
	--- A row of the plugin's own in a thread's transcript (not saved with the chat).
	--- @since 2.0
	function InsertRow(self, session: Session, spec: CustomRowSpec): Handle
	--- A side or bottom split. Splits, floats and screens stack under
	--- approval and question cards, never over them (spec 9.5).
	--- @since 2.0
	function Split(self, spec: SplitSpec): Openable
	--- A float over the chat, and under any approval or question card.
	--- @since 2.0
	function Float(self, spec: FloatSpec): Openable
	--- A full-window screen. A pending approval or question card still
	--- shows over it.
	--- @since 2.0
	function Screen(self, spec: ScreenSpec): Openable
	--- A short line that fades: in one window, every window showing a thread,
	--- or (nil) every window.
	--- @since 2.0
	function Toast(self, target: (Window | Session)?, text: string, level: Level?): ()
	--- A notice line in a thread's transcript.
	--- @since 2.0
	function Notice(self, session: Session, text: string, level: Level?): ()
	--- The words on the working line while the agent thinks. Lasting: not while
	--- a lazy plugin loads.
	--- @since 2.0
	function SetWorkingWords(self, words: { string }, opts: WorkingWordsOptions?): ()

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
	List: (props: ListProps) -> Node
	--- @since 2.0
	Table: (props: TableProps) -> Node
	--- @since 2.0
	Tree: (props: TreeProps) -> Node
	--- @since 2.0
	Tabs: (props: TabsProps) -> Node
	--- @since 2.0
	Progress: (props: ProgressProps) -> Node
	--- @since 2.0
	Spinner: (props: SpinnerProps) -> Node
	--- @since 2.0
	Badge: (props: BadgeProps) -> Node
	--- @since 2.0
	KeyHint: (props: KeyHintProps) -> Node
	--- @since 2.0
	Time: (props: TimeProps) -> Node
	--- @since 2.0
	Markdown: (props: MarkdownProps) -> Node
	--- @since 2.0
	Code: (props: CodeProps) -> Node
	--- @since 2.0
	Diff: (props: DiffProps) -> Node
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
end
