--!strict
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
	--- True while the backend refuses turns until the reset.
	Limited: boolean,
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
	--- What it works on: a command's first line, a relative path, a URL.
	Target: string,
	--- The raw input, read-only. Prefer Kind/Verb/Target.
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
	IsError: boolean,
	--- Interrupted by the user (Esc) or by a stop.
	Interrupted: boolean,
	DurationMs: number?,
	CostUsd: number?,
	OutputTokens: number?,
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

--- One thread. Fields that never change are plain; the rest are live.
--- A plugin can hold a Session from Window.Session, Invocation.Session or
--- PendingApproval.Session without Sessions; reading anything but Id still
--- needs sessions.read.
--- @since 2.0
declare extern type Session with
	--- H7's thread id.
	Id: string
	--- The folder the thread runs in (fixed for its life).
	--- @scope read
	Cwd: string
	--- The backend id: "claude", "codex"...
	--- @scope read
	Backend: string
	--- @scope read
	Background: BackgroundInfo?
	--- The backend's chat id once known.
	--- @scope read
	ChatId: ReadValue<string?>
	--- The display title: the H7 name, else the first message.
	--- @scope read
	Title: ReadValue<string>
	--- The name given in H7 (by you or a plugin), if any.
	--- @scope read
	Name: ReadValue<string?>
	--- @scope read
	Model: ReadValue<string?>
	--- The permission mode id, as the backend names it ("default", "plan"...).
	--- @scope read
	Mode: ReadValue<string>
	--- @scope read
	Effort: ReadValue<string?>
	--- @scope read
	State: ReadValue<SessionState>
	--- The current tool action ("Run cargo test"), while busy.
	--- @scope read
	Action: ReadValue<string?>
	--- Summary of the oldest pending approval or question, while waiting.
	--- @scope read
	Asks: ReadValue<string?>
	--- When it became busy, waiting or idle (Unix ms).
	--- @scope read
	SinceMs: ReadValue<number>
	--- @scope read
	Context: ReadValue<ContextUse>
	--- @scope read
	CostUsd: ReadValue<number>
	--- @scope read
	Todos: ReadValue<{ Todo }>
	--- How many windows show it.
	--- @scope read
	Windows: ReadValue<number>
	--- @scope read
	Limits: ReadValue<UsageLimits?>
	--- Messages waiting to be sent after the turn (the persistent queue).
	--- @scope read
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
