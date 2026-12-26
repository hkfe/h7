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
	--- Write into the running turn, ahead of the queue, where the backend's
	--- caps allow (Backends caps.steer); else first in the queue.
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
