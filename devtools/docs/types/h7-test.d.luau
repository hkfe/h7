--!strict
-- The plugin API bundle the guides in docs/plugins/guide document, as
-- devtools/apigen wrote it from apis/ until 0.6.1 removed both: the docs
-- examples check (devtools/docs/examples.py) type-checks against it.

-- apis/_shared/Core.d.luau
-- Shared types every service uses. Part of the generated bundle; not a service.
-- Reactive constructors live on Scope (Fusion 0.3 style): reactivity is not a
-- capability, so it needs no service and no permission.

--- A subscription to a Signal. Disconnecting twice is harmless.
--- @since 2.0
declare extern type Connection with
	--- False once disconnected, or once the plugin unloads.
	--- @since 2.0
	Connected: boolean
	--- Stop receiving the signal.
	--- @since 2.0
	function Disconnect(self): ()
end

--- A one-off event, Roblox style. Handlers run as tasks of the plugin, under
--- the event budget, after the code that fired the signal has returned.
--- Signal and ReadValue fields are `read`, and `self` does not name T, so
--- both are covariant: a ReadValue<number> is accepted where a
--- ReadValue<number?> or a CanBeState<Length> is expected. The cost: `self`
--- is checked by shape only (AnySignal, AnyReadValue), so a call without a
--- receiver is an error but another signal or value of a different T is not.
--- @since 2.0
export type Signal<T...> = {
	--- Call fn every time the signal fires, until disconnected or unload.
	read Connect: (self: AnySignal, fn: (T...) -> ()) -> Connection,
	--- Call fn the next time only.
	read Once: (self: AnySignal, fn: (T...) -> ()) -> Connection,
	--- Yield the current task until the signal fires; returns its arguments.
	--- Only inside a task (a handler, command, Tasks:Spawn); errors elsewhere.
	read Wait: (self: AnySignal) -> T...,
}

--- The receiver of a Signal's methods: any signal, whatever it carries.
--- @since 2.0
export type AnySignal = {
	read Connect: (self: any, fn: any) -> Connection,
	read Once: (self: any, fn: any) -> Connection,
	read Wait: (self: any) -> ...any,
}

--- Live state owned by H7 or another plugin. Read with :Get() once, or with
--- use() inside a Computed or a ForValues/ForPairs callback, which then
--- re-runs on change. A render function runs once and gets no use(): for
--- a live part, return (or pass as a prop) scope:Computed(function(use) ...).
--- @since 2.0
export type ReadValue<T> = {
	--- The current value. Never yields.
	read Get: (self: AnyReadValue) -> T,
	--- Fires after the value changed, with the new value.
	read Changed: Signal<T>,
}

--- The receiver of ReadValue.Get: any live value, whatever it holds.
--- @since 2.0
export type AnyReadValue = {
	read Get: (self: any) -> unknown,
	read Changed: AnySignal,
}

--- State a plugin owns. Setting an equal value (==, or deep-equal for plain
--- tables) does not fire Changed. It is a ReadValue with Set, spelled out
--- because Luau rejects w:Get() on an intersection with ReadValue<T>.
--- @since 2.0
export type Value<T> = {
	read Get: (self: AnyReadValue) -> T,
	read Changed: Signal<T>,
	Set: (self: Value<T>, value: T) -> (),
}

--- A prop that accepts a constant or live state.
--- @since 2.0
export type CanBeState<T> = T | ReadValue<T>

--- Reads a value and records it as a dependency of the running Computed or
--- ForValues/ForPairs callback. Render functions get none: they build the
--- tree once, and a scope:Computed inside them re-runs on change.
--- @since 2.0
export type Use = <T>(value: ReadValue<T>) -> T

--- Watches values for changes outside rendering.
--- @since 2.0
export type Observer = {
	--- Run fn after each change; returns the disconnect function.
	OnChange: (self: Observer, fn: () -> ()) -> () -> (),
	--- Run fn now and after each change.
	OnBind: (self: Observer, fn: () -> ()) -> () -> (),
}

--- Owns reactive objects and cleanups. A render function gets a fresh scope
--- each time its surface opens; the scope is cleaned when the surface closes
--- or the window goes. h7.Root lives as long as the plugin. When the plugin
--- unloads, its scopes are dropped without being cleaned: cleanup functions
--- do not run, and Connections and Handles are dropped.
--- @since 2.0
export type Scope = {
	Value: <T>(self: Scope, initial: T) -> Value<T>,
	--- A value derived from others. fn must not yield or have side effects.
	--- `scope` is fresh for each run: create the nodes and values of a
	--- conditional subtree there. The last run's scope is cleaned once the
	--- next run succeeds, so both are live while it runs; a run that fails
	--- keeps the last one. fn may leave it out
	--- (function(use) ... end); the scope is variadic so the result type is
	--- still inferred then. Annotate it to call its methods,
	--- function(use, scope: Scope): Luau does not infer a callback's
	--- parameters through a generic method. A parameter of another type is
	--- refused (apis/_fail/computed-extra-parameter.luau). Known gap: a
	--- second Scope parameter type-checks, and is nil at run time; no
	--- signature luau-lsp 1.71.0 accepts both refuses it and keeps the
	--- result inferred for function(use).
	Computed: <T>(self: Scope, fn: (use: Use, ...Scope) -> T) -> ReadValue<T>,
	--- A list derived item by item: fn re-runs only for changed items.
	--- Name all three parameters and annotate item (function(use, _scope,
	--- item: string)), or annotate the result local: an unannotated
	--- callback that returns its item is made generic and O is not found.
	--- Annotate scope to use it.
	ForValues: <I, O>(self: Scope, list: CanBeState<{ I }>, fn: (use: Use, scope: Scope, item: I) -> O) -> ReadValue<{ O }>,
	--- A map derived pair by pair. Name all four parameters and annotate key
	--- and value (function(use, _scope, k: string, v: number)), or annotate
	--- the result local: an unannotated `return k, v` is made generic, and
	--- indexing the result gives *error-type* (ui/examples/for-pairs.luau).
	ForPairs: <K, V, KO, VO>(
		self: Scope,
		map: CanBeState<{ [K]: V }>,
		fn: (use: Use, scope: Scope, key: K, value: V) -> (KO, VO)
	) -> ReadValue<{ [KO]: VO }>,
	Observer: (self: Scope, value: ReadValue<any>) -> Observer,
	--- Run fn when the scope is cleaned (not on unload). Also accepts a
	--- Connection or Handle.
	Cleanup: (self: Scope, what: (() -> ()) | Connection | Handle) -> (),
	--- A child scope, cleaned with this one or on its own.
	Inner: (self: Scope) -> Scope,
	--- Clean now: disconnect, destroy and run cleanups, newest first. Inside
	--- a Computed, it cleans once the outermost update ends.
	Destroy: (self: Scope) -> (),
}

--- Something registered with a service (a segment, a tool, a key map).
--- @since 2.0
export type Handle = {
	--- Undo the registration. The plugin's unload does it for every handle.
	Remove: (self: Handle) -> (),
}

--- An error value. code is "h7/<code>" for H7's own, "<plugin>/<code>" for a
--- plugin's (declared in plugin.toml [errors]).
--- @since 2.0
export type H7Error = {
	code: string,
	message: string,
	--- What to do about it, when H7 knows.
	next: string?,
	vars: { [string]: any }?,
}

--- A result that comes later. Await yields the current task.
--- @since 2.0
export type Future<T> = {
	--- Yield until done: the value, or nil and the error. Only in a task H7
	--- runs (a handler, a timer, Spawn or Then): while a file loads or in
	--- a coroutine of the plugin's own it raises h7/not_async. The task
	--- still ends 60 s after it started (h7/deadline_exceeded), and at most
	--- 256 tasks of a plugin wait at once (one more ends h7/too_many).
	Await: (self: Future<T>) -> (T?, H7Error?),
	--- Call fn, as a task of its own, once done.
	Then: (self: Future<T>, fn: (value: T?, err: H7Error?) -> ()) -> Future<T>,
	--- Give up: Await returns h7/cancelled. A Spawn that has not run yet
	--- never runs and one running stops at its next Await; a Sleep's timer
	--- goes too.
	Cancel: (self: Future<T>) -> (),
	--- "pending", "done", "failed" or "cancelled".
	State: (self: Future<T>) -> "pending" | "done" | "failed" | "cancelled",
}

--- The replies of a stream call, one at a time.
--- @since 2.0
export type Stream<T> = {
	--- Waits for the next item: (item, nil), then (nil, nil) at a clean end or (nil, H7Error).
	Next: (self: Stream<T>) -> (T?, H7Error?),
	--- Ends the stream early.
	Close: (self: Stream<T>) -> (),
}

--- A repeating or one-off timer from Tasks.
--- @since 2.0
export type Timer = Handle & {
	--- When it fires next, in server milliseconds, or nil once done.
	Next: (self: Timer) -> number?,
}

--- A secret setting's value, which the plugin never sees. Only Net accepts it,
--- as a header value, for the hosts the setting lists. Opaque: only
--- Secrets:Get makes one, so a table with a Format function is not a Secret.
--- @since 2.0
declare extern type Secret with
	--- "Bearer {}" wraps the value; returns another Secret.
	--- @since 2.0
	function Format(self, pattern: string): Secret
end

--- JSON data as plugins store, send and receive it. h7.null and h7:Array()
--- round-trip null and []. nil is not JSON: write h7.null (a JsonNull) for
--- null, and Json? where a value may be absent, so { Json = nil } is not a
--- tool output and { 1, nil, 2 } is not an array.
--- What type-checks as Json (luau-lsp 1.71.0; the same for ToolOutput.Json
--- and Net bodies, apis/tools/examples/json-shapes.luau):
---   - a table literal, inline or in a local with no annotation;
---   - an array { T } or a map { [string]: T } whose T is JSON;
---   - a value typed Json, JsonObject or JsonArray.
--- A value typed as a record with named fields, such as
--- local r: { dirty: boolean }, is refused: type it JsonObject instead
--- (apis/_fail/json-typed-record*.luau).
--- A function is refused at the top, in an array and in any typed array or
--- map (apis/_fail/json-no-function*.luau). Known gap: Luau does not check
--- the named fields of a table with no annotation against Json, so
--- { callback = fn }, inline or in such a local, type-checks; H7 refuses it
--- at run time with an error naming its path (callback), as every non-JSON
--- value.
--- @since 2.0
export type Json = boolean | number | string | JsonNull | JsonArray | JsonObject

--- The JSON null, h7.null: a value of its own, never nil (a Luau table
--- cannot hold nil).
--- @since 2.0
declare extern type JsonNull with
end

--- A JSON array: { 1, 2 }, or h7:Array() for an empty one.
--- @since 2.0
export type JsonArray = { read Json }

--- A JSON object: { dirty = true }.
--- @since 2.0
export type JsonObject = { read [string]: Json }

--- A level for notices and log lines.
--- @since 2.0
export type Level = "info" | "warn" | "error"

--- Build and system facts.
--- @since 2.0
export type About = {
	Version: string,
	Channel: "stable" | "pre" | "nightly" | "dev",
	Os: "windows" | "macos" | "linux",
	Arch: string,
	Home: string,
}

--- This plugin, as H7 loaded it.
--- @since 2.0
export type SelfInfo = {
	Name: string,
	Version: string,
	Tier: "official" | "verified" | "community" | "unverified",
	--- True while loaded from a local folder with `h7 plugin dev`.
	Dev: boolean,
	--- The services it was granted, by manifest key, each with the exact
	--- version H7 provides ("2.1.0"), not the range it declared. This is the
	--- feature probe: compare it before calling a member added later.
	Services: { [string]: string },
}

-- apis/_shared/Global.d.luau
-- The one global a plugin gets. Everything else comes from a service.
-- GENERATED PART: the GetService overloads below are written by devtools/apigen
-- from apis.toml; the rest of this file is hand-written.

declare extern type H7 with
	--- The service named. Fails with h7/service_undeclared unless plugin.toml
	--- [services] declares it, and with h7/service_version when this H7's
	--- version of it does not match the declared range. Cheap: call it at the
	--- top of a module. Each plugin gets its own handle, so scopes are per plugin.
	--- @since 2.0
	function GetService(self, name: "UI"): UI
	function GetService(self, name: "Input"): Input
	function GetService(self, name: "Theme"): Theme
	function GetService(self, name: "Sessions"): Sessions
	function GetService(self, name: "Chat"): Chat
	function GetService(self, name: "Settings"): Settings
	function GetService(self, name: "Storage"): Storage
	function GetService(self, name: "Net"): Net
	function GetService(self, name: "Exec"): Exec
	function GetService(self, name: "Fs"): Fs
	function GetService(self, name: "Secrets"): Secrets
	function GetService(self, name: "Notify"): Notify
	function GetService(self, name: "Presence"): Presence
	function GetService(self, name: "Clipboard"): Clipboard
	function GetService(self, name: "Plugins"): Plugins
	function GetService(self, name: "Tasks"): Tasks
	function GetService(self, name: "Log"): Log
	function GetService(self, name: "Agents"): Agents
	function GetService(self, name: "Approvals"): Approvals
	function GetService(self, name: "History"): History
	function GetService(self, name: "Model"): Model
	function GetService(self, name: "Tools"): Tools
	function GetService(self, name: "Prompt"): Prompt
	function GetService(self, name: "Workspace"): Workspace
	function GetService(self, name: "Git"): Git
	function GetService(self, name: "Backends"): Backends
	function GetService(self, name: "Windows"): Windows

	--- A scope that lives as long as the plugin: plugin-wide reactive state.
	--- @since 2.0
	Root: Scope

	--- This plugin's name, version, tier and declared services.
	--- @since 2.0
	Self: SelfInfo

	--- The JSON null.
	--- @since 2.0
	null: JsonNull

	--- H7's version, channel and system.
	--- @since 2.0
	function About(self): About

	--- Mark t (or a new table) as a JSON array, so {} encodes as [], and
	--- return it. Keeps t's element type: h7:Array(names) is still a
	--- { string }. For an empty array write h7:Array(), not h7:Array({}):
	--- an empty literal has no element type, so it gives { unknown }, which
	--- is not Json. A property, not a method, because only a property's
	--- type can be generic in a `declare extern type`.
	--- @since 2.0
	Array: ((self: H7) -> { Json }) & (<T>(self: H7, t: { T }) -> { T })

	--- A plugin error value "<plugin>/<code>", filled from vars.
	--- @since 2.0
	function Error(self, code: string, vars: { [string]: any }?): H7Error
end

declare h7: H7

-- apis/ui/UI.d.luau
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

--- The kinds of transcript rows. "custom" is a plugin's own row
--- (UI:InsertRow).
--- @since 2.0
export type RowKind = "user" | "assistant" | "thinking" | "tool" | "notice" | "custom"

--- Transcript rows a decoration can attach to: every kind but a custom
--- row, which draws itself. A folded batch of tool calls is the client's
--- own line; decorate its "tool" rows.
--- @since 2.0
export type DecoratedRowKind = "user" | "assistant" | "thinking" | "tool" | "notice"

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
	--- For thinking rows.
	--- @scope sessions.read
	--- @since 2.0
	Thinking: ThinkingBlock?
	--- For a tool row that started a subagent (Task/Agent): its id.
	--- @since 2.0
	AgentId: string?
	--- True while the row's item is still running or streaming: a tool
	--- row's goes false when its call ends.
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
--- A key named here runs its Run before the surface's nodes see it (Enter
--- at a List runs Keys.enter, not OnActivate). A key that neither takes
--- runs the plugin's own Input:Map binding of it, if any.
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
	Rows: DecoratedRowKind | { DecoratedRowKind },
	--- For tool rows: only these kinds.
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

-- apis/ui/View.d.luau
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

-- apis/input/Input.d.luau
-- Input: slash commands and Neovim-style key maps. Every binding is an action
-- with an id ("<plugin>.<name>") that users remap in config.toml [keys].
--
-- plugin.toml is the source of truth: an action's default keys, mode and
-- description come from its [keys.<action>], and a command's description from
-- its [commands.<name>], so a lazy plugin is bound before it loads. Map and
-- Command take a declared name and its Run; their other fields are hints, and
-- `h7 plugin check` warns when Keys or Mode differ from plugin.toml.

--- Where a key map applies.
---   global      everywhere unless a more specific mode maps the key
---   composer    while the input has focus and is not empty
---   transcript  while moving through the chat's rows (Esc in an empty input)
---   surface     while one of this plugin's floats, screens or splits has focus
--- composer and transcript are reserved: clients do not send their mode yet,
--- so in this version a key in either resolves as global (it acts
--- everywhere, and Binding.Mode says "global"), and `h7 plugin check` warns.
--- They come in a later minor version.
--- @since 2.0
export type Mode = "global" | "composer" | "transcript" | "surface"

--- What a command or key gets.
--- @since 2.0
export type Invocation = {
	Window: Window,
	--- The window's thread, if any.
	Session: Session?,
	--- A command's text after its name, trimmed; "" for keys.
	Args: string,
	--- In transcript mode: the focused row. Reserved: always nil until
	--- transcript keys come (see Mode).
	Row: ChatRow?,
}

--- @since 2.0
export type CommandSpec = {
	--- Without the slash. Must be declared in plugin.toml [commands], or
	--- Command throws h7/lazy_undeclared.
	Name: string,
	--- A hint: the / menu shows [commands.<name>] description.
	Description: string?,
	--- Usage for the / menu: "<branch> [task]". Reserved: not shown yet.
	Args: string?,
	--- Completions for the argument, as the user types. Reserved: not
	--- called yet, so the argument gets no completion in this version.
	Complete: ((partial: string, inv: Invocation) -> { string })?,
	Run: (inv: Invocation) -> (),
}

--- @since 2.0
export type MapSpec = {
	--- The action's name; its id is "<plugin>.<Action>". Must be declared in
	--- plugin.toml [keys.<Action>], or Map throws h7/lazy_undeclared.
	Action: string,
	--- A hint: H7 binds [keys.<Action>] keys ("ctrl+b", a chord
	--- "<leader>g s", or several), then config.toml [keys].
	Keys: (string | { string })?,
	--- A hint: H7 uses [keys.<Action>] mode (default "global").
	Mode: Mode?,
	--- A hint: which-key and help show [keys.<Action>] description.
	Desc: string?,
	Run: (inv: Invocation) -> (),
}

--- @since 2.0
export type IdleSpec = {
	AfterMs: number,
	Run: (inv: Invocation) -> (),
}

