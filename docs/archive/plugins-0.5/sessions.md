# Sessions

Your threads

Live threads. Every field that changes is a ReadValue; one-off
events are Signals on the service. Text deltas are never sent to plugins.

| | |
|---|---|
| Version | 2.1.0 |
| Set | core |
| Stability | stable |
| Sensitivity | sensitive: one line each |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `read` | Sees your threads: their folder, model, state and what the agent does, and reads your messages and the agent's replies, including messages queued but not sent yet |  |  |
| `drive` | Sends messages to your threads, stops them and changes their model or mode | `read` |  |
| `swap` | Can change a thread's coding agent, which sends its conversation to the other agent's provider | `read` | powerful |
| `bypass` | Can turn approvals off for a thread (bypassPermissions) | `drive` | powerful |

## Session

One thread. Plain fields never change, but for Backend; the rest are live. A plugin can hold a Session from Window.Session, Invocation.Session or PendingApproval.Session without Sessions; reading anything but Id still needs sessions.read.

Since 2.0.

### `Session.Id`

```luau
Id: string
```

H7's thread id.

Since 2.0.

### `Session.Cwd`

```luau
Cwd: string
```

The folder the thread runs in (fixed for its life).

Since 2.0. Needs `read`.

### `Session.Backend`

```luau
Backend: string
```

The backend id: "claude", "codex"... It changes when the thread changes agent in place: read it again after a wait.

Since 2.0. Needs `read`.

### `Session.Background`

```luau
Background: BackgroundInfo?
```

Since 2.0. Needs `read`.

### `Session.ChatId`

```luau
ChatId: ReadValue<string?>
```

The backend's chat id once known.

Since 2.0. Needs `read`.

### `Session.Title`

```luau
Title: ReadValue<string>
```

The display title: the H7 name, else the first message.

Since 2.0. Needs `read`.

### `Session.Name`

```luau
Name: ReadValue<string?>
```

The name given in H7 (by you or a plugin), if any.

Since 2.0. Needs `read`.

### `Session.Model`

```luau
Model: ReadValue<string?>
```

Since 2.0. Needs `read`.

### `Session.Mode`

```luau
Mode: ReadValue<string>
```

The permission mode id, as the backend names it ("default", "plan"...).

Since 2.0. Needs `read`.

### `Session.Effort`

```luau
Effort: ReadValue<string?>
```

Since 2.0. Needs `read`.

### `Session.State`

```luau
State: ReadValue<SessionState>
```

Since 2.0. Needs `read`.

### `Session.Action`

```luau
Action: ReadValue<string?>
```

The current tool action ("Run cargo test"), while busy.

Since 2.0. Needs `read`.

### `Session.Asks`

```luau
Asks: ReadValue<string?>
```

Summary of the oldest pending approval or question, while waiting.

Since 2.0. Needs `read`.

### `Session.SinceMs`

```luau
SinceMs: ReadValue<number>
```

When it became busy, waiting or idle (Unix ms).

Since 2.0. Needs `read`.

### `Session.Context`

```luau
Context: ReadValue<ContextUse>
```

Since 2.0. Needs `read`.

### `Session.CostUsd`

```luau
CostUsd: ReadValue<number>
```

Since 2.0. Needs `read`.

### `Session.Todos`

```luau
Todos: ReadValue<{Todo}>
```

Since 2.0. Needs `read`.

### `Session.Windows`

```luau
Windows: ReadValue<number>
```

How many windows show it.

Since 2.0. Needs `read`.

### `Session.Limits`

```luau
Limits: ReadValue<UsageLimits?>
```

Since 2.0. Needs `read`.

### `Session.Goal`

```luau
Goal: ReadValue<SessionGoal?>
```

The goal, once one was set; nil before. It stays after it is met or cleared, with that State.

Since 2.0. Needs `read`.

### `Session.Queued`

```luau
Queued: ReadValue<{string}>
```

Messages waiting to be sent after the turn (the persistent queue).

Since 2.0. Needs `read`.

### `Session:Send`

```luau
function Send(self, text: string): ()
```

Send a message: now if idle, else queued.

Since 2.0. Needs `drive`.

### `Session:Steer`

```luau
function Steer(self, text: string): ()
```

Write into the running turn instead of queueing, where the backend's caps allow (Backends caps.steer); else queues.

Since 2.0. Needs `drive`.

### `Session:Interrupt`

```luau
function Interrupt(self): ()
```

Stop the running turn; a turn not ended 5 s later is force-stopped. The queue pauses.

Since 2.0. Needs `drive`.

### `Session:SetModel`

```luau
function SetModel(self, model: string): ()
```

Since 2.0. Needs `drive`.

### `Session:SetMode`

```luau
function SetMode(self, mode: string): ()
```

"bypassPermissions" needs scope bypass; other modes scope drive.

Since 2.0. Needs `drive`, `bypass if mode is "bypassPermissions"`.

### `Session:SetEffort`

```luau
function SetEffort(self, effort: string): ()
```

Since 2.0. Needs `drive`.

### `Session:Swap`

```luau
function Swap(self, backend: string): Future<boolean>
```

Change the thread's coding agent, in place: the thread keeps its id, history, title, folder and cost, and backend (an id from Backends.All) gets the conversation, trimmed if it is long, with the user's next message. Its model and effort are those of a new thread. H7 says in the thread what was handed over. Only "claude" and "codex" can take over a thread. The Future is true once done, which can take a few seconds (the old agent finishes writing its chat). It fails with h7/unavailable, saying why, and nothing changed: while a turn runs, an approval is open, a message is queued or a subagent works, and for a backend that is off, the thread's own, or cannot start in the folder.

Since 2.1. Needs `swap`.

## Sessions

### `Sessions.All`

```luau
All: ReadValue<{Session}>
```

Every thread the server holds, dormant ones included.

Since 2.0. Needs `read`.

### `Sessions:Get`

```luau
function Get(self, id: string): Session?
```

Since 2.0. Needs `read`.

### `Sessions:ByChat`

```luau
function ByChat(self, chatId: string): Session?
```

The thread whose chat id (or earlier alias) is chatId.

Since 2.0. Needs `read`.

### `Sessions.Opened`

```luau
Opened: Signal<Session>
```

A signal. Since 2.0. Needs `read`.

### `Sessions.Closed`

```luau
Closed: Signal<Session>
```

A signal. Since 2.0. Needs `read`.

### `Sessions.UserSent`

```luau
UserSent: Signal<Session, UserMessage>
```

You (or a plugin) sent a message.

A signal. Since 2.0. Needs `read`.

### `Sessions.TurnStarted`

```luau
TurnStarted: Signal<Session>
```

A signal. Since 2.0. Needs `read`.

### `Sessions.TurnEnded`

```luau
TurnEnded: Signal<Session, TurnResult>
```

A signal. Since 2.0. Needs `read`.

### `Sessions.ToolCalled`

```luau
ToolCalled: Signal<Session, ToolCall>
```

A signal. Since 2.0. Needs `read`.

### `Sessions.ToolFinished`

```luau
ToolFinished: Signal<Session, ToolCall, ToolResult>
```

A signal. Since 2.0. Needs `read`.

### `Sessions.TextFinished`

```luau
TextFinished: Signal<Session, TextBlock>
```

An assistant text block finished.

A signal. Since 2.0. Needs `read`.

### `Sessions.ThinkingFinished`

```luau
ThinkingFinished: Signal<Session, ThinkingBlock>
```

A signal. Since 2.0. Needs `read`.

### `Sessions.Notice`

```luau
Notice: Signal<Session, SessionNotice>
```

A signal. Since 2.0. Needs `read`.

### `Sessions.Ended`

```luau
Ended: Signal<Session, string>
```

The backend process ended outside a close (a crash, a stop).

A signal. Since 2.0. Needs `read`.

## Types

### `SessionState`

```luau
export type SessionState = "idle" | "busy" | "waiting" | "dormant" | "ended"
```

Since 2.0.

### `ContextUse`

```luau
export type ContextUse = {
	--- Tokens in the context window now.
	Used: number,
	--- The window's size, or 0 when unknown (a reopened chat).
	Window: number,
}
```

Since 2.0.

### `Todo`

```luau
export type Todo = {
	Content: string,
	Status: "pending" | "in_progress" | "completed",
	ActiveForm: string?,
}
```

One TodoWrite entry.

Since 2.0.

### `UsageLimits`

```luau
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
```

Plan usage limits the backend reported (Claude's rate_limit_event).

Since 2.0.

### `SessionGoal`

```luau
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
```

The thread's goal (Claude Code's `/goal`), from its last goal event.

Since 2.0.

### `ToolKind`

```luau
export type ToolKind = "run" | "look" | "edit" | "create" | "web" | "agent" | "plan" | "mcp" | "other"
```

A tool call, described the same way for every backend (the canonical ToolView from h7-backend; no plugin parses Claude's tool names).

Since 2.0.

### `ToolCall`

```luau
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
```

Since 2.0.

### `ToolResult`

```luau
export type ToolResult = {
	--- A short summary ("6 lines", "+2 -1", "exit 1").
	Summary: string,
	--- The first 4 KiB of the output.
	Output: string,
	IsError: boolean,
	DurationMs: number?,
}
```

Since 2.0.

### `TurnResult`

```luau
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
```

Since 2.0.

### `TextBlock`

```luau
export type TextBlock = { Id: string, Text: string, AtMs: number }
```

Since 2.0.

### `ThinkingBlock`

```luau
export type ThinkingBlock = {
	Id: string,
	--- Empty for redacted thinking.
	Text: string,
	DurationMs: number?,
}
```

Since 2.0.

### `UserMessage`

```luau
export type UserMessage = {
	Text: string,
	--- Images and context chips sent with it.
	Attachments: number,
	--- "user", or the plugin that sent it with Session:Send.
	From: string,
}
```

Since 2.0.

### `SessionNotice`

```luau
export type SessionNotice = { Level: Level, Text: string }
```

Since 2.0.

### `BackgroundInfo`

```luau
export type BackgroundInfo = { By: string, Name: string, StartedAtMs: number }
```

A thread started by Agents:Start.

Since 2.0.