--- A binding as the user sees it, after overrides.
--- @since 2.0
export type Binding = {
	Action: string,
	Keys: { string },
	Mode: Mode,
	Desc: string,
	--- "default", "user" (config.toml) or "folder" (a repo's .h7, narrowing only).
	Source: "default" | "user" | "folder",
	--- Who else wants one of this binding's keys in the same mode: actions of
	--- other plugins (the first by tier then name keeps the key), and "h7"
	--- when it asked for a key H7 reserves, which no plugin keeps.
	Conflicts: { string },
}

declare extern type Input with
	--- The leader key ("ctrl+space" unless the user set [keys] leader).
	--- @since 2.0
	Leader: ReadValue<string>
	--- This plugin's bindings after user overrides, before any folder's
	--- unbinds (Source is never "folder" here). One instance serves every
	--- window, and a repo's .h7 may unbind a key in its folder only: for
	--- what one window sees, use BindingsIn.
	--- @since 2.0
	Bindings: ReadValue<{ Binding }>

	--- @since 2.0
	function Command(self, spec: CommandSpec): Handle
	--- Run an action declared in plugin.toml [keys.<action>] when its keys
	--- come. A key H7 reserves is never given to a plugin,
	--- whatever its tier. In every mode those are
	--- ctrl+c, ctrl+d, ctrl+r, ctrl+n, ctrl+j, ctrl+o, alt+o, ctrl+v, alt+v,
	--- alt+m, alt+e, alt+p, alt+s, ctrl+w and ctrl+up/down/home/end;
	--- outside the plugin's own surface also enter (with shift, alt or ctrl), esc, tab, shift+tab, the arrows,
	--- home, end, pageup, pagedown, backspace, delete and every plain
	--- character ("j", "?"). That key is dropped from the binding (its
	--- Binding.Keys leaves it out), its Conflicts lists "h7",
	--- `h7 plugin check` warns about it as a default (h7/key_reserved), and
	--- [keys] cannot bind it either (Plugins:Rebind fails with
	--- h7/key_reserved). A key another plugin holds in the same mode is a
	--- conflict: the first by tier then name keeps it, /plugins shows the
	--- conflict, and the user decides in [keys]. No plugin key answers an
	--- approval or question card: core's card keys come first while one
	--- shows (spec 9.5).
	--- @since 2.0
	function Map(self, spec: MapSpec): Handle
	--- Run when no key or click came for AfterMs in a window. Lasting.
	--- @since 2.0
	function Idle(self, spec: IdleSpec): Handle
	--- This plugin's bindings as a window sees them: user overrides, then
	--- the unbinds of the .h7 of its thread's folder. Follows the window
	--- when it switches to a thread in another folder.
	--- @since 2.0
	function BindingsIn(self, win: Window): ReadValue<{ Binding }>
	--- The keys bound to an action id, for hints ("ctrl+b"). With win, as
	--- that window sees them (its folder's unbinds applied), so two windows
	--- on different folders can differ; without, as in Bindings.
	--- @since 2.0
	function KeysFor(self, action: string, win: Window?): ReadValue<{ string }>
end

-- apis/theme/Theme.d.luau
-- Theme: colour tokens and motion. Plugins never use raw colours: every colour
-- prop takes a Token, and `h7 plugin check` rejects "#rrggbb" anywhere outside
-- Theme:Register.

--- A colour by role. The active palette maps each to a colour; a client
--- without colour draws by role (bold, dim, reverse).
--- @since 2.0
export type Token =
	-- the background, then text, brightest to faintest; t0b is t0 in bold weight
	"bg" | "fg" | "t0" | "t0b" | "t1" | "t2" | "t3" | "t4"
	| "hair" | "faint" | "cursor"
	| "accent" | "accent_dim" | "accent_deep"
	| "ok" | "warn" | "err" | "err_dim"
	-- the transcript
	| "user_bg" | "user_mark" | "user_fg" | "assistant" | "strong" | "code" | "heading"
	| "code_kw" | "code_str" | "lnum" | "tool_text"
	-- tool kinds
	| "look" | "edit" | "create" | "run" | "fail" | "web" | "mcp" | "agent" | "think" | "think_txt" | "plan"
	-- diffs and selection
	| "add_fg" | "del_fg" | "add_bg" | "del_bg" | "diff_txt" | "sel_bg"
	| "meter_on" | "meter_off"
	-- subagents and badges
	| "agent_band" | "agent_rail" | "head_bg" | "badge_bg" | "badge_fg"
	-- where a command, skill or setting comes from
	| "src_h7" | "src_claude" | "src_user" | "src_project" | "src_skill" | "src_plugin" | "src_script"
	-- light and flicker
	| "gold" | "forge_1" | "forge_2" | "forge_3" | "forge_4" | "forge_light"

--- A full palette for Theme:Register: every Token, each as "#rrggbb". A
--- missing Token does not type-check; Register refuses an unknown key at
--- run time (h7/theme_incomplete).
--- @since 2.0
export type Palette = {
	-- the background, then text, brightest to faintest; t0b is t0 in bold weight
	bg: string, fg: string, t0: string, t0b: string, t1: string, t2: string, t3: string, t4: string,
	hair: string, faint: string, cursor: string,
	accent: string, accent_dim: string, accent_deep: string,
	ok: string, warn: string, err: string, err_dim: string,
	-- the transcript
	user_bg: string, user_mark: string, user_fg: string, assistant: string, strong: string, code: string, heading: string,
	code_kw: string, code_str: string, lnum: string, tool_text: string,
	-- tool kinds
	look: string, edit: string, create: string, run: string, fail: string, web: string, mcp: string, agent: string, think: string, think_txt: string, plan: string,
	-- diffs and selection
	add_fg: string, del_fg: string, add_bg: string, del_bg: string, diff_txt: string, sel_bg: string,
	meter_on: string, meter_off: string,
	-- subagents and badges
	agent_band: string, agent_rail: string, head_bg: string, badge_bg: string, badge_fg: string,
	-- where a command, skill or setting comes from
	src_h7: string, src_claude: string, src_user: string, src_project: string, src_skill: string, src_plugin: string, src_script: string,
	-- light and flicker
	gold: string, forge_1: string, forge_2: string, forge_3: string, forge_4: string, forge_light: string,
}

--- A named animation from the motion spec. The client runs it on its own
--- frame clock; the server never sends frames. "sparkle_text" and
--- "sparkle_star" are sparkle's old effects, folded into motion in 0.5.0.
--- @since 2.0
export type Preset =
	"spinner" | "spinner_dots" | "spinner_line" | "twinkle"
	| "flicker" | "pulse" | "ember_sweep" | "bead" | "bead_idle"
	| "sparkle_text" | "sparkle_star"
	| "fade_in" | "fade_out" | "tween"

--- The active theme.
--- @since 2.0
export type ThemeInfo = {
	Name: string,
	--- True for a light palette.
	Light: boolean,
}

--- Timings, easings and presets, as the motion plugin defines them.
--- @since 2.0
export type MotionSpec = {
	Tokens: { [string]: number },
	Easings: { [string]: { number } },
	Presets: { [string]: { [string]: any } },
	Fps: number?,
	--- The motion plugin's `reduced` setting: animations show their still
	--- frame. Theme.Reduced is true when this or the client asks for it.
	Reduced: boolean?,
}

declare extern type Theme with
	--- The active palette's name and kind.
	--- @since 2.0
	Current: ReadValue<ThemeInfo>
	--- True when the user asked for reduced motion: MotionSpec.Reduced (the
	--- motion plugin's setting) or the client's own. Animations show their
	--- still frame.
	--- @since 2.0
	Reduced: ReadValue<boolean>
	--- Milliseconds of a motion token ("fast", "normal", ...), or of a number.
	--- @since 2.0
	function Ms(self, token: string | number): number

	--- Define a palette: every Token must be given, as "#rrggbb". Fails with
	--- h7/theme_incomplete when a Token is missing, a key is not a Token or
	--- a value is not "#rrggbb" (Palette catches a missing Token before
	--- run time, not an unknown key). Fails with h7/theme_contrast when
	--- fg on bg is under 3:1 (WCAG contrast ratio): approval cards use
	--- these, and must stay readable (spec 9.5). A theme may recolour a
	--- card, never change its layout or text.
	--- @scope define
	--- @since 2.0
	function Register(self, name: string, palette: Palette): Handle
	--- Make a registered palette the active one.
	--- @scope define
	--- @since 2.0
	function Use(self, name: string): ()
	--- Set the shared motion spec.
	--- @scope define
	--- @since 2.0
	function SetMotion(self, spec: MotionSpec): ()
end

-- apis/sessions/Sessions.d.luau
-- Sessions: live threads. Every field that changes is a ReadValue; one-off
-- events are Signals on the service. Text deltas are never sent to plugins.

--- @since 2.0
export type SessionState = "idle" | "busy" | "waiting" | "dormant" | "ended"

--- @since 2.0
export type ContextUse = {
	--- Tokens in the context window now.
	Used: number,
	--- The window's size, or 0 when unknown (a reopened chat).
	Window: number,
}

--- One TodoWrite entry.
--- @since 2.0
export type Todo = {
	Content: string,
	Status: "pending" | "in_progress" | "completed",
	ActiveForm: string?,
}

--- Plan usage limits the backend reported (Claude's rate_limit_event).
--- @since 2.0
export type UsageLimits = {
	--- The 5-hour window, 0 to 1.
	Session: number?,
	--- The weekly window, 0 to 1.
	Weekly: number?,
	--- When the 5-hour window resets, Unix ms, once the backend reported it.
	SessionResetsAtMs: number?,
	--- When the weekly window resets, Unix ms, once the backend reported it.
	WeeklyResetsAtMs: number?,
	--- When the limit that blocks turns resets, Unix ms: rate_limit_event's
	--- top-level resetsAt, for the window its rateLimitType names (the
	--- status line's "limited · resets 14:05"). nil until reported.
	ResetsAtMs: number?,
	--- True while the backend refuses turns until ResetsAtMs.
	Limited: boolean,
}

--- The thread's goal (Claude Code's `/goal`), from its last goal event.
--- @since 2.0
export type SessionGoal = {
	--- What the agent works toward.
	Condition: string,
	--- "set": it works toward it; "unmet": a check at the end of a turn
	--- found it not met yet, and it goes on; "met": a turn ended with it
	--- met, and it is off now; "cleared": the user cleared it.
	State: "set" | "unmet" | "met" | "cleared",
	--- Why the last check found it unmet, if it said.
	Reason: string?,
	--- When it reached State (Unix ms).
	AtMs: number,
}

--- A tool call, described the same way for every backend (the canonical
--- ToolView from h7-backend; no plugin parses Claude's tool names).
--- @since 2.0
export type ToolKind = "run" | "look" | "edit" | "create" | "web" | "agent" | "plan" | "mcp" | "other"

--- @since 2.0
export type ToolCall = {
	Id: string,
	--- The backend's own tool name ("Bash", "mcp__h7__git_status").
	Name: string,
	Kind: ToolKind,
	--- "Run", "Read", "Edit", "Task"...
	Verb: string,
	--- What it works on, for display: a command's first line, a relative
	--- path, a URL. Never match a policy on it; use Subjects.
	Target: string,
	--- What approval patterns match, in full: for a command, the whole
	--- command, then each part split at ;, &, | and line breaks, trimmed;
	--- for a file tool, its path with \ read as /, and on Windows also
	--- lowercased (match a path pattern there after the same two steps, so
	--- C:/Repo/.ENV and c:\repo\.env are one path); for a web fetch, the
	--- URL's host, lowercased. {} for any other tool. The approvals
	--- plugin's v1 matcher sees the same texts, so policy is unchanged.
	Subjects: { string },
	--- The raw input, read-only. Prefer Kind/Verb/Subjects.
	Input: any,
	--- Set for a call made inside a subagent.
	AgentId: string?,
	AtMs: number,
}

--- @since 2.0
export type ToolResult = {
	--- A short summary ("6 lines", "+2 -1", "exit 1").
	Summary: string,
	--- The first 4 KiB of the output.
	Output: string,
	IsError: boolean,
	DurationMs: number?,
}

--- @since 2.0
export type TurnResult = {
	--- The turn's id, stable across a replay: count a turn once by it.
	Id: string,
	--- When it ended, Unix ms.
	AtMs: number,
	IsError: boolean,
	--- Interrupted by the user (Esc) or by a stop.
	Interrupted: boolean,
	DurationMs: number?,
	--- The model that answered, as the backend names it.
	Model: string?,
	CostUsd: number?,
	--- The turn's token counts, as the backend reported them; nil when it
	--- reported none.
	InputTokens: number?,
	OutputTokens: number?,
	CacheReadTokens: number?,
	CacheCreationTokens: number?,
	--- The turn's last assistant text, first 4 KiB.
	LastText: string?,
}

--- @since 2.0
export type TextBlock = { Id: string, Text: string, AtMs: number }

--- @since 2.0
export type ThinkingBlock = {
	Id: string,
	--- Empty for redacted thinking.
	Text: string,
	DurationMs: number?,
}

--- @since 2.0
export type UserMessage = {
	Text: string,
	--- Images and context chips sent with it.
	Attachments: number,
	--- "user", or the plugin that sent it with Session:Send.
	From: string,
}

--- @since 2.0
export type SessionNotice = { Level: Level, Text: string }

--- A thread started by Agents:Start.
--- @since 2.0
export type BackgroundInfo = { By: string, Name: string, StartedAtMs: number }

--- One thread. Plain fields never change, but for Backend; the rest are live.
--- A plugin can hold a Session from Window.Session, Invocation.Session or
--- PendingApproval.Session without Sessions; reading anything but Id still
--- needs sessions.read.
--- @since 2.0
declare extern type Session with
	--- H7's thread id.
	--- @since 2.0
	Id: string
	--- The folder the thread runs in (fixed for its life).
	--- @scope read
	--- @since 2.0
	Cwd: string
	--- The backend id: "claude", "codex"... It changes when the thread
	--- changes agent in place: read it again after a wait.
	--- @scope read
	--- @since 2.0
	Backend: string
	--- @scope read
	--- @since 2.0
	Background: BackgroundInfo?
	--- The backend's chat id once known.
	--- @scope read
	--- @since 2.0
	ChatId: ReadValue<string?>
	--- The display title: the H7 name, else the first message.
	--- @scope read
	--- @since 2.0
	Title: ReadValue<string>
	--- The name given in H7 (by you or a plugin), if any.
	--- @scope read
	--- @since 2.0
	Name: ReadValue<string?>
	--- @scope read
	--- @since 2.0
	Model: ReadValue<string?>
	--- The permission mode id, as the backend names it ("default", "plan"...).
	--- @scope read
	--- @since 2.0
	Mode: ReadValue<string>
	--- @scope read
	--- @since 2.0
	Effort: ReadValue<string?>
	--- @scope read
	--- @since 2.0
	State: ReadValue<SessionState>
	--- The current tool action ("Run cargo test"), while busy.
	--- @scope read
	--- @since 2.0
	Action: ReadValue<string?>
	--- Summary of the oldest pending approval or question, while waiting.
	--- @scope read
	--- @since 2.0
	Asks: ReadValue<string?>
	--- When it became busy, waiting or idle (Unix ms).
	--- @scope read
	--- @since 2.0
	SinceMs: ReadValue<number>
	--- @scope read
	--- @since 2.0
	Context: ReadValue<ContextUse>
	--- @scope read
	--- @since 2.0
	CostUsd: ReadValue<number>
	--- @scope read
	--- @since 2.0
	Todos: ReadValue<{ Todo }>
	--- How many windows show it.
	--- @scope read
	--- @since 2.0
	Windows: ReadValue<number>
	--- @scope read
	--- @since 2.0
	Limits: ReadValue<UsageLimits?>
	--- The goal, once one was set; nil before. It stays after it is met or
	--- cleared, with that State.
	--- @scope read
	--- @since 2.0
	Goal: ReadValue<SessionGoal?>
	--- Messages waiting to be sent after the turn (the persistent queue).
	--- @scope read
	--- @since 2.0
	Queued: ReadValue<{ string }>

	--- Send a message: now if idle, else queued.
	--- @scope drive
	--- @since 2.0
	function Send(self, text: string): ()
	--- Write into the running turn instead of queueing, where the backend's
	--- caps allow (Backends caps.steer); else queues.
	--- @scope drive
	--- @since 2.0
	function Steer(self, text: string): ()
	--- Stop the running turn; a turn not ended 5 s later is force-stopped.
	--- The queue pauses.
	--- @scope drive
	--- @since 2.0
	function Interrupt(self): ()
	--- @scope drive
	--- @since 2.0
	function SetModel(self, model: string): ()
	--- "bypassPermissions" needs scope bypass; other modes scope drive.
	--- @scope drive
	--- @scope bypass if mode is "bypassPermissions"
	--- @since 2.0
	function SetMode(self, mode: string): ()
	--- @scope drive
	--- @since 2.0
	function SetEffort(self, effort: string): ()
	--- Change the thread's coding agent, in place: the thread keeps its id,
	--- history, title, folder and cost, and backend (an id from Backends.All)
	--- gets the conversation, trimmed if it is long, with the user's next
	--- message. Its model and effort are those of a new thread. H7 says in the
	--- thread what was handed over. Only "claude" and "codex" can take over a
	--- thread. The Future is true once done, which can take a few seconds (the
	--- old agent finishes writing its chat). It fails with h7/unavailable,
	--- saying why, and nothing changed: while a turn runs, an approval is open,
	--- a message is queued or a subagent works, and for a backend that is off,
	--- the thread's own, or cannot start in the folder.
	--- @scope swap
	--- @since 2.1
	function Swap(self, backend: string): Future<boolean>
end

declare extern type Sessions with
	--- Every thread the server holds, dormant ones included.
	--- @scope read
	--- @since 2.0
	All: ReadValue<{ Session }>
	--- @scope read
	--- @since 2.0
	function Get(self, id: string): Session?
	--- The thread whose chat id (or earlier alias) is chatId.
	--- @scope read
	--- @since 2.0
	function ByChat(self, chatId: string): Session?

	--- @scope read
	--- @signal
	--- @since 2.0
	Opened: Signal<Session>
	--- @scope read
	--- @signal
	--- @since 2.0
	Closed: Signal<Session>
	--- You (or a plugin) sent a message.
	--- @scope read
	--- @signal
	--- @since 2.0
	UserSent: Signal<Session, UserMessage>
	--- @scope read
	--- @signal
	--- @since 2.0
	TurnStarted: Signal<Session>
	--- @scope read
	--- @signal
	--- @since 2.0
	TurnEnded: Signal<Session, TurnResult>
	--- @scope read
	--- @signal
	--- @since 2.0
	ToolCalled: Signal<Session, ToolCall>
	--- @scope read
	--- @signal
	--- @since 2.0
	ToolFinished: Signal<Session, ToolCall, ToolResult>
	--- An assistant text block finished.
	--- @scope read
	--- @signal
	--- @since 2.0
	TextFinished: Signal<Session, TextBlock>
	--- @scope read
	--- @signal
	--- @since 2.0
	ThinkingFinished: Signal<Session, ThinkingBlock>
	--- @scope read
	--- @signal
	--- @since 2.0
	Notice: Signal<Session, SessionNotice>
	--- The backend process ended outside a close (a crash, a stop).
	--- @scope read
	--- @signal
	--- @since 2.0
	Ended: Signal<Session, string>
end

-- apis/chat/Chat.d.luau
-- Chat: the stored conversation behind a thread: its name, pin, fork and
-- transcript. Per-plugin data about a chat lives in Storage (thread scope).

--- @since 2.0
export type ChatInfo = {
	Id: string,
	Name: string?,
	--- "user", or the plugin that set the name.
	NamedBy: string?,
	Pinned: boolean,
	Cwd: string,
	UpdatedAtMs: number,
}

--- A stored transcript entry.
--- @since 2.0
export type Entry =
	{ Type: "user", Id: string, Text: string, AtMs: number? }
	| { Type: "text", Id: string, Text: string, AtMs: number? }
	| { Type: "tool", Id: string, Call: ToolCall, Result: ToolResult? }
	| { Type: "compacted", PreTokens: number, PostTokens: number, AtMs: number? }

--- @since 2.0
export type ForkOptions = {
	--- Default "fork: <name>".
	Name: string?,
	--- The entry the fork ends at, where the backend can.
	AtEntry: string?,
}

declare extern type Chat with
	--- @scope read
	--- @since 2.0
	function Get(self, chatId: string): ChatInfo?
	--- The chat behind a thread, once it has an id.
	--- @scope read
	--- @since 2.0
	function Of(self, session: Session): ChatInfo?
	--- The thread's stored entries, oldest first (at most `limit`, default 500,
	--- the newest kept). Claude threads only for now: another backend's fails
	--- with h7/unavailable.
	--- @scope read
	--- @since 2.0
	function Transcript(self, session: Session, limit: number?): Future<{ Entry }>
	--- Name it; "" removes the name. Returns the cleaned name.
	--- @scope write
	--- @since 2.0
	function Rename(self, session: Session, name: string): string?
	--- @scope write
	--- @since 2.0
	function Pin(self, session: Session, pinned: boolean): ()
	--- A new thread with this thread's transcript. Fails with h7/unavailable
	--- on a backend that cannot fork (only Claude's can for now).
	--- @scope write
	--- @since 2.0
	function Fork(self, session: Session, opts: ForkOptions?): Future<Session>
	--- A chat was renamed or pinned (by anyone).
	--- @scope read
	--- @signal
	--- @since 2.0
	Changed: Signal<ChatInfo>
end

-- apis/settings/Settings.d.luau
-- Settings: the plugin's own settings, declared in plugin.toml [settings.*]
-- and set in config.toml [plugins.<name>] (or /plugins). Each getter returns a
-- live value. `h7 plugin check` fails when the key is not declared or its type
-- does not match the getter. A setting declared optional = true with no
-- default has no value until set: read it with a Maybe getter (MaybeBool,
-- MaybeNumber, MaybeString, MaybeList), which `h7 plugin check` requires. A
-- Maybe getter reads any setting of its kind. A secret is never read here:
-- Secrets:Get reads it.

--- The same getters, with a folder's .h7/config.toml applied on top.
--- @since 2.0
export type SettingsView = {
	Bool: (self: SettingsView, key: string) -> ReadValue<boolean>,
	--- An optional bool setting: nil while unset.
	MaybeBool: (self: SettingsView, key: string) -> ReadValue<boolean?>,
	Number: (self: SettingsView, key: string) -> ReadValue<number>,
	--- An optional int or float setting: nil while unset.
	MaybeNumber: (self: SettingsView, key: string) -> ReadValue<number?>,
	String: (self: SettingsView, key: string) -> ReadValue<string>,
	--- An optional setting: nil while unset.
	MaybeString: (self: SettingsView, key: string) -> ReadValue<string?>,
	List: (self: SettingsView, key: string) -> ReadValue<{ string }>,
	--- An optional list setting: nil while unset, {} when set and empty.
	MaybeList: (self: SettingsView, key: string) -> ReadValue<{ string }?>,
}

declare extern type Settings with
	--- @since 2.0
	function Bool(self, key: string): ReadValue<boolean>
	--- An optional bool setting with no default: nil while unset.
	--- @since 2.0
	function MaybeBool(self, key: string): ReadValue<boolean?>
	--- int and float settings.
	--- @since 2.0
	function Number(self, key: string): ReadValue<number>
	--- An optional int or float setting with no default: nil while unset.
	--- @since 2.0
	function MaybeNumber(self, key: string): ReadValue<number?>
	--- string, enum, path and model settings.
	--- @since 2.0
	function String(self, key: string): ReadValue<string>
	--- An optional string, enum, path or model setting: nil while unset, and
	--- nil when a string, path or model setting is set to "" (how /plugins
	--- unsets one over its default; String reads "" there).
	--- @since 2.0
	function MaybeString(self, key: string): ReadValue<string?>
	--- list settings (of strings; other items come as their text).
	--- @since 2.0
	function List(self, key: string): ReadValue<{ string }>
	--- An optional list setting with no default: nil while unset, {} when
	--- set to an empty list (working.words: nil means the built-in words).
	--- @since 2.0
	function MaybeList(self, key: string): ReadValue<{ string }?>
	--- The settings as a folder sees them: a repo's .h7/config.toml may set a
	--- declared setting that has `folder = true`, never a secret, never hosts.
	--- The file is the one at the folder's repository root (Workspace's
	--- Root), so a folder inside a repo sees the repo's file; a folder in
	--- no repository reads its own .h7/config.toml.
	--- A Session stands for its thread's folder (no sessions.read needed).
	--- A string folder must be in $workspace, with the same home and
	--- network-path rules as Git.d.luau's header: outside it, For returns
	--- the plain settings with no folder file applied and makes no file call
	--- (so it does not tell whether that folder's file sets anything).
	--- @since 2.0
	function For(self, folder: string | Session): SettingsView
	--- A key changed (in config.toml, /plugins, or a folder's file). A
	--- folder's file is watched once For has read it: an edit fires Changed
	--- and the views follow within about a second.
	--- @signal
	--- @since 2.0
	Changed: Signal<string>
end

-- apis/storage/Storage.d.luau
-- Storage: typed, named stores, DataStore style. plugin.toml declares each:
--
--   [storage]
--   quota = "1MB"                       # one quota across the plugin's stores
--   [storage.stores.titles]
--   scope = "thread"                    # global | folder | thread
--   version = 2                         # bump with a migration
--   schema = { title = "string", at_turn = "number", at_ms = "number", off = "boolean?" }
--   record = true                       # one value per thread (or folder), no keys
--   inherit = true                      # a fork copies the thread's values
--
-- - `[storage] quota`: a size such as `"512KB"` or `"4MB"`; 1 MB when left
--   out, at most 64 MiB. It covers all of the plugin's stores: `Usage` gives
--   `Bytes` used and `Quota`, in bytes, counting each kept key and value as
--   JSON.
-- - Each `[storage.stores.<name>]` needs `scope`, `version` and `schema`.
--   `scope` is `global` (one set of keys), `folder` (keys per folder) or
--   `thread` (keys per chat). `version` is a whole number from 1, raised
--   with a `Migrate` step when the schema changes. `record = true` keeps one
--   value per target, through `GetRecord`, instead of keys. `inherit = true`
--   (thread stores only): a fork copies the thread's values.
-- - A schema is a type or a table of field types. A type is `"string"`,
--   `"number"`, `"boolean"` or `"any"`, with `[]` after it for a list and `?`
--   for optional, as in `"string[]"` or `"number?"`.
-- - A thread store follows its chat: an id the chat had before still finds
--   it, and it moves when the chat's id changes. A new thread whose agent
--   has not started has no chat yet: its values read as nil, and writes give
--   false and `h7/store_no_chat` until it has one.
-- - Writes are in memory at once and on disk soon after (atomic, disk-full
--   safe), and when H7 stops.
--
-- Errors:
--
-- - `h7/store_schema`: `Set` or `Update` with a value the schema refuses;
--   the old value stays.
-- - `h7/store_quota`: a write that would pass the quota; the old value
--   stays.
-- - `h7/store_no_chat`: a thread store write for a thread with no chat yet.
-- - `h7/store_off`: the store's data could not be read or migrated (a
--   failed or missing `Migrate` step, or a `storage.json` that cannot be
--   read). The data is kept as it was and a notice says why. Until the
--   plugin is fixed and reloaded, the store reads as empty, writes give
--   false and `h7/store_off`, and `Remove` does nothing.
-- - `h7/bad_argument` (raised): a store plugin.toml does not declare,
--   `GetStore` for a record store or `GetRecord` for one with keys, a folder
--   or thread store used before `For`, a target of the wrong kind, or a
--   `Migrate` whose version is not a whole number below the store's, or is
--   given twice.

--- @since 2.0
export type StoreUsage = { Bytes: number, Quota: number }

--- One store. A folder or thread store must be narrowed with For first.
--- @since 2.0
export type Store<T> = {
	Get: (self: Store<T>, key: string) -> T?,
	--- false and h7/store_quota, h7/store_schema, h7/store_no_chat or
	--- h7/store_off; the old value stays.
	Set: (self: Store<T>, key: string, value: T) -> (boolean, H7Error?),
	--- Read, change and write in one step. Return nil to remove the key.
	Update: (self: Store<T>, key: string, fn: (old: T?) -> T?) -> (boolean, H7Error?),
	Remove: (self: Store<T>, key: string) -> (),
	--- Sorted, from prefix if given.
	Keys: (self: Store<T>, prefix: string?) -> { string },
	--- A thread store: that thread's chat (follows renames and aliases; a fork
	--- copies it if the store says inherit = true). A folder store: that folder.
	For: (self: Store<T>, target: Session | string) -> Store<T>,
	--- Live view of one key.
	Watch: (self: Store<T>, key: string) -> ReadValue<T?>,
}

--- A store declared `record = true`: one value per target (a thread for a
--- thread store, a folder path for a folder store, "" for a global one).
--- @since 2.0
export type Record<T> = {
	Get: (self: Record<T>, target: Session | string) -> T?,
	Set: (self: Record<T>, target: Session | string, value: T) -> (boolean, H7Error?),
	--- Return nil to remove the target's value.
	Update: (self: Record<T>, target: Session | string, fn: (old: T?) -> T?) -> (boolean, H7Error?),
	Remove: (self: Record<T>, target: Session | string) -> (),
	Watch: (self: Record<T>, target: Session | string) -> ReadValue<T?>,
}

declare extern type Storage with
	--- A store plugin.toml declares. Name the value type at the call (an
	--- annotation on the local is not enough: Luau infers Store<unknown>):
	---   local titles = Storage:GetStore<<TitleState>>("titles")
	--- @since 2.0
	GetStore: <T>(self: Storage, name: string) -> Store<T>
	--- A store declared with record = true, typed the same way:
	---   local titles = Storage:GetRecord<<TitleState>>("titles")
	--- @since 2.0
	GetRecord: <T>(self: Storage, name: string) -> Record<T>
	--- Turn data of an older store version into the current one. Runs once per
	--- value, lazily on first read after an update, under the call budget. An
	--- error keeps the old data and turns the store off with a notice.
	--- @since 2.0
	function Migrate(self, store: string, fromVersion: number, fn: (old: any) -> any): ()
	--- @since 2.0
	function Usage(self): StoreUsage
end

-- apis/net/Net.d.luau
-- Net: HTTP to the hosts plugin.toml lists, and only those (redirects
-- included). Bare and wildcard hosts never reach a private address. A
-- redirect to another origin drops the Authorization, Cookie and Secret
-- headers; a redirect within the same origin keeps them.

--- @since 2.0
export type Request = {
	Url: string,
	--- Default GET. A HEAD response has an empty Body.
	Method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")?,
	--- A Secret is accepted as a header value, for the hosts its setting allows.
	--- Read-only, so a typed { [string]: string } map is accepted too.
	Headers: { read [string]: string | Secret }?,
	--- A string is sent as is; a table (an object or an array) as JSON.
	Body: (string | JsonObject | JsonArray)?,
	--- For the whole request, redirects included. Default 30000; at most
	--- 60000 (a larger value is cut to it).
	TimeoutMs: number?,
	--- The largest body to accept, after decoding. Default 8 MiB; at most
	--- 32 MiB. A larger body fails the request with h7/net_too_large.
	MaxBytes: number?,
}

--- @since 2.0
export type Response = {
	Status: number,
	--- Names are lowercase: read Headers["content-type"], not "Content-Type".
	Headers: { [string]: string },
	Body: string,
	--- The URL that answered, after redirects.
	Url: string,
	--- The body parsed as JSON, or nil and h7/json.
	Json: (self: Response) -> (any, H7Error?),
}

declare extern type Net with
	--- Errors: h7/net_host_denied, h7/net_timeout, h7/net_too_large, h7/net_failed,
	--- h7/unavailable, and h7/perm_denied for a Secret sent to a host outside
	--- its setting's hosts (before any connection).
	--- @scope hosts
	--- @since 2.0
	function Request(self, req: Request): Future<Response>
	--- @scope hosts
	--- @since 2.0
	function Get(self, url: string, headers: { read [string]: string | Secret }?): Future<Response>
	--- @scope hosts
	--- @since 2.0
	function Post(self, url: string, body: string | JsonObject | JsonArray, headers: { read [string]: string | Secret }?): Future<Response>
end

-- apis/exec/Exec.d.luau
-- Exec: run a program plugin.toml lists, without a shell, in a thread's
-- environment (PATH, venv: spec R6, taken from the shell that opened the
-- thread, so two threads in one folder can differ). RunSpec.Session picks
-- the thread; see it for the default.

--- @since 2.0
export type RunSpec = {
	--- A bare name, matched exactly against plugin.toml's list: 1-64
	--- characters from A-Z a-z 0-9 - _ ., not starting with '.', no path
	--- and no shell syntax; anything else fails with h7/exec_denied. It is
	--- found on the thread's PATH, absolute folders only. On Windows only
	--- <name>.exe is found (no PATHEXT: a .cmd or .bat would run through
	--- cmd.exe), and WindowsApps folders (Store stubs) are skipped. Not
	--- found gives h7/exec_not_found. This is v1 run::bare and run::find.
	Program: string,
	Args: { string }?,
	--- The thread whose environment the program runs in, and whose folder
	--- is the default Cwd. A handle is enough (Window.Session,
	--- Folder.Sessions, Invocation.Session): no sessions.read needed.
	--- Default: the invoking thread; with none (a timer, a background
	--- callback), H7's own environment, never one guessed from Cwd. A
	--- value that is not the Session of an open thread throws
	--- h7/bad_argument.
	Session: Session?,
	--- Default: Session's folder, else the H7 home. A relative one is from
	--- there. It never chooses the environment. Not a folder: h7/bad_argument.
	Cwd: string?,
	--- Written to stdin.
	Input: string?,
	--- Default 30000; more than 600000 is taken as 600000, and 0 or less
	--- is h7/bad_argument. Past it, the program and what it started are
	--- stopped: h7/exec_timeout.
	TimeoutMs: number?,
	--- Extra variables for the child. Program is resolved against the
	--- thread's environment before Env is applied, so Env cannot change
	--- which program runs. PATH, PATHEXT and loader variables (LD_*,
	--- DYLD_*) are refused with h7/exec_denied. Names are compared ignoring
	--- case on Windows, where variables are case-insensitive, so Path and
	--- pathext are refused there too. A name that is empty or holds = gives
	--- h7/bad_argument. Secrets cannot be passed.
	Env: { [string]: string }?,
}

--- @since 2.0
export type RunResult = {
	Code: number,
	--- At most 1 MiB each; Truncated says if more was cut.
	Stdout: string,
	Stderr: string,
	Truncated: boolean,
	DurationMs: number,
}

declare extern type Exec with
	--- Throws at once: h7/bad_argument for a spec that is not a table, no
	--- Program, a wrong Args, Env or Session; h7/exec_denied when the plugin
	--- declares no programs. The Future fails (no result) with
	--- h7/exec_denied (an undeclared Program, a refused Env variable),
	--- h7/exec_not_found, h7/exec_timeout, h7/bad_argument (a wrong Cwd or
	--- TimeoutMs, a bad Env name, a thread closed meanwhile) and
	--- h7/too_many (the plugin already has 8 runs going).
	--- A non-zero exit is a result, not an error.
	--- @scope programs
	--- @since 2.0
	function Run(self, spec: RunSpec): Future<RunResult>
	--- Whether program is found on the PATH of session's environment, as
	--- Run would resolve it (for health checks). Default as RunSpec.Session:
	--- the invoking thread; with none, H7's own environment. False for an
	--- undeclared program, and for a session that is not an open thread.
	--- @since 2.0
	function Has(self, program: string, session: Session?): boolean
end

-- apis/fs/Fs.d.luau
-- Fs: files under the paths plugin.toml lists, less the ones below. Paths
-- are compared after resolving . and .. and symlinks: the check runs on
-- the real path of the deepest parent that exists, with the rest of the
-- path added to it. Names are compared ignoring case on Windows
-- and macOS, so .Claude/ and .GIT are the same as .claude/ and .git. On
-- Windows a name ending in a dot or a space, or a ':' anywhere after the
-- drive (an alternate stream), fails with h7/fs_denied; an 8.3 short name
-- (PROGRA~1) is resolved to its long name before the check.
--
-- On Windows a network share (\\server\share\...), a device path (\\?\,
-- \\.\) or a drive-relative path (C:x) fails with h7/fs_denied, decided
-- from the text before any file call: resolving such a path would connect
-- to that computer with the user's credentials. The one exception is a
-- path under a $workspace folder that is itself such a path.
--
-- $workspace is every folder a thread runs in, and below. A thread folder
-- that is the user's home or holds it (C:\Users, a drive root, /) adds
-- nothing to $workspace for a plugin whose tier may not use $home (spec
-- 9.2; Community): that would reach ~/.ssh, the shell profiles and the
-- Startup folder, which the list below does not cover. Git and Workspace
-- use this same $workspace. For such a plugin an absolute path it declares
-- that is the user's home or holds it covers nothing either, and $home is
-- refused at install (and left out of its grant).
--
-- $data is <home>/plugin-data/<name>/files: Storage keeps store.json and
-- its purge markers one level up, out of Fs's reach, so Fs cannot get
-- around Storage's quota or schema. Fs files do not count against the
-- [storage] quota.
--
-- Read, Exists and List never look, whatever read lists, at files that
-- hold other plugins' data, chats or sign-ins (Exists gives false, Read
-- and List nil; Fs:Write is refused there too):
--   - H7's home (<home>: secrets.toml, run/, other plugins' plugin-data),
--     except the plugin's own $data;
--   - each backend's chat history and sign-in files: claude's
--     ~/.claude/projects/, ~/.claude/.credentials.json and ~/.claude.json
--     (or the same under CLAUDE_CONFIG_DIR when it is set); codex's
--     ~/.codex/sessions/ and ~/.codex/auth.json (or under CODEX_HOME).
-- Chats are read through History (powerful), not through Fs.
--
-- Write never writes, whatever write lists, to a path that would get a
-- plugin past the approval gate (spec 9.4) or run code later:
--   - H7's home (<home>, config.toml with its [approvals] allow list),
--     except the plugin's own $data;
--   - a .claude/ folder, in any folder or in the user's home (claude reads
--     its allow rules there before H7's gate sees a call);
--   - the user's ~/.claude.json (its mcpServers start programs) and, when
--     CLAUDE_CONFIG_DIR is set, anything under that folder;
--   - a folder's .h7/;
--   - a folder's .mcp.json (claude loads its servers, which start programs,
--     on its next launch in a trusted folder);
--   - any path with a .git part, file or folder, at any depth (a linked
--     worktree's .git file, a submodule's .git, .git/modules/<n>/config):
--     a redirected gitdir's config runs code on the next git status;
--   - the global git config: ~/.gitconfig, and git/config under
--     XDG_CONFIG_HOME (default ~/.config).
-- Those writes fail with h7/fs_denied.

--- @since 2.0
export type DirEntry = { Name: string, Dir: boolean, Size: number }

declare extern type Fs with
	--- A UTF-8 file of at most 1 MiB, or nil (also outside read and on the
	--- paths the header refuses).
	--- @scope read
	--- @since 2.0
	function Read(self, path: string): string?
	--- Whether a file or folder is there. False outside read and on the
	--- paths the header refuses.
	--- @scope read
	--- @since 2.0
	function Exists(self, path: string): boolean
	--- A folder's entries, sorted by name, or nil: no such folder, outside
	--- read, or on the paths the header refuses. A link is listed as
	--- itself, not followed (Dir false). Size is 0 for a folder.
	--- @scope read
	--- @since 2.0
	function List(self, dir: string): { DirEntry }?
	--- Atomic: the old file stays if the disk is full. Fails with
	--- h7/fs_denied outside write, and on the paths the header lists.
	--- @scope write
	--- @since 2.0
	function Write(self, path: string, text: string): (boolean, H7Error?)
	--- path joined onto dir; an absolute path replaces dir. A pure path
	--- helper: no file is touched and no permission is checked.
	--- @since 2.0
	function Join(self, dir: string, path: string): string
	--- The folder that holds path, or nil for a root or a bare name. A
	--- pure path helper: no file is touched and no permission is checked.
	--- @since 2.0
	function Parent(self, path: string): string?
end

-- apis/secrets/Secrets.d.luau
-- Secrets: handles to secret settings (secret = true, in <home>/secrets.toml)
-- and redaction of text before it leaves H7.

declare extern type Secrets with
	--- The handle for one of this plugin's own secret settings, or nil while
	--- unset (always nil for a folder's view). key is a setting of the
	--- calling plugin's plugin.toml; another plugin's secrets are out of
	--- reach, and Net refuses a Secret another plugin got.
	--- @since 2.0
	function Get(self, key: string): Secret?
	--- Take home paths, user names, emails, tokens, keys and account or session
	--- ids out of text, and the extra names given.
	--- @since 2.0
	function Redact(self, text: string, extraNames: { string }?): string
	--- The user names in the home paths of text, to pass to Redact.
	--- @since 2.0
	function NamesIn(self, text: string): { string }
end

-- apis/notify/Notify.d.luau
-- Notify: OS notifications. Each plugin may send at most 6 notes a minute
-- (60 s); one more fails with h7/too_many. H7 drops control characters but
-- newline and tab, and cuts a title longer than 120 characters or a body
-- longer than 400 to that length, the last one an ellipsis. Quiet hours and
-- when to notify are the plugin's policy.

--- @since 2.0
export type Note = {
	Title: string,
	Body: string,
	--- A later note with the same tag replaces this one where the OS
	--- supports it (Linux, FreeBSD); elsewhere notes stack.
	Tag: string?,
	Urgency: ("low" | "normal" | "critical")?,
	--- The thread a click opens, where the OS supports actions.
	Session: Session?,
}

declare extern type Notify with
	--- true once handed to the OS. false and an error when the note is not
	--- shown: h7/too_many past 6 notes a minute, h7/unavailable when
	--- notifications are off or cannot be shown now. Throws h7/bad_argument
	--- for a missing or blank Title, a missing Body, an Urgency that is not
	--- low, normal or critical, or a Session that is not one.
	--- @since 2.0
	function Send(self, note: Note): (boolean, H7Error?)
end

-- apis/presence/Presence.d.luau
-- Presence: rich presence on a chat app's profile. One activity per plugin
-- per provider; H7 sends at most one update every 4 s (the latest).

--- @since 2.0
export type Activity = {
	Details: string?,
	State: string?,
	--- Unix seconds the elapsed timer counts from.
	Start: number?,
	LargeImage: string?,
	LargeText: string?,
	SmallImage: string?,
	SmallText: string?,
}

--- @since 2.0
export type PresenceStatus = {
	State: "connecting" | "connected" | "unavailable" | "off",
	Detail: string,
}

--- @since 2.0
export type PresenceConnection = Handle & {
	Set: (self: PresenceConnection, activity: Activity) -> (),
	Clear: (self: PresenceConnection) -> (),
	Status: ReadValue<PresenceStatus>,
}

declare extern type Presence with
	--- Connect to a provider plugin.toml lists. AppId: the provider's app id
	--- (empty: H7's own). Retries quietly while the app is not running.
	--- @scope providers
	--- @since 2.0
	function Connect(self, opts: { Provider: "discord", AppId: string? }): PresenceConnection
end

-- apis/clipboard/Clipboard.d.luau
-- Clipboard: done by the window, so it works over SSH (OSC 52).

declare extern type Clipboard with
	--- Copy in this window (default: the focused one). false if it cannot.
	--- Fails with h7/bad_argument for text over 1 MiB; a win that is not a
	--- Window or nil raises h7/bad_argument.
	--- @since 2.0
	function Copy(self, text: string, win: Window?): Future<boolean>
	--- Only during a key or command the user invoked: call it inside a
	--- CommandSpec or MapSpec Run, for inv.Window, before that Run returns.
	--- A Run cannot Await (h7/not_async) and a Tasks:Spawn runs after it,
	--- so take the text with Then:
	--- `Clipboard:Read(inv.Window):Then(function(text) ... end)`.
	--- Anywhere else (IdleSpec.Run, CommandSpec.Complete, a timer, a
	--- signal, a task, another window) it reads nothing and the Future
	--- gives nil. A win that is not a Window raises h7/bad_argument.
	--- @scope read
	--- @since 2.0
	function Read(self, win: Window): Future<string?>
end

-- apis/plugins/Plugins.d.luau
-- Plugins: typed exports between plugins, and plugin management.
--
-- A provider declares [exports] version = "1.2.0" and puts its types in
-- src/exports.luau (`export type Exports = {...}`). A consumer declares the
-- provider under [dependencies]; `h7 plugin check` then emits a type
-- Exports_<name> for it. Exported functions run in the provider's VM and
-- return Futures; exported values are mirrored read-only into the consumer.
-- Arguments and results are copied (JSON data, ReadValues, no functions).
--
-- Every member needing the manage scope throws h7/scope_denied for a
-- plugin without that scope or that is not official.

--- @since 2.0
export type PluginState = "loaded" | "lazy" | "off" | "failed" | "blocked" | "disabled" | "needs-migrate"

--- @since 2.0
export type PluginInfo = {
	Name: string,
	Version: string,
	Description: string,
	Tier: "official" | "verified" | "community" | "unverified",
	State: PluginState,
	--- Why it is not loaded, when it is not.
	Why: string?,
	Dev: boolean,
	Services: { [string]: string },
	LoadMs: number?,
}

--- One entry point (a handler, command, render...), since load.
--- @since 2.0
export type EntryCost = {
	Kind: string,
	Name: string,
	Count: number,
	P95Ms: number?,
	MaxMs: number,
	--- Time spent in it in all, for "slowest handlers".
	TotalMs: number,
}

--- What the profiler shows for one plugin (/plugins -> Profile).
--- @since 2.0
export type PluginCost = {
	LoadMs: number?,
	--- What loaded it: "start (eager)", "command:/usage", "key:saver.idle"...
	--- nil while lazy and not loaded yet.
	Trigger: string?,
	--- Calls of all its entries.
	Calls: number,
	--- The 95th percentile of all its calls, plugin-wide (the Profile tab's
	--- p95 column and sort); nil before the first call. Percentiles do not
	--- add up, so this is not derived from Entries.
	P95Ms: number?,
	--- Time spent in all its entries, for sorting by total.
	TotalMs: number,
	--- Reactive recomputes per second, averaged over the last few seconds.
	RecomputesPerSec: number,
	--- Bytes of Luau heap now, and the limit.
	MemoryBytes: number,
	MemoryLimit: number,
	Entries: { EntryCost },
	Errors: number,
	Overruns: number,
}

--- One plugin log line.
--- @since 2.0
export type LogEntry = {
	--- When it was written, Unix ms.
	AtMs: number,
	--- Server-wide and increasing: orders lines written in the same ms.
	Seq: number,
	Level: Level,
	Plugin: string,
	Text: string,
	Fields: { [string]: Json }?,
}

--- Which log lines to read. Every field narrows; none means all plugins.
--- @since 2.0
export type LogQuery = {
	Plugin: string?,
	--- Only lines at this level.
	Level: Level?,
	--- At most this many (default 200, at most 500).
	Limit: number?,
}

--- One value of an enum, with its label (the value when plugin.toml gives
--- no labels).
--- @since 2.0
export type SettingChoice = { Value: string, Label: string }

--- What a value accepts, as plugin.toml declares it: a setting's own rules,
--- or a list's item rules. Only the fields of its Type are set.
--- @since 2.0
export type SettingItem = {
	Type: "bool" | "int" | "float" | "string" | "enum" | "path" | "model",
	--- enum: the values, in order.
	Choices: { SettingChoice }?,
	--- int and float: the bounds.
	Min: number?,
	Max: number?,
	--- string: the pattern's source, and the length bounds.
	Pattern: string?,
	MinLen: number?,
	MaxLen: number?,
	--- path: a folder rather than a file, and whether it must exist.
	Dir: boolean?,
	MustExist: boolean?,
}

--- One declared setting of a plugin, for its settings form. A list of
--- enum items is drawn as a multi-choice of Item.Choices, any other list as
--- a text list, as settings_form.rs does.
--- @since 2.0
export type SettingField = {
	Key: string,
	Type: "bool" | "int" | "float" | "string" | "enum" | "path" | "model" | "list" | "secret",
	Title: string,
	Help: string?,
	--- The heading the form shows it under (plugin.toml group), nil for
	--- none. Fields of one group keep their manifest order.
	Group: string?,
	--- plugin.toml advanced = true: shown only once the form's advanced
	--- settings are opened.
	Advanced: boolean,
	--- enum: the values, in order, with their labels.
	Choices: { SettingChoice }?,
	--- int and float: the bounds.
	Min: number?,
	Max: number?,
	--- string: the pattern's source, and the length bounds.
	Pattern: string?,
	MinLen: number?,
	MaxLen: number?,
	--- path: a folder rather than a file, and whether it must exist.
	Dir: boolean?,
	MustExist: boolean?,
	--- list: what each item accepts.
	Item: SettingItem?,
	--- list: no item twice.
	Unique: boolean?,
	--- list: the bounds on the number of items.
	MinItems: number?,
	MaxItems: number?,
	--- nil when the setting has no default.
	Default: Json?,
	--- The value config.toml sets, or nil for the default. Always nil for a
	--- secret: IsSet says whether it has one. "" for an optional string,
	--- path or model setting that was unset over its default.
	Value: Json?,
	IsSet: boolean,
	--- Declared optional = true: it may have no value (read with a Maybe
	--- getter). Unset and reset then differ when it has a default: unset
	--- (h7.null in SaveSettings values) saves "" for a string, path or model
	--- setting, which MaybeString reads as nil; reset removes the key, back
	--- to the default. Another kind with a default cannot be unset, and with
	--- no default unset and reset are the same. A form offers unset only
	--- when Optional is true.
	Optional: boolean,
	--- May a folder's .h7/config.toml set it.
	Folder: boolean,
}

--- A plugin's settings form, live. Rev changes whenever config.toml does:
--- an opaque string (today a SHA-256 of the file), compared only for equality.
--- @since 2.0
export type SettingsForm = {
	Rev: string,
	Fields: { SettingField },
}

--- @since 2.0
export type HealthCheck = { Level: Level?, Text: string, Code: string? }

--- @since 2.0
export type RegistryEntry = {
	Name: string,
	Version: string,
	Description: string,
	Tier: "official" | "verified" | "community",
	Categories: { string },
	Services: { [string]: string },
	Installed: string?,
	--- The newest version's one-line note, for the Updates tab.
	Note: string?,
}

--- One permission line, as the install prompt shows it.
--- @since 2.0
export type Permission = {
	--- The service's manifest key ("git"), or "basic" for the basic line.
	Service: string,
	--- Its scopes and parameters, as declared ("read", "net.hosts"). For
	--- the basic line, the keys of the services it covers ("ui", "input").
	Scopes: { string },
	--- In plain words, as the prompt says it.
	Text: string,
	Sensitivity: "basic" | "sensitive" | "powerful",
}

--- A permission added, removed or changed between two versions.
--- @since 2.0
export type PermissionChange = {
	Change: "added" | "removed" | "changed",
	Permission: Permission,
}

--- A text capture from assets/*.txt, shown in place of a screenshot.
--- @since 2.0
export type Capture = {
	--- The file name, without assets/ ("dirty.txt").
	Name: string,
	Text: string,
}

--- What a detail page shows that PluginInfo and RegistryEntry do not: the
--- README, captures, permissions and their diff, and the update notes. For
--- an installed plugin, from its folder; otherwise from the registry.
--- @since 2.0
export type PluginDetail = {
	Name: string,
	--- The version this detail describes.
	Version: string,
	--- The installed version, if any.
	Installed: string?,
	--- README.md as text, or nil when it has none.
	Readme: string?,
	Captures: { Capture },
	Permissions: { Permission },
	--- For an update: this version against the installed one; nil when it
	--- is not installed or is this version.
	PermissionDiff: { PermissionChange }?,
	--- The version installed before the installed one, if it was updated.
	Previous: string?,
	--- The installed version against Previous, for "since 0.4.0: + Git
	--- (read)". nil when Previous is nil. Separate from PermissionDiff.
	PreviousDiff: { PermissionChange }?,
	--- CHANGELOG.md entries newer than the installed version, newest first;
	--- nil when there is none.
	Notes: string?,
}

--- An approval rule a plugin's install wrote for a read-only tool, with
--- the user's consent (config.toml [approvals] allow, by = "install:<name>").
--- @since 2.0
export type InstallGrant = {
	--- The rule as written ("mcp__h7__git_status").
	Rule: string,
	--- The tool it allows, as the plugin names it ("status").
	Tool: string,
	--- Where it applies: "global" for an install grant.
	Scope: string,
}

--- Progress of an install, update or remove, live. An install, and an
--- update whose permissions changed, stop at "confirming" while core shows
--- its consent prompt (§4.5). Core draws that prompt, not the plugin that
--- called: no plugin can answer it. The user's esc ends the Job "declined"
--- and changes nothing; Done then resolves false and Error stays nil.
--- @since 2.0
export type Job = {
	Name: string,
	Step: ReadValue<"fetching" | "verifying" | "checking" | "confirming" | "installing" | "loading" | "done" | "declined" | "failed">,
	--- Why it failed; nil unless Step is "failed".
	Error: ReadValue<string?>,
	--- true when Step reaches "done"; false when "declined" or "failed".
	Done: Future<boolean>,
}

declare extern type Plugins with
	--- Publish this plugin's exports (once, at load). The table's shape must
	--- match src/exports.luau. Any table type is accepted, so a value
	--- annotated with its Exports type passes (local api: Exports = ...).
	--- @since 2.0
	function Export(self, api: {}): ()
	--- A dependency's exports, loading it if lazy. Annotate:
	---   local groups: Exports_groups = Plugins:Get("groups")
	--- @since 2.0
	function Get(self, name: string): any

	--- Every installed plugin with its state, live: the plugins H7 runs and
	--- the folders it does not (turned off, or a manifest it refused).
	--- @scope manage
	--- @since 2.0
	All: ReadValue<{ PluginInfo }>
	--- @scope manage
	--- @since 2.0
	function Costs(self): ReadValue<{ [string]: PluginCost }>
	--- Log lines of every plugin, interleaved newest first (by AtMs, then
	--- Seq), narrowed by the query: the Logs tab, and a detail page's log.
	--- @scope manage
	--- @since 2.0
	function Log(self, query: LogQuery?): ReadValue<{ LogEntry }>
	--- @scope manage
	--- @since 2.0
	function Health(self, name: string): Future<{ HealthCheck }>
	--- Every plugin of a fresh read of the registry index, at the newest
	--- version this H7 runs. Fails with h7/unavailable when the index
	--- cannot be read.
	--- @scope manage
	--- @since 2.0
	function Registry(self): Future<{ RegistryEntry }>
	--- A plugin's detail page data: installed or in the registry, at its
	--- newest version unless one is given. The manager needs no Fs or Net
	--- for it: H7 reads the plugin folder and the registry index itself.
	--- A version other than the installed one is read from its build in
	--- the registry, checked as an install checks it. Fails with
	--- h7/plugin_unknown for no such plugin or version, and h7/unavailable
	--- when it needs the registry and cannot read it (the installed
	--- version is then given for a call with no version).
	--- @scope manage
	--- @since 2.0
	function Detail(self, name: string, version: string?): Future<PluginDetail>
	--- Install a plugin. Its Job waits at "confirming" for core's install
	--- prompt (permissions and read-only tool grants); see Job.
	--- @scope manage
	--- @since 2.0
	function Install(self, name: string): Job
	--- Update one plugin. When the new version's permissions differ, its Job
	--- waits at "confirming" for core's update prompt; see Job.
	--- @scope manage
	--- @since 2.0
	function Update(self, name: string): Job
	--- With no name: every plugin with an update, a Job each. Core prompts
	--- once per plugin whose permissions changed, one prompt at a time; a
	--- declined one ends "declined" and the others go on.
	--- @scope manage
	--- @since 2.0
	function Update(self): { Job }
	--- @scope manage
	--- @since 2.0
	function Remove(self, name: string): Job
	--- @scope manage
	--- @since 2.0
	function Enable(self, name: string, on: boolean): ()
	--- Another plugin's settings form (the detail page's `s`).
	--- @scope manage
	--- @since 2.0
	function SettingsOf(self, name: string): ReadValue<SettingsForm>
	--- Save a settings form: writes config.toml [plugins.<name>] by today's
	--- rules. Only the keys in values and reset change. A value equal to
	--- the default removes the key. A key in reset is removed: back to its
	--- default, or unset when it has none. h7.null as a value unsets an
	--- Optional key (see SettingField.Optional): for a string, path or model
	--- setting with a default it saves "", else it removes the key as reset
	--- does; for a required key, or another kind with a default, it fails
	--- with h7/setting_invalid. Fails with h7/stale_form when config.toml
	--- changed since rev, h7/setting_invalid when a value does not match
	--- its type or a key is in both, and h7/setting_secret for a secret: a
	--- plugin never handles a secret's value, so the client's own secret
	--- prompt sets it. When it resolves true, SettingsOf's form already
	--- holds the new Rev: read it there before the next save.
	--- @scope manage
	--- @since 2.0
	function SaveSettings(self, name: string, values: JsonObject, rev: string, reset: { string }?): Future<boolean>
	--- Another plugin's key bindings after overrides, with their conflicts
	--- (the detail page's Keys pane). With win, the unbinds of the .h7 of
	--- that window's folder are meant to apply too, as Input:BindingsIn;
	--- this H7 checks win but does not apply them yet.
	--- @scope manage
	--- @since 2.0
	function KeysOf(self, name: string, win: Window?): ReadValue<{ Binding }>
	--- Rebind an action ("<plugin>.<name>"): writes config.toml [keys].
	--- nil keys removes the override, back to the plugin's defaults; {}
	--- unbinds it. Fails with h7/key_reserved for a key H7 reserves.
	--- @scope manage
	--- @since 2.0
	function Rebind(self, action: string, keys: { string }?): Future<boolean>
	--- The approval rules a plugin's install added and the user still has
	--- (the detail page's Permissions pane).
	--- @scope manage
	--- @since 2.0
	function Grants(self, name: string): ReadValue<{ InstallGrant }>
	--- Remove one of those rules from config.toml [approvals] allow. Revoke
	--- only: nothing here adds a rule. Fails with h7/grant_unknown unless
	--- the rule is tagged by = "install:<name>".
	--- @scope manage
	--- @since 2.0
	function Revoke(self, name: string, rule: string): Future<boolean>
	--- Reload one plugin's VM (others keep running).
	--- @scope manage
	--- @since 2.0
	function Reload(self, name: string): Future<boolean>
end

-- apis/tasks/Tasks.d.luau
-- Tasks: timers and tasks. Every callback runs as a task under the plugin's
-- budgets; Await yields only the task. A task ends 60 s after it started,
-- waiting in Await included (h7/deadline_exceeded): longer waits belong in
-- Every or Delay. A wait (ms) is clamped to at most a day; a negative one
-- is 0. A plugin holds at most 32 spawned tasks, 64 timers (Delay, Every
-- and a pending Debounce), 256 pending sleeps and 256 tasks waiting at
-- once; one more is h7/too_many.

declare extern type Tasks with
	--- Once, after ms.
	--- Errors: h7/too_many (64 timers already).
	--- @since 2.0
	function Delay(self, ms: number, fn: () -> ()): Timer
	--- Every ms; a shorter ms is raised to 250.
	--- Errors: h7/too_many (64 timers already).
	--- @since 2.0
	function Every(self, ms: number, fn: () -> ()): Timer
	--- Run fn as its own task after the current entry returns. The Future
	--- has fn's result, or nil when fn returns nothing. When fn raises, the
	--- Future fails with the error's code and message (h7/task_failed when
	--- it has no code), or h7/deadline_exceeded past the wall cap. A
	--- failure the plugin awaits or takes with Then is logged, not counted
	--- against the plugin; one nothing observes is a plugin error.
	--- Errors: h7/too_many (32 tasks already).
	--- @since 2.0
	Spawn: (<T>(self: Tasks, fn: () -> T) -> Future<T>) & ((self: Tasks, fn: () -> ()) -> Future<nil>)
	--- Resolves after ms. A task that awaits it still ends 60 s after it
	--- started.
	--- Errors: h7/too_many (256 sleeps pending).
	--- @since 2.0
	function Sleep(self, ms: number): Future<nil>
	--- A function that calls fn once, ms after the last of a burst of calls.
	--- Its pending call is a timer: calling it raises h7/too_many when the
	--- plugin holds 64 timers already.
	--- @since 2.0
	function Debounce(self, ms: number, fn: () -> ()): () -> ()
	--- Server time, Unix milliseconds (the fake clock in tests).
	--- @since 2.0
	function Now(self): number
end

-- apis/log/Log.d.luau
-- Log: the plugin's log (in /plugins, `l`) and its declared problems.
-- Log lines never show in the chat; problems do, rate-limited.
-- A line's fields must be JSON: log a caught error as tostring(err).

declare extern type Log with
	--- @since 2.0
	function Info(self, message: string, fields: JsonObject?): ()
	--- @since 2.0
	function Warn(self, message: string, fields: JsonObject?): ()
	--- @since 2.0
	function Error(self, message: string, fields: JsonObject?): ()
	--- Show problem "<plugin>/<code>" from plugin.toml [errors] (a small notice;
	--- `l` opens the log) and record it for /plugins. Returns the error value.
	--- @since 2.0
	function Problem(self, code: string, vars: { [string]: any }?): H7Error
	--- Problem, then raise it. Like every H7 error, what it raises reads
	--- "<plugin>/<code>: <message>" (tostring(err) after a pcall); it is
	--- not the H7Error table Problem returns, so err.code is nil.
	--- @since 2.0
	function Fail(self, code: string, vars: { [string]: any }?): never
end

-- apis/agents/Agents.d.luau
-- Agents: subagents inside threads (Task/Agent calls) and background threads.
-- Starting one with approvals off also needs Sessions scope bypass.

--- @since 2.0
export type SubagentState = "running" | "waiting" | "done" | "failed"

--- One subagent. Live fields are ReadValues so a card can bind to them.
--- @since 2.0
export type Subagent = {
	--- The tool call that started it (the transcript row's id).
	Id: string,
	--- 1, 2, ... within the thread.
	N: number,
	Name: string,
	Kind: string,
	StartedAtMs: number,
	--- The parent's todo in progress when it started.
	Todo: string?,
	State: ReadValue<SubagentState>,
	Action: ReadValue<string?>,
	EndedAtMs: ReadValue<number?>,
	Tools: ReadValue<number>,
	Tokens: ReadValue<number>,
	Todos: ReadValue<{ Todo }>,
	--- First line of its result, once done.
	Result: ReadValue<string?>,
}

--- @since 2.0
export type StartSpec = {
	--- Must be in $workspace (a folder one of your threads already runs in,
	--- or below it), or be a linked worktree (as Git:Worktrees lists it) of
	--- a repository in $workspace whose folder is in a worktree root, as for
	--- Git:AddWorktree (such as <MainRoot>.worktrees/<name>). Paths are
	--- compared as Fs compares paths, with the same home and network-path
	--- rules (see Fs.d.luau). Anything else fails with h7/agents_denied: a
	--- new thread's folder joins $workspace, so a plugin must not pick one,
	--- such as ~/.ssh or the Startup folder, to widen its own Fs and Git
	--- reach.
	Cwd: string,
	Prompt: string,
	--- On the threads list.
	Name: string,
	Model: string?,
	Mode: string?,
	Backend: string?,
	--- Reserved for 0.5.x (waits between chats): accepted and ignored in
	--- 0.5.0, so nothing is delivered yet.
	NotifySession: Session?,
}

--- How a background thread this plugin started ended, by Reason:
---   turn_ended  one of its turns ended; Turn is that turn
---   ended       its process exited (after its turns, or before one ended:
---               a crash, a bad model, a stop); Text is the backend's
---               reason, if any
---   dropped     after ended, no chat kept it and it was dropped
--- @since 2.0
export type BackgroundEnd =
	{ Reason: "turn_ended", Turn: TurnResult }
	| { Reason: "ended", Text: string? }
	| { Reason: "dropped", Text: string }

declare extern type Agents with
	--- A thread's subagents, in start order.
	--- @scope read
	--- @since 2.0
	function For(self, session: Session): ReadValue<{ Subagent }>
	--- One subagent by its id.
	--- @scope read
	--- @since 2.0
	function Get(self, session: Session, id: string): Subagent?
	--- One subagent, live: nil until H7 has registered it (its row can show
	--- first), then the subagent.
	--- @scope read
	--- @since 2.0
	function Watch(self, session: Session, id: string): ReadValue<Subagent?>
	--- Resolves once the thread exists (not when it ends). Fails with
	--- h7/agents_denied when spec.Cwd is neither in $workspace nor a
	--- worktree StartSpec.Cwd allows.
	--- @scope start
	--- @scope sessions.bypass if spec.Mode is "bypassPermissions"
	--- @since 2.0
	function Start(self, spec: StartSpec): Future<Session>
	--- @scope read
	--- @signal
	--- @since 2.0
	SubagentStarted: Signal<Session, Subagent>
	--- @scope read
	--- @signal
	--- @since 2.0
	SubagentFinished: Signal<Session, Subagent>
	--- A thread this plugin started ended a turn or its process, or was
	--- dropped. Fires several times per thread, in this order: turn_ended
	--- for each turn, ended when its process exits, then dropped if no chat
	--- keeps it. Check end.Reason first.
	--- @scope read
	--- @signal
	--- @since 2.0
	BackgroundEnded: Signal<Session, BackgroundEnd>
end

-- apis/approvals/Approvals.d.luau
-- Approvals: narrow-only. A narrower can turn a request into Ask or Deny and
-- limit the "don't ask again" offer; it can never Allow. An error, an overrun
-- or a missed deadline counts as Ask.

--- @since 2.0
export type ApprovalRequest = {
	Id: string,
	Session: Session,
	Tool: ToolCall,
	--- Set when a subagent asks.
	AgentId: string?,
	--- The scopes core would offer for "don't ask again".
	Offer: { "session" | "folder" | "global" },
}

--- nil: no opinion (pass).
--- @since 2.0
export type Verdict = {
	Verdict: ("ask" | "deny")?,
	--- Shown to you, and to the agent on deny.
	Reason: string?,
	--- Narrow the offer: a subset of request.Offer; {} removes it.
	Offer: { "session" | "folder" | "global" }?,
}

--- @since 2.0
export type PendingApproval = {
	Id: string,
	Session: Session,
	Tool: ToolCall,
	AgentId: string?,
	SinceMs: number,
	--- True once a window showed it on screen (not merely attached).
	Seen: boolean,
}

declare extern type Approvals with
	--- Every request waiting for an answer, oldest first. A question waits
	--- here too, as a call of the tool "AskUserQuestion"; answered, it
	--- ends "allowed".
	--- @scope observe
	--- @since 2.0
	Pending: ReadValue<{ PendingApproval }>
	--- @scope observe
	--- @signal
	--- @since 2.0
	Requested: Signal<PendingApproval>
	--- How it ended: "allowed", "denied", "cancelled".
	--- @scope observe
	--- @signal
	--- @since 2.0
	Resolved: Signal<PendingApproval, "allowed" | "denied" | "cancelled">
	--- This plugin's narrower (a second call replaces it). It must answer at
	--- once: it cannot yield.
	--- @scope narrow
	--- @since 2.0
	function Narrow(self, fn: (req: ApprovalRequest) -> Verdict?): Handle
end

-- apis/history/History.d.luau
-- History: what the backends stored on disk (every chat, not only H7's).
-- One read at a time per plugin, in the order asked, shared with
-- Chat:Transcript; reads run off the plugin's VM. A plugin may have 64 reads
-- waiting: one more raises h7/too_many. A backend whose files cannot be read
-- fails the Future with h7/history_failed.

--- Tokens by UTC day and model, each reply counted once.
--- @since 2.0
export type UsageRow = {
	Day: string,
	Model: string,
	Backend: string,
	InputTokens: number,
	OutputTokens: number,
	CacheCreationTokens: number,
	CacheReadTokens: number,
}

--- Model calls plugins made through the Model service.
--- @since 2.0
export type PluginUsageRow = {
	Day: string,
	Plugin: string,
	Model: string,
	Calls: number,
	InputTokens: number,
	OutputTokens: number,
	CostUsd: number,
}

--- @since 2.0
export type ChatSummary = {
	ChatId: string,
	--- The backend that stored it, like "claude".
	Backend: string,
	--- The folder the chat ran in; "" when the backend did not record it.
	Cwd: string,
	Title: string,
	--- When its file last changed, in Unix ms.
	UpdatedAtMs: number,
}

--- @since 2.0
export type HistoryBatch = {
	Chats: { ChatSummary },
	--- Pass to the next Scan; nil when done. Opaque: do not build one.
	Cursor: string?,
}

declare extern type History with
	--- Every backend's tokens, sorted by day, backend and model. With
	--- `SinceMs` (Unix ms, 0 or more), only replies from then on.
	--- Raises h7/bad_argument for another `SinceMs`.
	--- @scope usage
	--- @since 2.0
	function Usage(self, opts: { SinceMs: number? }?): Future<{ UsageRow }>
	--- Model's per-plugin ledger, every plugin's calls. `SinceMs` as for
	--- Usage, and raises h7/bad_argument the same way.
	--- @scope usage
	--- @since 2.0
	function PluginUsage(self, opts: { SinceMs: number? }?): Future<{ PluginUsageRow }>
	--- One batch of at most 200 chat summaries after `cursor` (nil: from the
	--- start). The order is stable but not by time: backend, then chat id, so
	--- finding the newest chats means reading every batch and sorting by
	--- UpdatedAtMs. A chat with no user message yet is left out (Read still
	--- finds it).
	--- @scope read
	--- @since 2.0
	function Scan(self, cursor: string?): Future<HistoryBatch>
	--- A stored chat's entries, a list of Chat's [Entry](chat.md#entry),
	--- oldest first: at most `limit` (default 500, at most 5000), the newest
	--- kept. Raises h7/bad_argument when `limit` is less than 1. The Future
	--- fails with h7/not_found when no backend has the chat.
	--- @scope read
	--- @since 2.0
	function Read(self, chatId: string, limit: number?): Future<{ Entry }>
end

-- apis/model/Model.d.luau
-- Model: one-off completions outside any thread, run with the user's own
-- backend CLI (v1 h7.complete). A call runs headless, with no tools, no
-- MCP servers, no hooks, only the user's own settings (never a folder's)
-- and nothing saved. Only the claude backend gives this today; another
-- backend serves Model once it gives the same, each point tested. At most
-- 4 calls run at once, for all plugins together; one more fails at once
-- with h7/too_many, before any CLI starts. Any model; no spending cap.
-- Every call's tokens and cost are recorded under the plugin and shown in
-- /usage.

--- @since 2.0
export type CompleteSpec = {
	--- Not blank, else h7/model_invalid.
	Prompt: string,
	System: string?,
	--- Alias or id; default the backend's small model ("haiku" for Claude).
	--- It goes into the backend CLI's arguments, so it must be 1-64
	--- characters from A-Z a-z 0-9 . _ - [ ], not starting with '-' (v1
	--- model_name); anything else fails with h7/model_invalid.
	Model: string?,
	--- An enabled backend's id that serves Model (today only "claude"); any
	--- other value fails with h7/model_invalid. Default the backend that the
	--- invoking thread uses if it serves Model, else "claude"; with no
	--- Backend given, a default backend that is off fails with
	--- h7/unavailable.
	Backend: string?,
	--- The most the answer may use: a whole number from 1 to 64000, default
	--- 1024; anything else fails with h7/model_invalid. The answer's text is
	--- also cut to about 4 characters a token.
	MaxTokens: number?,
	--- Default 60000; at most 600000, else h7/model_invalid. Above 0; a
	--- longer one is refused, not cut. Writing the prompt counts.
	TimeoutMs: number?,
}

--- @since 2.0
export type Answer = {
	Text: string,
	Model: string,
	InputTokens: number,
	OutputTokens: number,
	CostUsd: number?,
}

--- @since 2.0
export type ModelInfo = { Id: string, Alias: string?, Label: string, Backend: string }

declare extern type Model with
	--- Errors: h7/model_invalid (a bad spec, see CompleteSpec; nothing
	--- runs), h7/model_failed, h7/model_timeout, h7/too_many (4 calls
	--- already running), h7/limited (the backend's plan limit is hit, until
	--- it resets; nothing runs), h7/unavailable (no Backend given and the
	--- default one is off, or the server is stopping).
	--- @since 2.0
	function Complete(self, spec: CompleteSpec): Future<Answer>
	--- Models the backends offer.
	--- @since 2.0
	function List(self): ReadValue<{ ModelInfo }>
end

-- apis/tools/Tools.d.luau
-- Tools: tools the agent can call, served by H7 over MCP to every Claude Code
-- thread whose folder does not turn the plugin off (Codex and ACP threads do
-- not get them yet). H7 0.5.0 refused them. plugin.toml declares each:
--
--   [tools.status]
--   description = "The git status of the thread's folder"
--   read_only = true      # the install prompt offers "allow without asking"
--   input = { type = "object", properties = { path = { type = "string" } }, required = ["path"] }
--
-- input is the tool's JSON Schema, inline in plugin.toml: the fixed folder
-- layout (spec 13.1) holds no other file for it. tools/list sends it
-- before the plugin loads (spec 10.1), so a lazy tool is listed with its
-- arguments. With no input the tool takes none: { type = "object" }.
--
-- The agent sees "mcp__h7__<plugin>_<name>". Every call goes through H7's
-- approval gate; approvals narrowers see it like any tool.
--
-- Names: <name> matches ^[a-z][a-z0-9_]*$, and the whole
-- "mcp__h7__<plugin>_<name>" is at most 64 characters (Claude refuses
-- longer tool names). A plugin name can be 40 characters, which leaves 14
-- for <name>. `h7 plugin check` refuses a name that breaks either rule, and
-- so does H7 when it loads the manifest: tools/list goes to every thread,
-- so one bad name would break them all.
--
-- Limits (spec 10.1): at most 32 tools per plugin; each input schema at
-- most 16 KiB as JSON; a result over 256 KiB of text is cut, with a note
-- saying so.

--- A JSON Schema object for the tool's input (draft 2020-12 subset:
--- type, properties, required, items, enum, description, default).
--- @since 2.0
export type JsonSchema = { [string]: any }

--- Who calls. Session holds only the calling thread's Id, not a Session
--- handle: Sessions:Get(cx.Session.Id) gives the handle, with the
--- Sessions service's scopes.
--- @since 2.0
export type ToolContext = {
	Session: { read Id: string },
	--- The subagent calling. Always nil in Tools 2.0: the MCP call does not
	--- say which subagent makes it.
	AgentId: string?,
	CallId: string,
}

--- What a handler returns: text, or JSON (sent as text), or an error the
--- agent sees (isError). Exactly one of the three: a result with two or
--- more (or none) is rejected when the handler returns. The agent gets
--- the error "h7/tool_output: return one of Text, Json or Error" and the
--- plugin's log a line naming the tool. The type does not refuse it:
--- luau-lsp 1.71.0 then also refuses { Text = "note " .. name }.
--- @since 2.0
export type ToolOutput = { read Text: string } | { read Json: Json } | { read Error: string }

--- @since 2.0
export type ToolSpec = {
	--- Must match a [tools.<name>] in plugin.toml.
	Name: string,
	--- Default: the manifest's input. When given it must equal it (as
	--- JSON), else Register raises h7/tool_schema: the agent was already
	--- shown the manifest's.
	Input: JsonSchema?,
	--- May yield (Await). Two limits: each slice of the handler between
	--- yields gets 1000 ms (the call budget), and the whole call, waits
	--- included, gets 30 s unless [tools.<name>] timeout_ms says more (at
	--- most 600000 ms, 600 s).
	Handler: (input: any, cx: ToolContext) -> ToolOutput,
}

declare extern type Tools with
	--- @scope tools
	--- @since 2.0
	function Register(self, spec: ToolSpec): Handle
	--- Fires for every call of this plugin's tools, after the gate answered.
	--- @signal
	--- @since 2.0
	Called: Signal<ToolContext, string, "allowed" | "denied">
end

-- apis/prompt/Prompt.d.luau
-- Prompt: visible context. A block shows as a chip above the composer; the
-- user can open it (the pager) or remove it (x). Nothing is ever added to a
-- message without a chip. On send, each chip's body goes with the message as
--   <context source="<plugin>: <title>"> ... </context>
-- and the chip goes, unless Sticky. H7 escapes what goes in the wrapper,
-- so a block can never close it early and pass its text off as the
-- user's: in source, & < > " become &amp; &lt; &gt; &quot; and line
-- breaks become spaces; in the body, each "</context" (any case) becomes
-- "&lt;/context". Nothing else in the body changes.

--- @since 2.0
export type Block = {
	Title: string,
	Body: string,
	Kind: ("text" | "diff" | "log")?,
	--- Stays for every message until removed.
	Sticky: boolean?,
}

--- @since 2.0
export type Chip = Handle & {
	--- Fires when the user removed it.
	Dismissed: Signal<>,
	--- Fires when a message took it.
	Sent: Signal<>,
}

--- @since 2.0
export type ChipInfo = { Plugin: string, Title: string, Sticky: boolean }

declare extern type Prompt with
	--- At most 8 chips per thread and 64 KiB per body (h7/prompt_full).
	--- @since 2.0
	function Attach(self, session: Session, block: Block): (Chip?, H7Error?)
	--- Every chip on a thread, from every plugin.
	--- @since 2.0
	function Chips(self, session: Session): ReadValue<{ ChipInfo }>
end

-- apis/workspace/Workspace.d.luau
-- Workspace: folders as H7 sees them. One instance of a plugin serves every
-- folder; this is how it tells them apart. $workspace and path checks are
-- Fs's (see Fs.d.luau): on Windows a network share, device or
-- drive-relative path gives nil from its text, before any file call,
-- unless it is under a $workspace folder that is itself such a path.

--- @since 2.0
export type Folder = {
	--- The folder as threads report it.
	Path: string,
	--- Normalised for comparison: the same folder always gives the same Key,
	--- however it is written (no . or .., case ignored on Windows). Its form
	--- depends on the system (Windows keeps backslashes), so compare Keys
	--- with each other or use Inside, never with a literal path.
	Key: string,
	--- The repository root containing it, if any (a worktree's own root).
	Root: string?,
	--- The main repository for a linked worktree, else Root.
	MainRoot: string?,
	Trusted: boolean,
	--- Threads in it: every thread the server holds, dormant ones included
	--- (as Sessions.All); a closed thread leaves.
	Threads: number,
	--- Those threads, oldest first, as handles. Without sessions:read each
	--- is a read-only stand-in with only an Id, which is enough for
	--- Window:OpenSession, Window:OpenAgent and Windows:Showing (the
	--- worktrees plugin opens a thread that has no window); every other
	--- call that takes a Session refuses it, as it refuses a table that
	--- copies an Id.
	Sessions: { Session },
}

declare extern type Workspace with
	--- Folders with at least one thread, by Key, live.
	--- @since 2.0
	Folders: ReadValue<{ Folder }>
	--- Facts about a folder in $workspace (a thread's folder or below, by
	--- the rules of Fs.d.luau), cached and cheap. nil for any other path,
	--- and for one that is not a full path: without Fs read, a plugin
	--- cannot probe the disk through Workspace.
	--- @since 2.0
	function Describe(self, path: string): Folder?
	--- The path of name in the nearest ancestor of dir (or dir itself) that
	--- holds it. dir must be a full path in $workspace, else nil; the walk
	--- may go above it, to find a repository root. name is one plain name,
	--- such as ".git": empty, ".", "..", or a name with /, \ or : (a path,
	--- an absolute or drive path, a network share, an alternate data
	--- stream) gives nil before any file call, on every system (v1 find_up
	--- parity).
	--- @since 2.0
	function FindUp(self, dir: string, name: string): string?
	--- True if a lies inside b (or is b), by Key. Both must be full paths:
	--- anything else fails with h7/bad_argument.
	--- @since 2.0
	function Inside(self, a: string, b: string): boolean
end

-- apis/git/Git.d.luau
-- Git: repository state, computed once per repository by H7 and shared.
--
-- Only your threads' folders: a string folder must be in $workspace (a
-- folder a thread runs in, or below it), compared as Fs compares paths
-- (see Fs.d.luau). For a tier that may not use $home, a thread in the
-- user's home or a folder holding it adds nothing, as in Fs.d.luau.
-- Outside it Watch and Status give nil, and Worktrees and the write calls
-- fail with h7/git_denied. A Session is always in it, unless its thread
-- runs in such a home folder and the tier may not use $home. As in Fs, a
-- network share, device or drive-relative path on Windows is refused from
-- its text, before any file or git call, unless it is under a $workspace
-- folder that is itself such a path.
--
-- String arguments are never read as git options: `git fetch
-- --upload-pack=<cmd>` would run a program, so Git write would give Exec.
-- A branch must pass `git check-ref-format --branch` and not start with
-- '-'; from goes after --end-of-options; remote must be the name of a
-- remote configured in that repository. Anything else fails with
-- h7/git_denied before git runs.

--- @since 2.0
export type GitStatus = {
	--- The repository root (a worktree's own).
	Root: string,
	--- nil when detached.
	Branch: string?,
	--- The commit, full; short with string.sub(Head, 1, 7).
	Head: string,
	Detached: boolean,
	Upstream: string?,
	Ahead: number,
	Behind: number,
	--- Files by bucket, as `git status` lists them. Staged and Unstaged
	--- overlap: a partially staged file counts in both. Do not add them up
	--- for a file count; use Changed.
	Staged: number,
	Unstaged: number,
	Untracked: number,
	Conflicted: number,
	--- Files with any change (staged, unstaged, untracked or conflicted),
	--- each counted once: the "●3" of the git segment.
	Changed: number,
	--- Changed > 0.
	Dirty: boolean,
	--- A rebase, merge, cherry-pick or bisect in progress.
	Operation: ("rebase" | "merge" | "cherry-pick" | "bisect")?,
	--- The main repository's root, for a linked worktree.
	MainRoot: string?,
	--- origin's URL, with any user or password removed.
	Remote: string?,
}

--- One worktree of a repository, with its status: Worktrees reads it
--- through the repository in $workspace, so a worktree outside it (a
--- sibling in <repo>.worktrees/ with no thread) still has its /wt dirty
--- marker and ahead/behind. The status fields are nil when Prunable (the
--- folder is gone).
--- @since 2.0
export type Worktree = {
	Path: string,
	Branch: string?,
	Head: string,
	Main: boolean,
	Locked: boolean,
	Prunable: boolean,
	--- As GitStatus: files with any change, each counted once.
	Changed: number?,
	--- Changed > 0.
	Dirty: boolean?,
	Upstream: string?,
	Ahead: number?,
	Behind: number?,
}

declare extern type Git with
	--- Live status of the repository containing folder (nil outside one).
	--- Updates on git changes and after each turn in a thread there.
	--- A Session stands for its thread's folder, so a plugin with git.read
	--- but not sessions.read can follow a window's thread (Window.Session).
	--- @scope read
	--- @since 2.0
	function Watch(self, folder: string | Session): ReadValue<GitStatus?>
	--- A fresh read now. A Session stands for its thread's folder.
	--- @scope read
	--- @since 2.0
	function Status(self, folder: string | Session): Future<GitStatus?>
	--- @scope read
	--- @since 2.0
	function Worktrees(self, folder: string): Future<{ Worktree }>
	--- Creates the branch when it does not exist, at from (a revision such
	--- as "origin/main", default HEAD); from with a branch that exists fails
	--- with h7/git_branch_exists. path must be in a worktree root, else it
	--- fails with h7/git_denied. The roots: $workspace; <MainRoot>.worktrees/
	--- (the folder beside the main repository that holds its worktrees);
	--- the plugin's own $data; and the folder the calling plugin's `dir`
	--- setting names, which the user sets in config.toml (a plugin cannot
	--- save its own settings), on any drive, but never the user's home or a
	--- folder holding it. path is never a path Fs:Write refuses (the list
	--- in Fs.d.luau). branch and from follow the rule in the header (from
	--- goes after --end-of-options), else h7/git_denied.
	--- @scope write
	--- @since 2.0
	function AddWorktree(self, folder: string, branch: string, path: string, from: string?): Future<Worktree>
	--- Refuses a dirty worktree or one with untracked files (git also
	--- deletes its ignored files). path must be in a worktree root, as for
	--- AddWorktree, else it fails with h7/git_denied.
	--- @scope write
	--- @since 2.0
	function RemoveWorktree(self, folder: string, path: string): Future<boolean>
	--- Clears git's records of worktrees whose folder is gone (`git
	--- worktree prune`, for /wt prune). Never removes a folder. A Session
	--- stands for its thread's folder.
	--- @scope write
	--- @since 2.0
	function PruneWorktrees(self, folder: string | Session): Future<boolean>
	--- force = false keeps an unmerged branch (h7/git_unmerged). branch
	--- follows the rule in the header, else h7/git_denied.
	--- @scope write
	--- @since 2.0
	function DeleteBranch(self, folder: string, branch: string, force: boolean?): Future<boolean>
	--- remote, when given, must be the name of a remote configured in the
	--- repository, else h7/git_denied.
	--- @scope write
	--- @since 2.0
	function Fetch(self, folder: string, remote: string?): Future<boolean>
end

-- apis/backends/Backends.d.luau
-- Backends: agent CLIs and what each can do. Labels for modes, models and
-- efforts come from here, never from a plugin's own list of Claude names.

--- @since 2.0
export type Caps = {
	Steer: boolean,
	Fork: boolean,
	Resume: boolean,
	Effort: boolean,
	Plan: boolean,
	Mcp: boolean,
	Subagents: boolean,
	UsageLimits: boolean,
}

--- @since 2.0
export type Choice = { Id: string, Label: string, Description: string }

--- @since 2.0
export type BackendInfo = {
	Id: string,
	Name: string,
	Enabled: boolean,
	Experimental: boolean,
	Why: string?,
	Caps: Caps,
	Modes: { Choice },
	Models: { Choice },
	Efforts: { Choice },
}

--- @since 2.0
export type RawHook = { Name: string, Payload: any }

declare extern type Backends with
	--- @since 2.0
	All: ReadValue<{ BackendInfo }>
	--- @since 2.0
	function Get(self, id: string): BackendInfo?
	--- The backend a thread runs on.
	--- @since 2.0
	function Of(self, session: Session): BackendInfo
	--- A short label for a model id ("claude-opus-5-5[1m]" -> "opus 5.5").
	--- @since 2.0
	function ModelLabel(self, backend: string, model: string): string
	--- How much of its plan a backend has used, without a thread on it. Claude
	--- Code and Codex are asked now, which can take a few seconds; for another
	--- backend, and one that is off, it is what one of its threads last
	--- reported. nil if nothing is known. It fails with h7/unavailable, saying why, when the
	--- backend gives no answer (signed out, an older CLI, too slow).
	--- @since 2.1
	function Usage(self, id: string): Future<UsageLimits?>
	--- Raw backend hook events (Claude's PreToolUse...). Observe only.
	--- @scope hooks
	--- @signal
	--- @since 2.0
	Hook: Signal<Session, RawHook>
end

-- apis/windows/Windows.d.luau
-- Windows: the clients attached to this server, one Window per TUI window (or
-- other client view). UI surfaces render once per window.

--- @since 2.0
export type Size = { Columns: number, Rows: number }

--- What a client says it is.
--- @since 2.0
export type ClientInfo = {
	Kind: "tui" | "remote" | "other",
	Name: string,
	Version: string,
	--- The terminal or host, when the client knows it ("wezterm", "ssh").
	Host: string?,
}

--- One window.
--- @since 2.0
declare extern type Window with
	--- Stable for the window's life; never reused while the server runs.
	--- @since 2.0
	Id: number
	--- @since 2.0
	Client: ClientInfo
	--- As the client reports it: 0 by 0 until it does.
	--- @since 2.0
	Size: ReadValue<Size>
	--- The thread it shows, or nil on the home screen.
	--- @since 2.0
	Session: ReadValue<Session?>
	--- False when the terminal reported it lost focus. True while the
	--- window is open until the client reports focus, and always in a
	--- terminal that does not report focus.
	--- @since 2.0
	Focused: ReadValue<boolean>
	--- Milliseconds since the last key or click. The client reports input
	--- at most every few seconds, so while the user types this may lag by
	--- that much. 0 until the client reports input, so a window counts as
	--- watched.
	--- @since 2.0
	IdleMs: ReadValue<number>
	--- False once the window closed: handles to it then do nothing.
	--- @since 2.0
	Open: ReadValue<boolean>

	--- Show another thread.
	--- @scope drive
	--- @since 2.0
	function OpenSession(self, session: Session): ()
	--- Open a subagent's transcript; Esc there runs `back` (an Input action id)
	--- or returns to the chat.
	--- @scope drive
	--- @since 2.0
	function OpenAgent(self, session: Session, agentId: string, opts: { Back: string? }?): ()
	--- Put text in the window's input, ready to edit and send.
	--- @scope drive
	--- @since 2.0
	function Compose(self, text: string): ()
	--- Start a new chat in the folder of the thread the window shows, or in
	--- cwd. cwd must be the folder of an open thread (compared as Fs
	--- compares paths, see Fs.d.luau), so a plugin cannot widen its own
	--- $workspace; any other folder, a subfolder too, fails with
	--- h7/unavailable. Without cwd, a window on the home screen (no thread)
	--- fails with h7/unavailable too.
	--- @scope drive
	--- @since 2.0
	function NewChat(self, cwd: string?): ()
	--- Open the chat picker.
	--- @scope drive
	--- @since 2.0
	function Resume(self): ()
	--- Carry on in session's folder with another coding agent: start a new,
	--- empty thread there on backend (an id from Backends.All) and show it.
	--- Nothing of the chat is carried over. Its permission mode (plan mode
	--- too) is session's when both backends name modes as Claude Code does,
	--- unless approvals are off; else the backend's default. opts.Name names
	--- the new thread. session is left as it was: a running turn finishes in
	--- the background. Fails with h7/unavailable, saying why, for a backend
	--- that is unknown, turned off or cannot start; no thread is added then.
	--- @scope drive
	--- @since 2.0
	function SwitchBackend(self, session: Session, backend: string, opts: { Name: string? }?): ()
end

declare extern type Windows with
	--- Every open window.
	--- @since 2.0
	All: ReadValue<{ Window }>
	--- The window that last had a key or click, a focused one before one
	--- whose terminal lost the focus; with no input reported yet, the
	--- window that connected last. nil with no window open.
	--- @since 2.0
	Focused: ReadValue<Window?>
	--- @signal
	--- @since 2.0
	Opened: Signal<Window>
	--- @signal
	--- @since 2.0
	Closed: Signal<Window>
	--- @since 2.0
	function Get(self, id: number): Window?
	--- Windows showing the thread.
	--- @since 2.0
	function Showing(self, session: Session): { Window }
end

-- apis/_test/H7Test.d.luau
-- The test harness `h7 plugin test` loads for tests/*.spec.luau. Each H7Test
-- is a fake H7: H7 0.6's plugin host runs the plugin with its manifest's
-- grant and the Warden's checks, the schema services are fakes the spec
-- stubs (Stub, Emit), and the clock moves only on Advance. Nothing touches
-- the network, the disk (outside a temp home) or a real CLI.
--
-- H7 0.6's harness is H7Test.new, H7Test.Error, the matchers but
-- toMatchSnapshot, and these harness members: Start, Stub, Command, Key,
-- Invoke, Hook, Health, CallTool, Search, Fetch, Emit, Advance, Now, Calls, Refused, Node, Panel, Mount, Accent,
-- Status, Log, Notices, Reload, SetSetting, Options, Press, Change, Submit,
-- Intents, Replies, Answer, Page, Complete, Close, EndSession, Workspace,
-- Consent, LastRefusal, ExpectRefusal and Effects. The other members (windows, sessions, mocks...) were
-- H7 0.5's and are not in 0.6: they stay here, as the rest of this bundle's
-- 0.5 API does, until the official plugins are ported.

--- @since 2.0
export type Expectation = {
	toBe: (self: Expectation, expected: any) -> (),
	--- Deep equality for tables.
	toEqual: (self: Expectation, expected: any) -> (),
	toMatch: (self: Expectation, pattern: string) -> (),
	toContain: (self: Expectation, part: any) -> (),
	toBeNil: (self: Expectation) -> (),
	toBeTruthy: (self: Expectation) -> (),
	toThrow: (self: Expectation, code: string?) -> (),
	--- 0.5. H7 0.6 has no snapshots: it raises an error.
	toMatchSnapshot: (self: Expectation, name: string) -> (),
	never: Expectation,
}

declare function describe(name: string, body: () -> ()): ()
declare function it(name: string, body: () -> ()): ()
declare function beforeEach(body: () -> ()): ()
--- Extra arguments are ignored, so expect(string.find(s, "x")) checks the
--- first value a call returns.
declare function expect(value: any, ...: any): Expectation

--- A thread under test: a real Session handle whose values the test sets.
--- @since 2.0
export type FakeSessionSpec = {
	Cwd: string,
	Id: string?,
	--- The chat's id (default "chat-<n>"). false: a new thread whose agent
	--- has not started, so it has no chat yet.
	ChatId: (string | false)?,
	Title: string?,
	Name: string?,
	Model: string?,
	Mode: string?,
	State: SessionState?,
	Backend: string?,
	--- A thread a plugin started (Agents:Start).
	Background: BackgroundInfo?,
	--- The stored transcript Chat:Transcript returns.
	Transcript: { Entry }?,
}

--- @since 2.0
export type FakeSession = Session & {
	--- Set a live field: s:Set("State", "busy").
	Set: (self: FakeSession, field: string, value: any) -> (),
	--- What plugins sent with Send/Steer, in order.
	Sent: { string },
	--- The backends plugins changed it to with Swap, in order.
	Swaps: { string },
	--- The chips on the thread (Prompt:Attach), oldest first. Send takes the
	--- ones not Sticky, as a message does in H7.
	Chips: { Block },
	--- Add a subagent (Agents mock); returns it, with settable values.
	AddAgent: (self: FakeSession, spec: { Id: string, Name: string, State: SubagentState?, Todo: string? }) -> FakeSubagent,
	--- Close the thread, as the user would: it leaves Sessions.All (with its
	--- subagents), Sessions:Get no longer finds it, and Sessions.Closed fires.
	Close: (self: FakeSession) -> (),
}

--- @since 2.0
export type FakeSubagent = Subagent & {
	Set: (self: FakeSubagent, field: string, value: any) -> (),
	--- Take it off its thread's list (as a cleared chat drops its
	--- subagents): Agents:For and Agents:Get no longer have it.
	Remove: (self: FakeSubagent) -> (),
}

--- A window that renders to plain text (no colours), a cell per character.
--- The test calling its methods acts as the user: OpenSession then needs no
--- Windows scope. Plugin code gets the same window from Windows (All, Get,
--- Showing, Focused, Opened) and from invocations, and is checked as in
--- H7: OpenSession, OpenAgent, Compose, NewChat and Resume raise
--- h7/scope_denied without the drive scope, OpenSession and OpenAgent take
--- only a Session from Sessions (else h7/bad_argument), and NewChat takes
--- only an open thread's folder, or none on a window showing a thread
--- (else h7/unavailable). Its Session reads nil to plugin code without
--- sessions read. Once closed, Open and Focused are false, Session reads
--- nil to plugin code, and its methods do nothing. Windows.Focused is the
--- window last given a Press or Command, a focused one before one set
--- unfocused; with none given input, the one made last. IdleMs is 0 until
--- set, and a Press or Command sets it to 0, as the window's input reports
--- do in H7. A window made once the plugin runs fires Windows.Opened.
--- @since 2.0
export type FakeWindow = Window & {
	--- Set it as the terminal would on losing or getting the focus
	--- (win.Focused:Set(false)); its Changed fires.
	Focused: ReadValue<boolean> & { Set: (self: any, value: boolean) -> () },
	--- Set it as the client's input reports would.
	IdleMs: ReadValue<number> & { Set: (self: any, value: number) -> () },
	--- A bar's text ("top", "status"...), segments joined as the TUI joins them.
	Bar: (self: FakeWindow, bar: BarName) -> string,
	--- The transcript as drawn, decorations included.
	Transcript: (self: FakeWindow) -> string,
	--- The top-most open float or screen, or "" if none.
	Front: (self: FakeWindow) -> string,
	--- Everything, as the TUI would lay it out.
	Screen: (self: FakeWindow) -> string,
	--- Press a key, through the keymap ("enter", "ctrl+b", "<leader>g").
	--- While a float, screen or split is open, its Keys come first; then
	--- "up", "down" and "enter" move and activate its first Table or List
	--- with a Selected value, and "esc" closes it.
	Press: (self: FakeWindow, key: string) -> (),
	--- Run a slash command as if typed.
	Command: (self: FakeWindow, line: string) -> (),
	--- Enter transcript mode with this row focused: a ChatRow.Id, so
	--- "batch:<first tool call id>" for a folded batch's own row.
	FocusRow: (self: FakeWindow, rowId: string) -> (),
	--- What OpenSession/OpenAgent/Compose did, in order: "agent <session> <id>",
	--- with " back <action>" when OpenAgent got opts.Back. SwitchBackend adds
	--- "switch <session> <backend> <new session>" and shows the new thread, a
	--- FakeSession; a backend Backends does not list, or lists as not
	--- Enabled, fails with h7/unavailable.
	Actions: { string },
	Toasts: { string },
	Resize: (self: FakeWindow, columns: number, rows: number) -> (),
	--- Run what Input:Idle set, as the window's idle key would.
	Idle: (self: FakeWindow) -> (),
	--- Type into the first visible TextField of the top-most float or
	--- screen, as the user would once it has the focus: the text goes on
	--- the end of its Value.
	Type: (self: FakeWindow, text: string) -> (),
	--- Set the Value of the visible field (TextField, NumberField, Toggle or
	--- Select) with this Label in the top-most float or screen.
	Fill: (self: FakeWindow, label: string, value: any) -> (),
	--- Submit the first visible Form of the top-most float or screen, as
	--- ctrl+s does: its OnSubmit runs.
	Submit: (self: FakeWindow) -> (),
	--- Close the window, as the user would: it leaves Windows.All, Get and
	--- Showing, Open turns false and Windows.Closed fires (as
	--- h:Fire("Windows.Closed", w) does). Ids are never reused.
	Close: (self: FakeWindow) -> (),
}

--- @since 2.0
export type FakeClock = {
	Now: (self: FakeClock) -> number,
	--- Move time on, running due timers and tasks in order.
	Advance: (self: FakeClock, ms: number) -> (),
}

--- The clipboard of every FakeWindow. Clipboard:Copy adds to Copied, and
--- the text becomes what a read gives; over 1 MiB it fails with
--- h7/bad_argument, and with no window it gives false. Clipboard:Read
--- gives the text only in the Run of a key or command the test pressed
--- (FakeWindow:Press or Command) in that window, before the Run returns;
--- anywhere else (an IdleSpec.Run, a task, a Then) it gives nil at once,
--- as in H7. As in H7 the window answers Copy and that Read later, so a
--- Run takes the answer with Then: a Run is called, not run as a task,
--- and its Await raises h7/not_async. Without the read scope Read raises
--- h7/scope_denied. A value that is not a Window raises h7/bad_argument.
--- @since 2.0
export type ClipboardMock = {
	--- What a read gives (nil: the clipboard is empty).
	Set: (self: ClipboardMock, text: string?) -> (),
	--- True: the window cannot copy or read, as one without OSC 52 or a
	--- system clipboard: Copy gives false and Read nil. False undoes it.
	Refuse: (self: ClipboardMock, on: boolean) -> (),
	--- The texts copied, in order (not those refused).
	Copied: { string },
}

--- @since 2.0
export type ModelMock = {
	--- Answer every Complete with fn's result: a string is the answer's
	--- text (or, after "!", an h7/model_failed message); an Answer gives
	--- its fields (Model defaults to the spec's, else "haiku"); an H7Error
	--- makes Complete fail with it (h7/model_timeout, h7/too_many,
	--- h7/limited...). Before fn runs, a spec H7 refuses fails with
	--- h7/model_invalid, as in H7 (a blank Prompt, a bad Model, MaxTokens
	--- or TimeoutMs, a Backend other than "claude"). With no Reply set,
	--- Complete fails with h7/model_failed.
	Reply: (self: ModelMock, fn: (spec: CompleteSpec) -> string | Answer | H7Error) -> (),
	--- What Model:List gives (default none); a ReadValue already read
	--- changes too.
	SetModels: (self: ModelMock, models: { ModelInfo }) -> (),
	--- Every Complete call, refused ones too.
	Calls: { CompleteSpec },
}

--- @since 2.0
export type ExecMock = {
	--- What Run returns for program (and args, if given; nil matches any).
	--- An H7Error makes Run fail with it (h7/exec_not_found,
	--- h7/exec_timeout...). An unstubbed program fails with
	--- h7/exec_not_found. Exec:Has is true only for a stubbed program
	--- whose stub is not h7/exec_not_found. A function result is called
	--- with the RunSpec and returns the RunResult or H7Error. Run checks
	--- the RunSpec as H7 does: what H7 throws it throws, and a refused Env
	--- variable, a wrong TimeoutMs or Cwd fails the same way.
	Stub: (
		self: ExecMock,
		program: string,
		args: { string }?,
		result: RunResult | H7Error | (RunSpec) -> RunResult | H7Error
	) -> (),
	Calls: { RunSpec },
}

--- @since 2.0
export type NetMock = {
	--- What a request to url returns: Headers default to {} (give names in
	--- lowercase, as H7 does), Url to url. method (default: any) lets a GET
	--- and a POST to one url answer differently. An H7Error makes the
	--- request fail with it (h7/net_timeout, h7/net_failed...). An unstubbed
	--- url fails with h7/net_failed.
	Stub: (
		self: NetMock,
		url: string,
		response: { Status: number, Body: string, Headers: { [string]: string }? } | H7Error,
		method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")?
	) -> (),
	Calls: { Request },
}

--- @since 2.0
export type HistoryMock = {
	--- What History:Usage returns. A row may add AtMs (Unix ms) to test
	--- SinceMs: Usage leaves out a row with AtMs before it, and drops AtMs.
	SetUsage: (self: HistoryMock, rows: { UsageRow }) -> (),
	--- What History:PluginUsage returns, filtered the same way.
	SetPluginUsage: (self: HistoryMock, rows: { PluginUsageRow }) -> (),
	--- What Scan lists, in any order: it sorts them by Backend, then ChatId,
	--- 200 a batch. Backend defaults to "claude", Cwd and Title to "",
	--- UpdatedAtMs to 0. Scan and Read need the read scope, Usage and
	--- PluginUsage need usage (read implies it); see H7Test:Deny.
	SetChats: (
		self: HistoryMock,
		chats: { { ChatId: string, Backend: string?, Cwd: string?, Title: string?, UpdatedAtMs: number? } }
	) -> (),
	--- What Read returns for chatId, oldest first; Read keeps the newest
	--- limit (default 500, at most 5000). nil clears them. Read of a chat
	--- with no entries and not in SetChats fails with h7/not_found; one
	--- only in SetChats gives {}.
	SetEntries: (self: HistoryMock, chatId: string, entries: { Entry }?) -> (),
	--- The methods called, in order: "Usage", "PluginUsage", "Scan", "Read".
	Calls: { string },
}

--- @since 2.0
export type GitMock = {
	--- Set the status Git:Watch/Status return for folder (nil: not a repo).
	SetStatus: (self: GitMock, folder: string, status: GitStatus?) -> (),
	--- Set the worktrees of the repository at repo: Git:Worktrees for any
	--- folder in one of them gives this list, and the write calls change it
	--- (AddWorktree adds a clean one; RemoveWorktree refuses a Dirty one
	--- with h7/git_dirty; PruneWorktrees drops the Prunable ones). Both
	--- check Git.d.luau's worktree roots: $workspace, <MainRoot>.worktrees/,
	--- $data (<Home>/plugin-data/<name>/files) and the `dir` setting.
	SetWorktrees: (self: GitMock, repo: string, trees: { Worktree }) -> (),
	--- The next call of a write method ("AddWorktree", "RemoveWorktree",
	--- "PruneWorktrees", "DeleteBranch", "Fetch") fails with err.
	Fail: (self: GitMock, method: string, err: H7Error) -> (),
	--- The write calls, in order: "add <folder> <branch> <path> [from]",
	--- "remove <folder> <path>", "prune <folder>", "delete <folder>
	--- <branch> [force]", "fetch <folder> [remote]".
	Calls: { string },
}

--- @since 2.0
export type ChatMock = {
	--- Each Chat:Fork: the thread forked, the new one, its name, AtEntry
	--- and how many entries it got.
	Forks: { { From: string, To: string, Name: string, AtEntry: string?, Entries: number } },
}

--- @since 2.0
export type AgentsMock = {
	--- Each Agents:Start spec, in order. A started thread is a FakeSession.
	Started: { StartSpec },
	--- The threads Start made, in order, to Fire their signals on.
	Threads: { FakeSession },
	--- Every Start fails with err from now on; nil starts threads again.
	Fail: (self: AgentsMock, err: H7Error?) -> (),
}

--- What the plugin did with Theme. Palettes and Motion are what it passed
--- to Register and SetMotion; Current is the name it last passed to Use.
--- @since 2.0
export type ThemeMock = {
	Palettes: { [string]: Palette },
	Current: string?,
	Motion: MotionSpec?,
	--- The client asks for reduced motion (Theme.Reduced follows).
	SetClientReduced: (self: ThemeMock, reduced: boolean) -> (),
}

--- @since 2.0
--- One slot per plugin, as in H7: a new Connect retires the older
--- connection (its Set, Clear and Remove then do nothing). Set checks the
--- Activity as H7 does. The 4 s gap between updates is left out.
export type PresenceMock = {
	--- What the provider shows now: nil once cleared or disconnected.
	Activity: Activity?,
	--- Every Set (its Activity) and Clear ("clear"), in order.
	Sent: { Activity | "clear" },
	--- Each Connect's options, in order.
	Connects: { { Provider: string, AppId: string? } },
	--- Set every connection's Status, as the provider would. It starts
	--- "off", as H7's does before anything is shown.
	SetStatus: (self: PresenceMock, state: "connecting" | "connected" | "unavailable" | "off", detail: string?) -> (),
}

--- An approval the test made with h:Approval: its Tool fields default to
--- a Bash call ("run", "Run").
--- @since 2.0
export type FakeApprovalSpec = {
	Id: string?,
	Tool: { Name: string?, Kind: ToolKind?, Verb: string?, Target: string?, Subjects: { string }?, Input: any? }?,
	AgentId: string?,
	Seen: boolean?,
}

--- @since 2.0
export type BackendsMock = {
	--- Add a backend, or replace the one with its Id. Claude Code ("claude")
	--- is there from the start, with the models, modes and efforts H7's
	--- catalog gives it.
	Set: (self: BackendsMock, info: BackendInfo) -> (),
	--- What Backends:Usage gives for a backend: nil (as from the start) if
	--- nothing is known, a text to fail with h7/unavailable saying it.
	SetUsage: (self: BackendsMock, id: string, usage: (UsageLimits | string)?) -> (),
}

--- The manage half of the Plugins mock.
--- @since 2.0
export type PluginsMock = {
	--- What Plugins.All lists: every installed plugin.
	Set: (self: PluginsMock, plugins: { PluginInfo }) -> (),
	--- What Plugins:Registry returns. An H7Error makes it fail with it.
	SetRegistry: (self: PluginsMock, entries: { RegistryEntry } | H7Error) -> (),
	--- True: Plugins:Registry waits, each read keeping the registry as it
	--- was when asked. False answers every read that waits.
	HoldRegistry: (self: PluginsMock, on: boolean) -> (),
	--- True: Plugins:Health waits, each read keeping the checks as they
	--- were when asked. False answers every read that waits, the newest
	--- first, so the oldest answer lands last.
	HoldHealth: (self: PluginsMock, on: boolean) -> (),
	--- Move the newest Job for name on to step; err is its Error for
	--- "failed". Every Job starts at "fetching". "done" resolves Done true,
	--- and a removed plugin leaves All; "failed" and "declined" resolve it
	--- false.
	Step: (self: PluginsMock, name: string, step: string, err: string?) -> (),
	--- What Plugins:Detail returns for name, at any version. An H7Error
	--- makes it fail with it; a name with none fails h7/plugin_unknown.
	SetDetail: (self: PluginsMock, name: string, detail: PluginDetail | H7Error) -> (),
	--- What Plugins:Health returns for name (default: no checks). An
	--- H7Error makes it fail with it.
	SetHealth: (self: PluginsMock, name: string, checks: { HealthCheck } | H7Error) -> (),
	--- What Plugins:Costs holds, by plugin name.
	SetCosts: (self: PluginsMock, costs: { [string]: PluginCost }) -> (),
	--- Every plugin's log lines, in any order: Plugins:Log sorts them newest
	--- first and narrows them by its query.
	SetLog: (self: PluginsMock, lines: { LogEntry }) -> (),
	--- What Plugins:SettingsOf holds for name. SaveSettings fails with
	--- h7/stale_form unless its rev is the form's Rev, and with
	--- h7/setting_invalid when a value's type is not its field's (a list's
	--- items checked by Item.Type); otherwise it sets each value (removing
	--- one equal to its default, and each key in reset) and changes the Rev.
	SetSettings: (self: PluginsMock, name: string, form: SettingsForm) -> (),
	--- What Plugins:KeysOf holds for name; each binding's Keys here are the
	--- plugin's defaults. Rebind sets an action's Keys ({} unbinds) and its
	--- Source "user"; nil puts the defaults back, with Source "default".
	SetKeys: (self: PluginsMock, name: string, bindings: { Binding }) -> (),
	--- What Plugins:Grants holds for name. Revoke removes the rule, or
	--- fails with h7/grant_unknown.
	SetGrants: (self: PluginsMock, name: string, grants: { InstallGrant }) -> (),
	--- The next call of method ("Rebind" or "Revoke") fails with err. The
	--- call is still recorded in Calls.
	Fail: (self: PluginsMock, method: string, err: H7Error) -> (),
	--- Serve the members as an H7 that does not wire them yet: reading or
	--- calling one throws h7/unavailable, as H7 0.5.0 does for its preview
	--- members ("Registry", "Detail", "SettingsOf", "SaveSettings",
	--- "KeysOf", "Rebind", "Grants", "Revoke"). An empty list serves them
	--- all again.
	Unavailable: (self: PluginsMock, members: { string }) -> (),
	--- What the plugin asked, in order: "Enable git false", "Install x",
	--- "Update x", "Update" (all: a Job for each registry entry whose
	--- version is newer than the installed one, by semver), "Remove x",
	--- "Reload x", "Health x", "Detail x <version>" (no version when
	--- nil), "SaveSettings x a=1 b=on <rev>" (keys
	--- sorted, a list joined by commas, reset keys as -key), "Rebind
	--- x.action ctrl+g" ("none" for {}, "default" for nil) and "Revoke x
	--- <rule>". Enable sets the plugin's State to "loaded" or "disabled";
	--- Reload resolves true.
	Calls: { string },
}

--- The Workspace mock. It counts every thread the test made, dormant ones
--- too ("ended" stands for a closed one); Folders are sorted by Key. Key
--- follows h7:About's Os ("windows": backslashes, lower case; else the
--- path as given, case kept), so compare Keys with each other, never with
--- a literal. Describe, FindUp and Inside check their arguments as H7
--- does. Without sessions read, Folder.Sessions holds read-only tables
--- with only an Id, as in H7.
--- @since 2.0
export type WorkspaceMock = {
	--- Whether the user trusted folder (and the folders below it; the
	--- nearest one set wins). A folder never set is trusted.
	SetTrusted: (self: WorkspaceMock, folder: string, trusted: boolean) -> (),
	--- Put a file or folder at path for Workspace:FindUp to find (false
	--- takes it away). FindUp sees nothing else.
	SetFile: (self: WorkspaceMock, path: string, present: boolean?) -> (),
}

--- What a stub returns to fail the call it answers: H7Test.Error(code).
--- @since 2.0
export type H7TestError = { code: string, message: string, next: string }

--- A call a fake service got: its arguments by field (`{ SinceDay = ... }`).
--- @since 2.0
export type H7TestCall = { Service: string, Method: string, From: string, Args: { [string]: any } }

--- A call of the plugin's that H7 refused: by the Warden, by the service,
--- or for want of consent. Tool is the tool it needed ("git:read"), Action
--- the same as the Warden's audit names it ("tool:git:read"), To the
--- service's address, From the plugin's address (since 3.0).
--- @since 2.0
export type H7TestRefusal = { To: string, Action: string, Tool: string, Code: string, From: string }

--- A call a dry run held back: what the plugin tried.
--- @since 3.1
export type H7TestEffect = { Method: string, Args: string, At: number }

--- A notice H7 raised about the plugin.
--- @since 2.0
export type H7TestNotice = { Code: string, Detail: string }

--- A panel (spec 9.6) as clients see it: the listed screen mount
--- "panel.<id>". Each element is its node (see H7TestMount) with Id and
--- Kind ("text", "list", "table", "progress", "form" or "button"); a
--- button's words are its Label.
--- @since 2.0
export type H7TestPanel = { Title: string?, Elements: { { [string]: any } } }

--- A plugin UI mount (spec 9.6) as clients see it. Slot and Show are
--- names ("sidebar", "listed"; Show nil when not set); Problem is why the
--- latest draw failed, "" when it drew; Nodes is the tree in pre-order,
--- each node with Path, Depth, Component ("text"), Text, Tone, Motion,
--- Events and the rest of its component's fields.
--- @since 2.0
export type H7TestMount = {
	Slot: string?,
	Show: string?,
	Title: string,
	Order: number,
	Target: string,
	At: number,
	Problem: string,
	Nodes: { { [string]: any } },
}

--- A palette or words accent (spec 9.6) as clients see it. Kind is
--- "palette" or "words"; each colour is { Tone, Color }.
--- @since 2.0
export type H7TestAccent = {
	Kind: string?,
	Label: string,
	Colors: { { Tone: string, Color: string } },
	Words: { string },
}

--- One of the plugin's settings as clients list it: a catalog Option.
--- Kind is "toggle", "number", "text" or "choice"; Value and Default are
--- strings ("true", "15", the text or the choice).
--- @since 2.0
export type H7TestOption = {
	Id: string,
	Label: string,
	Help: string,
	Kind: string,
	Choices: { { Value: string, Label: string, Help: string } },
	Value: string?,
	Default: string?,
	Enabled: boolean,
}

--- A view an intent names, as the person's window gets it. Kind is
--- "mount", "thread", "picker", "settings", "plugins", "help" or "log";
--- the other fields are set as the kind needs them.
--- @since 3.0
export type H7TestView = {
	Kind: string,
	Plugin: string?,
	Mount: string?,
	Thread: string?,
	Option: string?,
	PluginLog: string?,
}

--- A reply as the person read it. Tone is "normal", "ok", "warn" or
--- "error"; Code is its h7/ error code. Request is the commands.run
--- request a later reply answers; To is where it went, as in H7TestIntent.
--- @since 3.0
export type H7TestReply = {
	Text: string,
	Tone: string,
	Code: string?,
	Next: string?,
	Request: string?,
	To: string,
}

--- An intent the plugin sent. Kind is "open", "focus", "close", "ask",
--- "reply" or "notify", and the one field it needs is set (View, Ask,
--- Reply or Note). From is "plugin:<name>". To is "window" (the spec's
--- window), "all" or "default" (no caller).
--- @since 3.0
export type H7TestIntent = {
	Id: string,
	Kind: string,
	From: string,
	View: H7TestView?,
	Ask: {
		Prompt: string,
		Form: string,
		Question: string,
		Choices: { { Id: string, Label: string, Detail: string? } },
		Default: string?,
		Placeholder: string?,
		TimeoutMs: number?,
		--- A paged ask: the plugin that pages its choices (Choices is empty).
		Source: string?,
	}?,
	Reply: { Text: string, Tone: string, Code: string?, Next: string? }?,
	Note: { Text: string, Tone: string, TtlMs: number, Group: string? }?,
	Request: string?,
	SentMs: number,
	To: string,
}

declare extern type H7TestHarness with
	--- How a fake service answers `call` (`"Days"` or `"days"`) of `service`
	--- (`"Usage"` or `"usage"`): a value for every call, a function of the
	--- call's arguments, or H7Test.Error(...). A reply with one field is that
	--- field's value; a streaming call's answer is a list of items. A call
	--- with no stub fails the spec ("unstubbed: Usage:Days"), and the
	--- plugin's call fails with h7/unavailable.
	--- @since 2.0
	function Stub(self, service: string, call: string, answer: any): ()
	--- Run a plugin command as a person would: whether a handler ran.
	--- @since 2.0
	function Command(self, name: string, args: string?): boolean
	--- Run a key action: whether a handler ran.
	--- @since 2.0
	function Key(self, action: string): boolean
	--- Call one of the plugin's exports (Plugins:Export) and return its result.
	--- @since 2.0
	function Invoke(self, fn: string, ...: any): any
	--- Run the plugin's handler for a hook point (tool.check) with the
	--- point's input, as a chain would, and return its verdict in the shape
	--- the handler returns it: "pass", "ask" or a table such as
	--- { Deny = reason } or { Ask = reason, Offer = { "thread" } }. A fault
	--- fails with its code.
	--- @since 3.1
	function Hook(self, point: string, input: { [string]: any }): any
	--- Run the plugin's health() (src/health.luau) now and return its
	--- items, each with the class H7 gives its Code: { Level, Text, Next,
	--- Code, Class }. Empty for a plugin with no src/health.luau. The clock
	--- stands still, so a health() that waits on a timer does not answer
	--- here.
	--- @since 3.1
	function Health(self): { { Level: string, Text: string, Next: string?, Code: string?, Class: string? } }
	--- Run one of the plugin's tools ([tools.<name>], Tools:Handle) with
	--- its input, as the agent would, and return what the model reads and
	--- whether it reads it as an error. A failure or a timeout is worded
	--- for the model, not raised. A tool the plugin does not declare fails
	--- with h7/unavailable.
	--- @since 3.1
	function CallTool(self, name: string, input: { [string]: any }?, thread: string?): (string, boolean)
	--- Search one of the plugin's context sources ([context.<source>],
	--- Context:Provide) with query, as a client or the agent would, and
	--- return its choices: { Id, Label, Detail?, Group?, Keywords } each, at
	--- most 50. A lazy plugin wakes first. A provider that fails gives none
	--- and its log says why; one that takes longer than 1 s fails with
	--- h7/context_timeout.
	--- @since 3.1
	function Search(self, source: string, query: string?, thread: string?): { { Id: string, Label: string, Detail: string?, Group: string?, Keywords: { string } } }
	--- Fetch one item from one of the plugin's context sources, as a
	--- client or the agent would: { Source, Id, Kind, Title, Text,
	--- Truncated }. The text is cut at 64 KB, with Truncated set. A
	--- provider that fails fails with h7/context_failed,
	--- and one that takes longer than 5 s with h7/context_timeout.
	--- @since 3.1
	function Fetch(self, source: string, id: string, thread: string?): { Source: string, Id: string, Kind: string, Title: string, Text: string, Truncated: boolean }
	--- Send a service event to every subscriber: how many it reached. An
	--- event with one field is that field's value. Given a thread
	--- (thread/<id>) and a log kind (text or thread.text) instead, append
	--- that entry to the thread for Threads.Events and return its seq.
	--- @since 2.0
	function Emit(self, service: string, event: string, value: any): number
	--- Move the clock on by ms, running every Tasks timer and firing every
	--- scheduled job that comes due.
	--- @since 2.0
	function Advance(self, ms: number): ()
	--- The clock, in Unix ms (2026-01-01T00:00:00Z unless H7Test.new said).
	--- @since 2.0
	function Now(self): number
	--- The calls the fake services got (of one service, if named), oldest first.
	--- @since 2.0
	function Calls(self, service: string?): { H7TestCall }
	--- The plugin's calls that H7 refused, oldest first. Each fails the
	--- spec at the step it happens in, unless ExpectRefusal expects it.
	--- Only the plugin under test's: a refusal of another plugin
	--- H7Test.new loaded (Plugins) always fails the spec at its step.
	--- @since 2.0
	function Refused(self): { H7TestRefusal }
	--- The properties of the plugin's state node, or of one below it
	--- ("ui/usage"); nil when there is none.
	--- @since 2.0
	function Node(self, path: string?): { [string]: any }?
	--- A panel of the plugin's, or nil.
	--- @since 2.0
	function Panel(self, id: string): H7TestPanel?
	--- Mount `id` of the plugin's (UI:Mount), or nil.
	--- @since 2.0
	function Mount(self, id: string): H7TestMount?
	--- Palette or words accent `id` of the plugin's, or nil.
	--- @since 2.0
	function Accent(self, id: string): H7TestAccent?
	--- The plugin as /plugins lists it (Status, Origin, Restarts, Code...).
	--- `plugin` names another plugin H7Test.new loaded (Plugins).
	--- @since 2.0
	function Status(self, plugin: string?): { [string]: any }?
	--- The plugin's log lines ("warn: ..."). `plugin` names another plugin
	--- H7Test.new loaded (Plugins).
	--- @since 2.0
	function Log(self, plugin: string?): { string }
	--- The notices H7 raised about the plugin.
	--- @since 2.0
	function Notices(self): { H7TestNotice }
	--- Reload the plugin, as /plugin reload does.
	--- @since 2.0
	function Reload(self): ()
	--- Save a setting as the person does (nil removes it). Before Start it
	--- is saved when the plugin starts; after, the plugin gets the new value
	--- and Settings.Changed fires.
	--- @since 2.0
	function SetSetting(self, key: string, value: any): ()
	--- The plugin's settings as clients list them, with their saved values.
	--- @since 2.0
	function Options(self): { H7TestOption }
	--- Press the node at path of a mount ("1.0"; a panel "panel.<id>"
	--- takes its element's index) as the spec's window would, through
	--- plugin.ui_event: whether a handler ran. A node with no press raises
	--- h7/plugin_ui_unknown.
	--- @since 3.0
	function Press(self, mount: string, path: string | number): boolean
	--- Type value into the input at path, as Press does.
	--- @since 3.0
	function Change(self, mount: string, path: string | number, value: string): boolean
	--- Submit the input or form at path, as Press does.
	--- @since 3.0
	function Submit(self, mount: string, path: string | number): boolean
	--- Every intent the plugin sent, oldest first: those its replies
	--- carried and those it sent on its own.
	--- @since 3.0
	function Intents(self): { H7TestIntent }
	--- The replies the person read, oldest first.
	--- @since 3.0
	function Replies(self): { H7TestReply }
	--- Answer an open ask as the person: its prompt address, or the ask
	--- intent from Intents. value is "yes" or "no" for a confirm, a
	--- choice's Id for a pick, the text for a text, and a list of Ids for
	--- a multi (sent as the JSON list a window sends). An ask that is not
	--- open raises an error. An answer the server refuses, off the ask's
	--- Pattern or not a list of its choices, raises h7/gateway_bad_request
	--- and the ask stays open.
	--- @since 3.0
	function Answer(self, prompt: string | H7TestIntent, value: string | { string }): ()
	--- One page of a paged ask, as the spec's window asks for it: the ask's
	--- Source runs with query (default "") and page (default 1, the
	--- first). An ask that is not open, or has no Source, raises
	--- h7/prompt_unknown; a Source that fails raises h7/plugin_error.
	--- @since 3.0
	function Page(self, prompt: string | H7TestIntent, query: string?, page: number?): { Choices: { { Id: string, Label: string, Detail: string? } }, More: boolean }
	--- One argument's completions, as the spec's window asks for them
	--- through plugin.complete: the completer Input:Complete registered for
	--- command runs with arg, partial (default "") and thread. A command
	--- with no completer gives none; a completer that fails raises
	--- h7/plugin_error.
	--- @since 3.0
	function Complete(self, command: string, arg: string, partial: string?, thread: string?): { { Id: string, Label: string, Detail: string? } }
	--- Close a view as the person does (esc): one of the plugin's mounts
	--- by id ("panel.<id>" for a panel), or a View from Intents. Its
	--- OnClose runs.
	--- @since 3.0
	function Close(self, view: string | H7TestView): ()
	--- End the spec's window's session: the mounts only it drew go and run
	--- OnClose, and the asks shown there end as declined. The next command,
	--- key or UI event comes from a new window.
	--- @since 3.0
	function EndSession(self): ()
	--- A workspace at path, as the person's workspace book holds one: the
	--- plugin's calls into folders below it go through. "read" lets it
	--- read there only; "write" lets it change files too, once it has the
	--- consent for a scope that writes (Consent). With none, every
	--- workspace call is refused h7/no_workspace, as in H7.
	--- @since 3.0
	function Workspace(self, path: string, level: "read" | "write"): ()
	--- The person's answer when the plugin asks for scope ("exec:run",
	--- "files:write"): true is yes. A scope the spec does not give is
	--- declined, and the call that asked is refused h7/consent_needed.
	--- @since 3.0
	function Consent(self, scope: string, yes: boolean): ()
	--- The last of the plugin's calls H7 refused, or nil. Only the
	--- plugin under test's, as Refused.
	--- @since 3.0
	function LastRefusal(self): H7TestRefusal?
	--- Run fn, in whose steps the plugin's calls may be refused with code:
	--- those do not fail the spec, and at least one must come. Gives the
	--- first of them. Any other refusal fails the spec at its step, and
	--- so does any refusal of another plugin H7Test.new loaded.
	--- @since 3.0
	function ExpectRefusal(self, code: string, fn: () -> ()): H7TestRefusal
	--- In a dry run (H7Test.new({ Dry = true })), every call H7 held back,
	--- oldest first. A read (no workspace write, no tokens spent, nothing
	--- spawned, and a basic or read scope that is not sensitive) goes
	--- through; any other call gets an empty success and is listed here,
	--- or is refused when the grant does not hold its scope.
	--- Method is <service>.<call> (plugin.invoke for another plugin's
	--- export), Args the call's arguments as JSON with secrets hidden, At
	--- the clock in Unix ms. Raises when the H7Test is not dry.
	--- @since 3.1
	function Effects(self): { H7TestEffect }
	--- @since 2.0
	Clock: FakeClock
	--- @since 2.0
	Model: ModelMock
	--- @since 2.0
	Clipboard: ClipboardMock
	--- @since 2.0
	Exec: ExecMock
	--- The files Fs sees: an in-memory tree, with H7's rules (apis/fs):
	--- the read and write paths plugin.toml lists, $workspace as the live
	--- threads' Cwd, $data at `<Home>/plugin-data/<name>/files` and $home
	--- as the folder that holds Home (h7:About; /home/tester by default).
	--- H7's home but $data, the agents' folders in $home and, for Write,
	--- the protected names (.git, .claude, .mcp.json...) are refused as in
	--- H7: Write gives (false, { code = "h7/fs_denied" }), Read nil, Exists
	--- false. SetFile puts a file in the tree (nil text removes it; its
	--- folders exist while it does); File gives a file's text as SetFile
	--- or the plugin's Fs:Write left it, or nil. Either path may start
	--- with $data or $home.
	--- @since 2.0
	Fs: { SetFile: (self: any, path: string, text: string?) -> (), File: (self: any, path: string) -> string? }
	--- @since 2.0
	Net: NetMock
	--- @since 2.0
	Git: GitMock
	--- @since 2.0
	Theme: ThemeMock
	--- @since 2.0
	Chat: ChatMock
	--- @since 2.0
	History: HistoryMock
	--- @since 2.0
	Backends: BackendsMock
	--- @since 2.0
	Plugins: PluginsMock
	--- @since 2.0
	Agents: AgentsMock
	--- Log lines and problems the plugin wrote.
	--- @since 2.0
	Logs: { string }
	--- @since 2.0
	Problems: { string }
	--- OS notifications sent.
	--- @since 2.0
	Notes: { Note }
	--- The Presence mock.
	--- @since 2.0
	Presence: PresenceMock
	--- Settings, as config.toml would set them; with folder, as that
	--- folder's .h7/config.toml would (Settings:For).
	--- @since 2.0
	function SetSetting(self, key: string, value: any, folder: string?): ()
	--- A secret setting's value, as the user would enter it (nil unsets
	--- it). Secrets:Get then gives a Secret, never the value, and Net sends
	--- the value (wrapped by Format) only to the hosts the setting lists,
	--- as H7 does: an unset secret or one with no hosts fails the request
	--- with h7/bad_argument, another host with h7/perm_denied. Calls keeps
	--- the Secret, which prints as Secret(<key>).
	--- @since 2.0
	function SetSecret(self, key: string, value: string?): ()
	--- @since 2.0
	function Session(self, spec: FakeSessionSpec): FakeSession
	--- @since 2.0
	function Window(self, spec: { Columns: number?, Rows: number?, Session: Session? }?): FakeWindow
	--- Fire a service signal: h:Fire("Sessions.TurnEnded", s, { IsError = false, ... }).
	--- Runs the handlers and every task they start until all are done or
	--- parked on the clock; mock futures (Model, Exec, Net, Git) resolve at
	--- once. Sessions.ToolCalled/ThinkingFinished/TextFinished/UserSent also
	--- add the row to the thread's fake transcript; Sessions.Closed takes
	--- the thread out of Sessions.All.
	--- @since 2.0
	function Fire(self, signal: string, ...: any): ()
	--- Add a request to Approvals.Pending and fire Approvals.Requested.
	--- @since 2.0
	function Approval(self, session: Session, spec: FakeApprovalSpec?): PendingApproval
	--- Mark a pending approval Seen, as a window showing it on screen does.
	--- @since 2.0
	function SeeApproval(self, approval: PendingApproval): ()
	--- Take it out of Approvals.Pending and fire Approvals.Resolved.
	--- @since 2.0
	function ResolveApproval(self, approval: PendingApproval, how: ("allowed" | "denied" | "cancelled")?): ()
	--- Rename a chat as the user would (Chat NamedBy = "user").
	--- @since 2.0
	function RenameAsUser(self, session: Session, name: string): ()
	--- Start the plugin host with the plugin: an eager plugin loads now, a
	--- lazy one on its triggers, as in H7.
	--- @since 2.0
	function Start(self): ()
	--- Unload and load again with the same store contents (tests persistence
	--- and migrations).
	--- @since 2.0
	function Restart(self): ()
	--- The chat names set through Chat:Rename, by session id.
	--- @since 2.0
	function NameOf(self, session: Session): string?
	--- Whether Chat:Pin pinned the thread's chat.
	--- @since 2.0
	function PinnedOf(self, session: Session): boolean
	--- A store's raw contents: by key, or for a record store by target (a
	--- thread's chat id, a folder path, "").
	--- @since 2.0
	function Store(self, name: string): { [string]: any }
	--- Seed a store as an older version wrote it (its contents as Store
	--- gives them), to test migrations: the plugin's first read runs its
	--- Storage:Migrate steps from that version.
	--- @since 2.0
	function SetStore(self, name: string, version: number, contents: { [string]: any }?): ()
	--- Grant a scope the manifest declares ("fs.write", "net.hosts"), as
	--- the user's consent would. A bare service key ("net") means the
	--- service itself and every scope of it the manifest declares. Every
	--- declared scope starts granted. A scope the manifest does not declare
	--- raises an error naming it.
	--- @since 2.0
	function Grant(self, scope: string): ()
	--- Refuse one of a service's parameters ("fs.write", "net.hosts"), as
	--- a user who declined it. As in H7, a declined parameter leaves its
	--- whole service out: GetService fails with h7/service_undeclared.
	--- A bare service key ("net") refuses the whole service, as a user who
	--- declined it. Call it before Start (or Restart). A named scope
	--- ("history.read") is declined as in H7: the service stays and what
	--- needs the scope fails with h7/scope_denied, unless another granted
	--- scope implies it. Only History's mock checks named scopes yet; a
	--- scope of another service raises.
	--- @since 2.0
	function Deny(self, scope: string): ()
	--- Ask this plugin's narrower (Approvals:Narrow) about req, as core
	--- does before it shows a prompt. nil: no narrower, or it passed. An
	--- error or an overrun in the narrower gives { Verdict = "ask" }, as in H7.
	--- The verdict is what the gate takes: a deny's Reason trimmed and cut
	--- to 500 characters ("no reason given" when empty), and an Offer only
	--- of the scopes req.Offer holds.
	--- @since 2.0
	function Approve(self, req: ApprovalRequest): Verdict?
	--- Whether this plugin has a narrower set now (Approvals:Narrow, not yet
	--- removed).
	--- @since 2.0
	function Narrowing(self): boolean
	--- Bind keys to an action id ("agents.threads"), as config.toml [keys]
	--- or the plugin that declares it would: Input:KeysFor gives them. An
	--- empty list unbinds it. An action with no Bind has the keys this
	--- plugin's own Input:Map gave it.
	--- @since 2.0
	function Bind(self, action: string, keys: { string }): ()
	--- Stand in for a dependency: Plugins:Get(plugin) returns api, passed
	--- as Export's would be (its functions return Futures to the caller).
	--- A dependency with no Provide acts as one that is not installed.
	--- @since 2.0
	function Provide(self, plugin: string, api: {}): ()
	--- What this plugin gave Plugins:Export, as a consumer gets it: its
	--- functions return Futures, its live values stay live.
	--- @since 2.0
	function Exported(self): any
	--- What h7:About() returns: these fields over the test defaults
	--- (Version "0.5.0-test", Os "linux", Home "/home/tester/.h7"...).
	--- @since 2.0
	function SetAbout(self, fields: { [string]: any }): ()
	--- Theme.Reduced: the user asked for reduced motion (false at first).
	--- @since 2.0
	function SetReduced(self, on: boolean): ()
	--- The words UI:SetWorkingWords set last (nil if none), and its options.
	--- @since 2.0
	function WorkingWords(self): ({ string }?, WorkingWordsOptions?)
end

declare H7Test: {
	--- A fresh fake H7 for this plugin; opts.Now: the clock's start, Unix
	--- ms; opts.Plugins: other plugins to load beside it, each with its own
	--- grant, so calls between them go the real way; opts.Dry: run the
	--- plugin dry (see Effects).
	new: (opts: { Now: number?, Plugins: { string }?, Dry: boolean? }?) -> H7TestHarness,
	--- An error for a stub to fail its call with.
	Error: (code: string, message: string?, next: string?) -> H7TestError,
}
