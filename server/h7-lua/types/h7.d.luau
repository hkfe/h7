-- H7 plugin definitions for luau-lsp. The server installs this file in <home>/types.

--- Severity of a notice in the chat.
--- @since 1.0
export type Level = "info" | "warn" | "error"

--- One entry in a TodoWrite list.
--- @since 1.0
export type Todo = {
  --- The task to do.
  --- @since 1.0
  content: string,
  --- Usually pending, in_progress or completed.
  --- @since 1.0
  status: string,
  --- Wording to show while the task is in progress.
  --- @since 1.0
  active_form: string?,
}

--- A subagent started by a Task or Agent tool call.
--- @since 1.0
export type Agent = {
  --- The tool call that started the agent.
  --- @since 1.0
  id: string,
  --- Agent number in this session, starting at one.
  --- @since 1.0
  n: number,
  --- Task description, falling back to the agent type.
  --- @since 1.0
  name: string,
  --- Agent type, or an empty string when unknown.
  --- @since 1.0
  kind: string,
  --- A waiting agent needs an approval or a question answered.
  --- @since 1.0
  state: "running" | "waiting" | "done" | "failed",
  --- A short description of the latest tool call.
  --- @since 1.0
  action: string?,
  --- Start time in Unix milliseconds.
  --- @since 1.0
  started_at: number,
  --- End time in Unix milliseconds, once finished.
  --- @since 1.0
  ended_at: number?,
  --- Number of tool calls so far.
  --- @since 1.0
  tools: number,
  --- Number of output tokens so far.
  --- @since 1.0
  tokens: number,
  --- The agent's latest todo list.
  --- @since 1.0
  todos: {Todo},
  --- First line of the result, once available.
  --- @since 1.0
  result: string?,
  --- Main task in progress when the agent started.
  --- @since 1.0
  todo: string?,
}

--- One choice in a question from Claude.
--- @since 1.0
export type QuestionOption = {
  --- Answer text.
  --- @since 1.0
  label: string,
  --- Explanation shown with the answer.
  --- @since 1.0
  description: string,
}

--- One question in an AskUserQuestion call.
--- @since 1.0
export type Question = {
  --- The prompt shown to the user.
  --- @since 1.0
  question: string,
  --- Short heading for the prompt.
  --- @since 1.0
  header: string,
  --- Whether the user may choose several answers.
  --- @since 1.0
  multi_select: boolean,
  --- Suggested answers in display order.
  --- @since 1.0
  options: {QuestionOption},
}

--- H7 opened a session before its first message.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type OpenedEvent = {
  --- Event name received by opened and wildcard handlers.
  --- @since 1.0
  kind: "opened",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Session working directory.
  --- @since 1.0
  cwd: string,
}

--- The opened event under its new name.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type SessionOpenedEvent = {
  --- Event name received by session_opened handlers.
  --- @since 1.0
  kind: "session_opened",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Session working directory.
  --- @since 1.0
  cwd: string,
}

--- A window started showing this session.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type AttachedEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "attached",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Session working directory.
  --- @since 1.0
  cwd: string,
}

--- A window closed or switched away from this session.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type DetachedEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "detached",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Session working directory.
  --- @since 1.0
  cwd: string,
}

--- An idle session stopped its CLI process and stays in h7.sessions().
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type DormantEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "dormant",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Session working directory.
  --- @since 1.0
  cwd: string,
}

--- A dormant session read its chat again.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type WokeEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "woke",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Session working directory.
  --- @since 1.0
  cwd: string,
}

--- The thread's agent is near its plan's usage limit; its requests still go
--- through. Also when the plan is used up and the user pays for more.
--- A thread gets it once for each window of a limit, however often the agent
--- repeats it, and again when the window starts anew and fills up; not once
--- that window's limit_reached was sent. Each thread on the agent gets its
--- own. After a server restart, or when a closed thread is opened again, it
--- can come once more.
--- It can come in the middle of a turn, and with Codex before started: wait
--- for turn_ended before changing the thread's agent.
--- This event table is read-only, including all nested tables.
--- @since 1.1
export type LimitWarningEvent = {
  --- Event name for h7.on.
  kind: "limit_warning",
  --- When H7 passed the event on: Unix time in milliseconds.
  at_ms: number?,
  --- H7 session id.
  session_id: string,
  --- Session working directory.
  cwd: string,
  --- The coding agent whose limit it is, the one the thread is on: an id
  --- from h7.backends().
  backend: string,
  --- How much of the window is used, in percent: from 0 to 100, or a
  --- little more. Nil if the agent did not say.
  used_percent: number?,
  --- When the window starts anew: Unix time in milliseconds. Nil if the
  --- agent did not say. Never in the past.
  resets_at_ms: number?,
  --- Which limit: "five_hour", "seven_day", "<n>_minutes" or another name
  --- from the agent, such as "seven_day_opus". Nil if it did not say.
  window: string?,
}

--- The thread's agent refuses requests: its plan's usage limit is reached.
--- A thread gets it once for each window of a limit, also if limit_warning
--- came before, and however many messages are refused. Without a
--- resets_at_ms, the limit counts as a new one once the agent has answered a
--- turn again, or after five hours.
--- It comes before the turn_ended (with is_error) of the turn it cut off. If
--- the user has the agent wait for the reset, that can be much later.
--- This event table is read-only, including all nested tables.
--- @since 1.1
export type LimitReachedEvent = {
  --- Event name for h7.on.
  kind: "limit_reached",
  --- When H7 passed the event on: Unix time in milliseconds.
  at_ms: number?,
  --- H7 session id.
  session_id: string,
  --- Session working directory.
  cwd: string,
  --- The coding agent whose limit it is, the one the thread is on: an id
  --- from h7.backends().
  backend: string,
  --- How much of the window is used, in percent: from 0 to 100, or a
  --- little more. Nil if the agent did not say.
  used_percent: number?,
  --- When the window starts anew: Unix time in milliseconds. Nil if the
  --- agent did not say. Never in the past.
  resets_at_ms: number?,
  --- Which limit: "five_hour", "seven_day", "<n>_minutes" or another name
  --- from the agent, such as "seven_day_opus". Nil if it did not say.
  window: string?,
}

--- H7 closed the session and removed it from h7.sessions().
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ClosedEvent = {
  --- Event name received by closed and wildcard handlers.
  --- @since 1.0
  kind: "closed",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Session working directory.
  --- @since 1.0
  cwd: string,
}

--- The closed event under its new name.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type SessionClosedEvent = {
  --- Event name received by session_closed handlers.
  --- @since 1.0
  kind: "session_closed",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Session working directory.
  --- @since 1.0
  cwd: string,
}

--- The CLI started or switched to a chat.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type StartedEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "started",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- Claude's chat id. This event keeps the id reported by the CLI.
  --- @since 1.0
  session_id: string,
  --- Active model.
  --- @since 1.0
  model: string,
  --- Working directory reported by the CLI.
  --- @since 1.0
  cwd: string,
  --- Available tool names.
  --- @since 1.0
  tools: {string},
  --- Names of MCP servers.
  --- @since 1.0
  mcp_servers: {string},
  --- Slash commands reported by the CLI.
  --- @since 1.0
  slash_commands: {string},
}

--- The user sent a message.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type UserEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "user",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- User message.
  --- @since 1.0
  text: string,
}

--- A fragment of streaming assistant text. Subscribe explicitly to receive it.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type TextDeltaEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "text_delta",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- New text since the last fragment.
  --- @since 1.0
  text: string,
}

--- A fragment of streaming thought. Subscribe explicitly to receive it.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ThinkingDeltaEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "thinking_delta",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- New text, often empty when the CLI only signals activity.
  --- @since 1.0
  text: string,
}

--- The assistant finished a text block.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type TextEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "text",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- The complete block.
  --- @since 1.0
  text: string,
}

--- The assistant finished a thinking block.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ThinkingEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "thinking",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Block id for ctx.label.
  --- @since 1.0
  id: string,
  --- The complete block, empty if redacted.
  --- @since 1.0
  text: string,
  --- Time spent thinking in milliseconds, if H7 saw the block start.
  --- @since 1.0
  duration_ms: number?,
}

--- Running total of output tokens during a turn.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type UsageEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "usage",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Tokens generated so far.
  --- @since 1.0
  output_tokens: number,
}

--- A tool started.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ToolCallEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "tool_call",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Call id shared with tool_output and tool_result.
  --- @since 1.0
  id: string,
  --- Name of the tool.
  --- @since 1.0
  name: string,
  --- Tool-specific JSON input.
  --- @since 1.0
  input: unknown,
}

--- A running tool reported progress.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ToolOutputEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "tool_output",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Tool call id.
  --- @since 1.0
  id: string,
  --- Output from the running tool.
  --- @since 1.0
  text: string,
}

--- A tool returned a result.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ToolResultEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "tool_result",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Tool call id.
  --- @since 1.0
  id: string,
  --- Result text.
  --- @since 1.0
  output: string,
  --- Whether the call failed.
  --- @since 1.0
  is_error: boolean,
}

--- Claude needs permission to use a tool.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ApprovalNeededEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "approval_needed",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Id of the pending approval.
  --- @since 1.0
  request_id: string,
  --- Name of the tool.
  --- @since 1.0
  tool: string,
  --- Tool-specific JSON input.
  --- @since 1.0
  input: unknown,
  --- Rule the user can allow for the rest of the session, if offered.
  --- @since 1.0
  always: string?,
  --- Where that rule may be kept: "session", "folder", "global".
  --- @since 1.0
  always_scopes: {string}?,
  --- Id of the subagent asking for approval, if any.
  --- @since 1.0
  agent_id: string?,
  --- Tool call id when supplied by the CLI.
  --- @since 1.0
  tool_use_id: string?,
  --- True if H7 shortened the input for display.
  --- @since 1.0
  cut: boolean?,
}

--- Claude asked the user one or more questions.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type QuestionEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "question",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Id of the pending request.
  --- @since 1.0
  request_id: string,
  --- Questions in display order.
  --- @since 1.0
  questions: {Question},
  --- Id of the subagent asking, if any.
  --- @since 1.0
  agent_id: string?,
  --- Tool call id when supplied by the CLI.
  --- @since 1.0
  tool_use_id: string?,
  --- True if H7 shortened the questions for display.
  --- @since 1.0
  cut: boolean?,
}

--- Claude withdrew an approval request or question.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ApprovalCancelledEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "approval_cancelled",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Id of the withdrawn request.
  --- @since 1.0
  request_id: string,
}

--- A window answered an approval request or question.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ApprovalResolvedEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "approval_resolved",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Id of the answered request.
  --- @since 1.0
  request_id: string,
}

--- A turn finished, including a turn that ended early.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type TurnEndedEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "turn_ended",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Raw usage data from the CLI.
  --- @since 1.0
  usage: unknown,
  --- Reported cost in US dollars.
  --- @since 1.0
  cost_usd: number,
  --- Duration in milliseconds.
  --- @since 1.0
  duration_ms: number,
  --- Tokens in context at the end of the turn.
  --- @since 1.0
  context_used: number,
  --- Context window in tokens, zero if unknown.
  --- @since 1.0
  context_window: number,
  --- True if the turn failed (a notice says why).
  --- @since 1.0
  is_error: boolean?,
  --- What this turn cost: cost_usd less the chat's highest total before it
  --- (never below zero).
  --- @since 1.0
  cost_delta_usd: number?,
  --- The model the turn ran on, when known.
  --- @since 1.0
  model: string?,
  --- Claude's chat id, when known.
  --- @since 1.0
  chat_id: string?,
  --- The thread's turns so far, this one included, since H7 started.
  --- @since 1.0
  turn: number?,
  --- A unique id for this turn: "<session_id>:<epoch>:<turn>".
  --- @since 1.0
  id: string?,
}

--- The session's status changed or H7 reopened its chat.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type StatusEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "status",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Active model, when known.
  --- @since 1.0
  model: string?,
  --- Current permission mode.
  --- @since 1.0
  mode: string,
  --- Configured effort level, when set.
  --- @since 1.0
  effort: string?,
  --- Whether a turn is running.
  --- @since 1.0
  busy: boolean,
}

--- The CLI exited. The next message can restart it.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type EndedEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "ended",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Why the process ended.
  --- @since 1.0
  reason: string,
}

--- A notice about the session.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type NoticeEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "notice",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Message to display.
  --- @since 1.0
  text: string,
  --- Message severity.
  --- @since 1.0
  level: Level,
}

--- A subagent's state changed.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type AgentEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "agent",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- New subagent state.
  --- @since 1.0
  agent: Agent,
}

--- A subagent's own event. The outer event carries the session id.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type NestedEvent =
  { kind: "text", text: string }
  | { kind: "thinking", id: string, text: string }
  | { kind: "tool_call", id: string, name: string, input: unknown }
  | { kind: "tool_output", id: string, text: string }
  | { kind: "tool_result", id: string, output: string, is_error: boolean }
  | { kind: "notice", text: string, level: Level }

--- One event from a subagent's stream. Subscribe explicitly to receive it.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type AgentStreamEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "agent_event",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Tool call that started this agent.
  --- @since 1.0
  agent_id: string,
  --- Zero-based index in this agent's stream.
  --- @since 1.0
  index: number,
  --- Event from the subagent.
  --- @since 1.0
  event: NestedEvent,
}

--- The main agent updated its todo list.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type TodosEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "todos",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- Latest list, possibly empty.
  --- @since 1.0
  todos: {Todo},
}

--- The chat's goal (Claude Code's /goal) changed.
--- This event table is read-only, including all nested tables.
--- @since 1.1
export type GoalEvent = {
  --- Event name for h7.on.
  --- @since 1.1
  kind: "goal",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.1
  at_ms: number?,
  --- H7 session id.
  --- @since 1.1
  session_id: string,
  --- What Claude works toward, as the user wrote it.
  --- @since 1.1
  condition: string,
  --- "set": Claude works toward it. "unmet": a check at the end of a turn found it not met yet, and Claude goes on. "met": a turn ended with it met, and it is off now. "cleared": the user cleared it.
  --- @since 1.1
  state: "set" | "unmet" | "met" | "cleared",
  --- Why a check found it unmet.
  --- @since 1.1
  reason: string?,
}

--- A background turn or process ended. The launching runtime receives this event.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type BackgroundEndedEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "background_ended",
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number?,
  --- H7 id of the background session.
  --- @since 1.0
  session_id: string,
  --- Folder the plugin launched it from.
  --- @since 1.0
  cwd: string,
  --- Name of the background session.
  --- @since 1.0
  name: string,
  --- Plugin that started it.
  --- @since 1.0
  by: string,
  --- Start time in Unix milliseconds.
  --- @since 1.0
  started_at: number,
  --- Number of tool calls so far.
  --- @since 1.0
  tools: number,
  --- A turn finished, the process exited, or H7 removed an idle session with no chat.
  --- @since 1.0
  reason: "turn_ended" | "ended" | "dropped",
  --- Reported cost in US dollars for turn_ended.
  --- @since 1.0
  cost_usd: number?,
  --- Turn duration in milliseconds for turn_ended.
  --- @since 1.0
  duration_ms: number?,
  --- Raw usage data for turn_ended.
  --- @since 1.0
  usage: unknown?,
  --- Explanation for ended or dropped.
  --- @since 1.0
  text: string?,
}

--- Where a client runs.
--- @since 1.0
export type Platform = {
  --- "windows", "linux", "macos" or "browser".
  --- @since 1.0
  os: string,
  --- "x86_64", "aarch64", or empty.
  --- @since 1.0
  arch: string,
  --- The client's runtime, such as "bun 1.3.4" or "rust".
  --- @since 1.0
  runtime: string?,
  --- The terminal, such as "windows-terminal" or TERM.
  --- @since 1.0
  terminal: string?,
}

--- A connected client, as h7.clients() lists it.
--- @since 1.0
export type H7Client = {
  --- Connection id, the same number as ctx.window.
  --- @since 1.0
  conn: number,
  --- "tui", "web", "desktop", "mobile", "qa", "debug", "cli" or "other".
  --- @since 1.0
  kind: string,
  --- The client program's name.
  --- @since 1.0
  name: string,
  --- The client program's version.
  --- @since 1.0
  version: string,
  --- A name for this instance, if it gave one.
  --- @since 1.0
  label: string?,
  --- Where it runs.
  --- @since 1.0
  platform: Platform,
  --- Capabilities H7 granted it.
  --- @since 1.0
  caps: {string},
  --- Id the client keeps across reconnects.
  --- @since 1.0
  instance: string,
  --- Protocol negotiated at hello.
  --- @since 1.0
  protocol: number,
  --- H7 session id of the thread it shows, if any.
  --- @since 1.0
  session: string?,
  --- Whether plugins treat it as a window (not debug or cli).
  --- @since 1.0
  window: boolean,
  --- When it said hello, in Unix milliseconds.
  --- @since 1.0
  since: number,
}

--- A window client said hello. Global plugins only.
--- @since 1.0
export type ClientJoinedEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "client_joined",
  --- The client.
  --- @since 1.0
  client: H7Client,
}

--- A window client disconnected. Global plugins only.
--- @since 1.0
export type ClientLeftEvent = {
  --- Event name for h7.on.
  --- @since 1.0
  kind: "client_left",
  --- The client, with the thread it showed when it left.
  --- @since 1.0
  client: H7Client,
}

--- A hook Claude ran, with [hooks] enabled = true in config.toml (off by
--- default). H7 has already answered Claude with no change, so a handler
--- only watches. Only handlers that name the kind get it, not "*".
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type ClaudeHook = {
  --- "claude." and the hook's name in snake case: "claude.pre_tool_use".
  --- @since 1.0
  kind: string,
  --- When H7 passed the event on: Unix time in milliseconds.
  --- @since 1.0
  at_ms: number,
  --- H7 session id.
  --- @since 1.0
  session_id: string,
  --- The thread's folder.
  --- @since 1.0
  cwd: string,
  --- What Claude passed the hook, as is (hook_event_name, tool_name,
  --- tool_input, prompt, ...). Claude's hook input is not a stable
  --- contract: check fields before use.
  --- @since 1.0
  input: unknown,
  --- The tool call it is about, for tool hooks.
  --- @since 1.0
  tool_use_id: string?,
}

--- Events sent to "*" handlers. Check kind to narrow the fields.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type WildcardEvent =
  OpenedEvent | AttachedEvent | DetachedEvent | DormantEvent | WokeEvent | ClosedEvent
  | StartedEvent | UserEvent | TextEvent | ThinkingEvent
  | UsageEvent | ToolCallEvent | ToolOutputEvent | ToolResultEvent
  | ApprovalNeededEvent | QuestionEvent | ApprovalCancelledEvent | ApprovalResolvedEvent
  | TurnEndedEvent | StatusEvent | EndedEvent | NoticeEvent
  | AgentEvent | TodosEvent | GoalEvent | BackgroundEndedEvent

--- All payloads, including explicit subscriptions and the two lifecycle aliases.
--- This event table is read-only, including all nested tables.
--- @since 1.0
export type H7Event = WildcardEvent | TextDeltaEvent | ThinkingDeltaEvent | AgentStreamEvent
  | SessionOpenedEvent | SessionClosedEvent | ClientJoinedEvent | ClientLeftEvent

--- A timer belongs to the plugin until it fires, is cancelled or the plugin unloads.
--- @since 1.0
export type Timer = {
  --- Stop future calls. Safe to call again after the timer stops.
  --- @since 1.0
  cancel: (self: Timer) -> (),
}

--- Permission modes accepted by session:set_mode and h7.agents.start.
--- @since 1.0
export type PermissionMode = "default" | "acceptEdits" | "plan" | "auto" | "bypassPermissions"

--- How hard Claude thinks. Use "default" to let the CLI decide.
--- @since 1.0
export type Effort = "default" | "low" | "medium" | "high" | "xhigh" | "max"

--- A model the thread's agent offers (session:catalog()).
--- @since 1.1
export type CatalogModel = {
  --- What session:set_model takes.
  --- @since 1.1
  id: string,
  --- The name to show.
  --- @since 1.1
  name: string,
  --- What it is for.
  --- @since 1.1
  description: string,
  --- The efforts it takes (session:set_effort); empty if none or unknown.
  --- @since 1.1
  efforts: {string},
  --- The effort it uses when none is set, if known.
  --- @since 1.1
  default_effort: string?,
  --- Whether it reads images.
  --- @since 1.1
  images: boolean,
  --- Taken by its id only: leave it out of lists.
  --- @since 1.1
  hidden: boolean,
}

--- A permission mode the thread's agent offers (session:catalog()).
--- @since 1.1
export type CatalogMode = {
  --- What session:set_mode takes.
  --- @since 1.1
  id: string,
  --- The name to show.
  --- @since 1.1
  name: string,
  --- What it does.
  --- @since 1.1
  description: string,
  --- Which of H7's modes it is, if any.
  --- @since 1.1
  h7: PermissionMode?,
  --- It runs without asking, like bypassPermissions.
  --- @since 1.1
  bypass: boolean,
}

--- What the thread's agent offers, for a picker: from session:catalog().
--- @since 1.1
export type Catalog = {
  --- The agent the thread runs on: "claude", "codex", ...
  --- @since 1.1
  backend: string,
  --- Its models; empty when it lists none (any name may still work).
  --- @since 1.1
  models: {CatalogModel},
  --- Its permission modes.
  --- @since 1.1
  modes: {CatalogMode},
  --- The model it uses when none is set, if known.
  --- @since 1.1
  default_model: string?,
}

--- The session's current state, including context and cost.
--- @since 1.0
export type SessionStatus = {
  --- Working directory.
  --- @since 1.0
  cwd: string,
  --- Claude's chat id once known. Use session:id() for H7's thread id.
  --- @since 1.0
  session_id: string?,
  --- The selected model, if known.
  --- @since 1.0
  model: string?,
  --- Current permission mode.
  --- @since 1.0
  mode: string,
  --- Effort set by H7, if any.
  --- @since 1.0
  effort: string?,
  --- Tokens used in the context window.
  --- @since 1.0
  context_tokens: number,
  --- Capacity of the context window in tokens.
  --- @since 1.0
  context_window: number,
  --- Reported cost in US dollars.
  --- @since 1.0
  cost_usd: number,
  --- Whether a turn is running.
  --- @since 1.0
  busy: boolean,
  --- The coding agent it runs on, an id from h7.backends().
  --- @since 1.1
  backend: string,
}

--- A session started in the background by a plugin.
--- @since 1.0
export type Background = {
  --- Plugin that started it.
  --- @since 1.0
  by: string,
  --- Name on the agents dashboard.
  --- @since 1.0
  name: string,
  --- Unix time in milliseconds.
  --- @since 1.0
  started_at: number,
  --- Current or most recent tool action.
  --- @since 1.0
  action: string?,
  --- Number of tool calls so far.
  --- @since 1.0
  tools: number,
  --- Whether the process ended. A new message can restart it.
  --- @since 1.0
  ended: boolean,
}

--- Fields shared by h7.sessions() and session:info().
--- @since 1.0
export type SessionSnapshot = {
  --- H7's thread id.
  --- @since 1.0
  session_id: string,
  --- Revision of this snapshot, increasing with each change.
  --- @since 1.0
  rev: number,
  --- Claude's id for the chat, once known.
  --- @since 1.0
  chat_id: string?,
  --- Earlier ids of the same chat.
  --- @since 1.0
  aliases: {string}?,
  --- Display title, empty before the first message if unnamed.
  --- @since 1.0
  title: string,
  --- Name given in H7.
  --- @since 1.0
  name: string?,
  --- Whether the chat is pinned.
  --- @since 1.0
  pinned: boolean,
  --- Working directory.
  --- @since 1.0
  cwd: string,
  --- The selected model, if known.
  --- @since 1.0
  model: string?,
  --- Current permission mode.
  --- @since 1.0
  mode: string,
  --- Effort set by H7, if any.
  --- @since 1.0
  effort: string?,
  --- Whether a turn is running.
  --- @since 1.0
  busy: boolean,
  --- Whether an approval or question needs an answer.
  --- @since 1.0
  waiting: boolean,
  --- Unix time in milliseconds when the session became busy, waiting or idle.
  --- @since 1.0
  since_ms: number?,
  --- Latest tool action during this turn.
  --- @since 1.0
  action: string?,
  --- Summary of the oldest pending approval or question.
  --- @since 1.0
  asks: string?,
  --- Number of windows showing this session.
  --- @since 1.0
  attached_clients: number,
  --- Present for a thread started by h7.agents.start.
  --- @since 1.0
  background: Background?,
  --- True while asleep. Absent when awake.
  --- @since 1.0
  dormant: boolean?,
}

--- An entry in h7.sessions().
--- @since 1.0
export type SessionInfo = SessionSnapshot & {
  --- Local numeric key when the session can be looked up.
  --- @since 1.0
  key: number?,
}

--- The snapshot returned by a successful session:info() call.
--- @since 1.0
export type SessionInfoWithKey = SessionSnapshot & {
  --- The same numeric key returned by session:key().
  --- @since 1.0
  key: number,
}

--- A stored transcript entry. History uses the core's "type" tag.
--- @since 1.0
export type HistoryEntry =
  { type: "user_message", text: string, at_ms: number? }
  | { type: "text", text: string, at_ms: number? }
  | { type: "tool_call", id: string, name: string, input: unknown, at_ms: number? }
  | { type: "tool_result", id: string, output: string, is_error: boolean, at_ms: number? }
  | { type: "compacted", pre_tokens: number, post_tokens: number, at_ms: number? }

--- A handle to a thread. Driving another thread requires the sessions permission.
--- @since 1.0
export type Session = {
  --- Send a message to the thread.
  --- @since 1.0
  send: (self: Session, text: string) -> (),
  --- Stop the running turn.
  --- @since 1.0
  interrupt: (self: Session) -> (),
  --- Request a model switch now or on the next launch.
  --- @since 1.0
  set_model: (self: Session, model: string) -> (),
  --- Change permission mode. Turning approvals off requires the bypass permission.
  --- @since 1.0
  set_mode: (self: Session, mode: PermissionMode) -> (),
  --- Set the effort for the next message and following turns.
  --- @since 1.0
  set_effort: (self: Session, effort: Effort) -> (),
  --- H7's thread id, or nil once closed.
  --- @since 1.0
  id: (self: Session) -> string?,
  --- The thread's entry in h7.sessions(), or nil once closed.
  --- @since 1.0
  info: (self: Session) -> SessionInfoWithKey?,
  --- Read the current state of the session.
  --- @since 1.0
  status: (self: Session) -> SessionStatus,
  --- What the thread's agent offers: its models, their efforts and its modes.
  --- @since 1.1
  catalog: (self: Session) -> Catalog,
  --- Read the stored transcript loaded when the chat was reopened.
  --- @since 1.0
  history: (self: Session) -> {HistoryEntry},
  --- The numeric session key, available before Claude assigns a chat id.
  --- @since 1.0
  key: (self: Session) -> number,
  --- List this session's subagents.
  --- @since 1.0
  agents: (self: Session) -> {Agent},
  --- Read the main agent's latest todo list.
  --- @since 1.0
  todos: (self: Session) -> {Todo},
  --- What this plugin keeps about the thread's chat ({} before it has one).
  --- @since 1.0
  meta: (self: Session) -> {[string]: any},
  --- Set or remove (nil) one key of it; with inherit, a fork gets it too.
  --- An error before the thread has a chat.
  --- @since 1.0
  set_meta: (self: Session, key: string, value: any, opts: MetaOptions?) -> (),
  --- Open a new thread with this thread's transcript; its first message
  --- starts a chat of its own. Another plugin's thread needs sessions.
  --- @since 1.0
  fork: (self: Session, opts: ForkOptions?) -> ForkResult,
  --- Open a new, empty thread on another coding agent in this thread's
  --- folder. Nothing of this thread's chat is carried over; it is left as
  --- it was. Its permission mode is copied unless approvals are off.
  --- Another plugin's thread needs sessions.
  --- @since 1.1
  new_thread: (self: Session, opts: NewThreadOptions) -> NewThreadResult,
  --- Change the coding agent under this thread, in place, between Claude
  --- Code and Codex. Check h7.api.has("session.swap") first: an older H7
  --- does not have it.
  ---
  --- The conversation goes to the new agent's provider with the user's next
  --- message (shortened if it is long; a notice in the thread says what was
  --- left out). So this requires the swap permission: at a plugin's first
  --- call H7 asks the user, once, and the call waits for the answer. After
  --- "Don't allow" every call ends with an error until H7 restarts. Never
  --- for a folder's plugins.
  ---
  --- Kept: the thread's id, windows, title, pin, transcript, folder and cost,
  --- and the permission mode if it is default, acceptEdits or plan. Reset:
  --- any other mode becomes default; the model and effort become the new
  --- agent's own; "don't ask again" answers for the session are forgotten.
  --- The thread keeps its chat id until the new agent's first turn succeeds;
  --- title, pin and meta then move to the new chat. Swapping back resumes the
  --- agent's earlier chat and sends it only what it missed.
  ---
  --- Refused, with nothing changed: while a turn runs, an approval or a
  --- question is open, a message is queued or a subagent works; a fork before
  --- its first message; an agent that is unknown, turned off, already the
  --- thread's or not Claude Code or Codex; a folder that is not trusted; a
  --- conversation that cannot be read. The error says why.
  ---
  --- It takes up to several seconds (the old agent finishes writing its
  --- chat), so the answer comes later: to callback, or as a future without
  --- one. Other plugins go on meanwhile. Send to the thread only after the
  --- answer: a session:send before it can hold every plugin up until the swap
  --- is done. Cancelling the future does not stop the swap. A thread changes
  --- its agent once at a time. Another plugin's thread needs sessions.
  --- @since 1.1
  swap: ((self: Session, opts: SwapOptions, callback: (result: SwapResult, ctx: Context) -> ()) -> ()) & ((self: Session, opts: SwapOptions) -> Future<SwapResult>),
  --- Why swap would refuse `backend` for this thread whatever the thread is
  --- doing: it is unknown, turned off or not Claude Code or Codex, or it may
  --- not start in the thread's folder, which is not trusted. Nil if none of
  --- these. Nothing is started or changed, and no permission is needed.
  --- @since 1.1
  swap_refusal: (self: Session, backend: string) -> string?,
}

--- How set_meta keeps a key.
--- @since 1.0
export type MetaOptions = {
  --- A fork of the chat gets the key too.
  inherit: boolean?,
}

--- What session:fork makes.
--- @since 1.0
export type ForkOptions = {
  --- The new thread's name; "fork: <the thread's name>" if nil.
  name: string?,
  --- The message the fork ends at (needs a claude that can).
  at_entry: string?,
}

--- The new thread's id, or why there is none.
--- @since 1.0
export type ForkResult = {
  session_id: string?,
  error: string?,
}

--- What session:new_thread makes.
--- @since 1.1
export type NewThreadOptions = {
  --- The coding agent's id, as h7.backends() lists it.
  backend: string,
  --- The new thread's name, if any.
  name: string?,
}

--- The new thread's id, or why there is none (such as a backend that is
--- unknown or turned off).
--- @since 1.1
export type NewThreadResult = {
  session_id: string?,
  error: string?,
}

--- What session:swap changes.
--- @since 1.1
export type SwapOptions = {
  --- The coding agent's id, as h7.backends() lists it.
  backend: string,
}

--- The agent the thread is on now, or why it was not changed. A future gives
--- the reason as its error's message instead.
--- @since 1.1
export type SwapResult = {
  backend: string?,
  error: string?,
}

--- A coding agent a thread may run on, from config.toml's [backends].
--- @since 1.1
export type Backend = {
  --- "claude", "codex", "gemini", "opencode", or a config.toml name.
  id: string,
  --- The name to show.
  name: string,
  --- Whether a thread may run on it.
  enabled: boolean,
  --- Its driver is not proven against the real CLI yet.
  experimental: boolean,
  --- Why it is off, if it is.
  why: string?,
}

--- What h7.backend_usage found out.
--- @since 1.1
export type BackendUsage = {
  --- The agent asked about.
  backend: string,
  --- "ok": it can go on. "warning": it can, but a limit is near, or the
  --- user pays for more. "reached": it refuses requests; a limit a thread
  --- ran into stays reached until its reset time, or until the agent says
  --- outright or shows by answering that it is over. "unknown": see why.
  state: "ok" | "warning" | "reached" | "unknown",
  --- How much of the window is used, in percent: from 0 to 100, or a
  --- little more. Nil if not known; always for Claude Code in state "ok".
  used_percent: number?,
  --- When the window starts anew: Unix time in milliseconds, if known.
  resets_at_ms: number?,
  --- The limit with the least left, named as in LimitWarningEvent, if known.
  window: string?,
  --- Why the state is unknown, for a log or the user. Nil otherwise.
  why: string?,
  --- When this was so: Unix time in milliseconds. In the past if it is what
  --- the agent said in a thread.
  at_ms: number,
}

--- Metadata H7 keeps for a chat.
--- @since 1.0
export type Chat = {
  --- Name given in H7, if any.
  --- @since 1.0
  name: string?,
  --- Whether the chat is pinned.
  --- @since 1.0
  pinned: boolean,
  --- Plugin that supplied the name, if any.
  --- @since 1.0
  named_by: string?,
  --- What this plugin keeps about the chat (its own only, at most 4 KiB).
  --- @since 1.0
  meta: (self: Chat) -> {[string]: any},
  --- Set or remove (nil) one key of it; with inherit, a fork gets it too.
  --- @since 1.0
  set_meta: (self: Chat, key: string, value: any, opts: MetaOptions?) -> (),
}

--- Build and system information returned by h7.about().
--- @since 1.0
export type About = {
  --- H7 application version.
  --- @since 1.0
  version: string,
  --- Branch the server was built from.
  --- @since 1.0
  ref: string,
  --- Operating system.
  --- @since 1.0
  os: string,
  --- Processor architecture.
  --- @since 1.0
  arch: string,
  --- H7 home directory.
  --- @since 1.0
  home: string,
}

--- An animation the client runs on a span. Missing fields come from the preset, then the kind's defaults.
--- @since 1.0
export type Anim = {
  --- How the text or its colour changes.
  --- @since 1.0
  kind: ("spin" | "pulse" | "sweep" | "fade" | "tween")?,
  --- Name in the presets passed to h7.motion.
  --- @since 1.0
  preset: string?,
  --- Duration of one cycle in milliseconds, or one frame for a spinner.
  --- @since 1.0
  ms: number?,
  --- Name of an easing curve in h7.motion.
  --- @since 1.0
  ease: string?,
  --- Repeat the animation. Spin, pulse and sweep repeat by default.
  --- @since 1.0
  loop: boolean?,
  --- Milliseconds to wait before starting and between loops.
  --- @since 1.0
  delay_ms: number?,
  --- Starting colour as a palette name or #rrggbb.
  --- @since 1.0
  from: string?,
  --- Target colour as a palette name or #rrggbb.
  --- @since 1.0
  to: string?,
  --- Fraction of the way to the target colour for a pulse or sweep, from 0 to 1.
  --- @since 1.0
  strength: number?,
  --- Width of a sweep in cells.
  --- @since 1.0
  width: number?,
  --- Frames to cycle through for a spinner.
  --- @since 1.0
  frames: {string}?,
  --- Number a tween counts from to reach the number in the text.
  --- @since 1.0
  from_value: number?,
}

--- Timing and animation settings shared by plugins and the client.
--- @since 1.0
export type Motion = {
  --- Named durations in milliseconds.
  --- @since 1.0
  tokens: {[string]: number},
  --- Named cubic Bezier curves, each with four numbers {x1, y1, x2, y2}.
  --- @since 1.0
  easings: {[string]: {number}},
  --- Animations by name, including the client's spinner.
  --- @since 1.0
  presets: {[string]: Anim},
  --- Show a still frame for each animation.
  --- @since 1.0
  reduced: boolean?,
  --- Target frame rate in frames per second.
  --- @since 1.0
  fps: number?,
}

--- How the client blends from one view to the next.
--- @since 1.0
export type Transition = {
  --- Fade changed cells or switch each at its own moment.
  --- @since 1.0
  kind: "fade" | "dissolve",
  --- Duration in milliseconds.
  --- @since 1.0
  ms: number,
  --- Name of an easing curve in h7.motion.
  --- @since 1.0
  ease: string?,
  --- Apply only when the view first appears.
  --- @since 1.0
  first_only: boolean?,
}

--- How to display text. Colours are palette names or #rrggbb.
--- @since 1.0
export type Style = {
  --- Foreground colour.
  --- @since 1.0
  fg: string?,
  --- Background colour.
  --- @since 1.0
  bg: string?,
  --- Use bold text.
  --- @since 1.0
  bold: boolean?,
  --- Dim the text.
  --- @since 1.0
  dim: boolean?,
  --- Use italics.
  --- @since 1.0
  italic: boolean?,
  --- Underline the text.
  --- @since 1.0
  underline: boolean?,
  --- Replace the text with the spinner preset.
  --- @since 1.0
  spin: boolean?,
  --- Animate the span on the client's frame clock.
  --- @since 1.0
  anim: Anim?,
}

--- Plain text, a number, a boolean or a table with style fields beside the text or inside style.
--- @since 1.0
export type Span = string | number | boolean | (Style & {
  --- Text to draw, empty by default.
  --- @since 1.0
  text: string?,
}) | {
  --- Text to draw.
  --- @since 1.0
  text: string,
  --- Style for this span.
  --- @since 1.0
  style: Style,
}

--- A string, a number, a boolean or a sequence of spans.
--- @since 1.0
export type Line = string | number | boolean | {Span}

--- A choice in ctx.pick, given as a label or a table.
--- @since 1.0
export type PickOption = string | {
  --- Name of the choice.
  --- @since 1.0
  label: string,
  --- Extra detail about the choice.
  --- @since 1.0
  description: string?,
  --- Mark this choice and select it when the picker opens.
  --- @since 1.0
  current: boolean?,
}

--- Receives a view's key, including "close" when the window has closed the view.
--- @since 1.0
export type ViewKey = (key: string, ctx: Context) -> ()

--- Options for a full-window screen.
--- @since 1.0
export type ScreenOptions = {
  --- Show a subagent's transcript below the screen's lines.
  --- @since 1.0
  view: {
    --- Id of the subagent to show.
    --- @since 1.0
    agent_id: string,
  }?,
  --- Line at the foot of the screen.
  --- @since 1.0
  hint: Line?,
  --- Interval between "tick" keys in milliseconds. Use zero to disable ticks or at least 100 to enable them.
  --- @since 1.0
  tick_ms: number?,
  --- How to blend in the new lines.
  --- @since 1.0
  transition: Transition?,
  --- Handle keys while this screen is open.
  --- @since 1.0
  on_key: ViewKey?,
}

--- A box over the chat.
--- @since 1.0
export type Popup = {
  --- Title on the top edge.
  --- @since 1.0
  title: string?,
  --- Text on the right of the top edge.
  --- @since 1.0
  right: string?,
  --- Text on the bottom edge.
  --- @since 1.0
  footer: string?,
  --- Body of the popup.
  --- @since 1.0
  lines: {Line}?,
  --- Width in columns, including the border.
  --- @since 1.0
  width: number?,
  --- How to blend in the new lines.
  --- @since 1.0
  transition: Transition?,
}

--- A column of a list, sized by the client.
--- @since 1.0
export type ListColumn = {
  --- Key to look up in each row's cells.
  --- @since 1.0
  key: string,
  --- Alignment within the column.
  --- @since 1.0
  align: ("left" | "right")?,
  --- Show text or count time since each cell's timestamp.
  --- @since 1.0
  kind: ("text" | "ago")?,
  --- Minimum width in cells.
  --- @since 1.0
  min: number?,
  --- Maximum width in cells.
  --- @since 1.0
  max: number?,
  --- Share spare width with other flexible columns.
  --- @since 1.0
  flex: boolean?,
  --- Higher numbers drop first in narrow windows. Zero keeps the column.
  --- @since 1.0
  drop: number?,
}

--- A line of text, a time the client keeps up to date, or a bar.
--- @since 1.0
export type ListCell = Line | {
  --- Unix time in milliseconds to count from, or zero to show nothing.
  --- @since 1.0
  ago_ms: number,
} | ListBar

--- A bar across its cell, in fractions of the cell's width.
--- @since 1.0
export type ListBar = {
  --- Where it starts, 0 to 1 (default 0).
  --- @since 1.0
  start: number?,
  --- How much it fills, 0 to 1; the end stops at the cell's edge.
  --- @since 1.0
  len: number,
  --- Its colour is style.fg (accent if none).
  --- @since 1.0
  style: Style?,
}

--- A row in a list.
--- @since 1.0
export type ListRow = {
  --- Stable id used for selection and reported as ctx.row.
  --- @since 1.0
  id: string,
  --- Tree depth, starting at zero.
  --- @since 1.0
  depth: number?,
  --- Marker before the glyph.
  --- @since 1.0
  mark: Span?,
  --- Symbol or spinner for this row.
  --- @since 1.0
  glyph: Span?,
  --- Contents by column key.
  --- @since 1.0
  cells: {[string]: ListCell}?,
  --- Dim the row.
  --- @since 1.0
  dim: boolean?,
  --- Make this a heading that the selection skips.
  --- @since 1.0
  heading: boolean?,
}

--- A list the client lays out and navigates by row id.
--- @since 1.0
export type ListSpec = {
  --- Title of the list.
  --- @since 1.0
  title: string?,
  --- Use the whole window by default, or a box over the chat.
  --- @since 1.0
  placement: ("screen" | "popup")?,
  --- Columns in display order.
  --- @since 1.0
  columns: {ListColumn}?,
  --- Rows in display order.
  --- @since 1.0
  rows: {ListRow}?,
  --- Row id to select initially or when the selection disappears.
  --- @since 1.0
  selected: string?,
  --- Text on the right of a popup's top edge.
  --- @since 1.0
  right: string?,
  --- Pairs of key and label, such as { "enter", "open" }.
  --- @since 1.0
  keys: {{string}}?,
  --- Text to show when there are no rows.
  --- @since 1.0
  empty: string?,
  --- Popup width in columns, including the border.
  --- @since 1.0
  width: number?,
  --- How to blend in the new list.
  --- @since 1.0
  transition: Transition?,
}

--- A built-in client action. The open actions take the corresponding id as their argument.
--- @since 1.0
export type Action = "resume" | "help" | "quit" | "clear_screen" | "open_agent"
  | "open_session" | "open_chat" | "compose" | "toast"

--- Options for opening an agent's transcript.
--- @since 1.0
export type ActionOptions = {
  --- Switch to this session before opening the agent.
  --- @since 1.0
  session_id: string?,
  --- Key sent to scripts when Esc closes the transcript.
  --- @since 1.0
  back: string?,
}

--- Window dimensions sent with a key.
--- @since 1.0
export type Size = {
  --- Width in cells.
  --- @since 1.0
  columns: number,
  --- Height in lines.
  --- @since 1.0
  rows: number,
}

--- Placement of a plugin's status segment.
--- @since 1.0
export type StatusOptions = {
  --- Below the input by default, or at the right of the top line.
  --- @since 1.0
  slot: ("bottom" | "top")?,
}

--- The ctx passed to plugin callbacks. Call its functions with a dot.
--- @since 1.0
export type Context = {
  --- Session this callback concerns, absent for timers and on the home screen.
  --- @since 1.0
  session: Session?,
  --- Window dimensions for key callbacks.
  --- @since 1.0
  size: Size?,
  --- Window id for a key, a command or h7.window.
  --- @since 1.0
  window: number?,
  --- The client that window is, when known.
  --- @since 1.0
  client: H7Client?,
  --- Selected row id when a key comes from a list.
  --- @since 1.0
  row: string?,
  --- Show a line in the chat. The level defaults to "info".
  --- @since 1.0
  notify: (text: string, level: Level?) -> (),
  --- Show problem "<plugin>/<code>" from plugin.toml's [errors] and record it.
  --- @since 1.0
  problem: (code: string, vars: {[string]: any}?) -> H7Error,
  --- Set this script's status segment. Empty text removes it.
  --- @since 1.0
  status: (text: Line?, style: Style?, opts: StatusOptions?) -> (),
  --- Ask the user to choose. The callback gets a one-based index or nil on cancellation.
  --- @since 1.0
  pick: (title: string, options: {PickOption}, callback: (index: number?, ctx: Context) -> ()) -> (),
  --- Show a panel above the input. Omitted or empty lines remove it.
  --- @since 1.0
  panel: (key: string, title: string, lines: {Line}?) -> (),
  --- Run a client action, such as "compose" or "toast" with text as the argument.
  --- @since 1.0
  action: (name: Action, arg: string?, opts: ActionOptions?) -> (),
  --- Show or replace a list. The client handles selection and passes other keys to on_key.
  --- @since 1.0
  list: (key: string, spec: ListSpec, on_key: ViewKey?) -> (),
  --- Fill the window with lines, replacing any screen with this key.
  --- @since 1.0
  screen: (key: string, lines: {Line}, opts: ScreenOptions?) -> (),
  --- Show or replace a box over the chat.
  --- @since 1.0
  popup: (key: string, popup: Popup, on_key: ViewKey?) -> (),
  --- Close the screen, popup or list with this key.
  --- @since 1.0
  close: (key: string) -> (),
  --- Label a transcript item by id. Omitted or empty text removes the label.
  --- @since 1.0
  label: (target: string, text: string?, style: Style?) -> (),
}

--- Options for the working line while Claude thinks.
--- @since 1.0
export type WorkingOptions = {
  --- Milliseconds between words.
  --- @since 1.0
  every_ms: number?,
  --- Style applied to the words.
  --- @since 1.0
  style: Style?,
}

--- Options for a key binding.
--- @since 1.0
export type KeyOptions = {
  --- Quiet time in milliseconds before the "idle" key fires.
  --- @since 1.0
  after_ms: number?,
}

--- One model request, outside the chat.
--- @since 1.0
export type Completion = {
  --- Prompt sent to the model.
  --- @since 1.0
  prompt: string,
  --- Model name or alias, defaulting to "haiku".
  --- @since 1.0
  model: string?,
  --- Token limit, defaulting to 200.
  --- @since 1.0
  max_tokens: number?,
}

--- A model's answer or the reason the request failed.
--- @since 1.0
export type Answer = { text: string, error: nil } | { text: nil, error: string }

--- A button shown on a Discord activity.
--- @since 1.0
export type PresenceButton = {
  --- Text on the button.
  --- @since 1.0
  label: string,
  --- Link opened by the button.
  --- @since 1.0
  url: string,
}

--- Rich Presence activity shown on the user's Discord profile.
--- @since 1.0
export type Activity = {
  --- First line of the activity.
  --- @since 1.0
  details: string?,
  --- Second line of the activity.
  --- @since 1.0
  state: string?,
  --- Start time in Unix seconds.
  --- @since 1.0
  start: number?,
  --- Main image asset.
  --- @since 1.0
  large_image: string?,
  --- Tooltip for the main image.
  --- @since 1.0
  large_text: string?,
  --- Small image asset.
  --- @since 1.0
  small_image: string?,
  --- Tooltip for the small image.
  --- @since 1.0
  small_text: string?,
  --- Up to two links.
  --- @since 1.0
  buttons: {PresenceButton}?,
}

--- Status of the local Discord connection.
--- @since 1.0
export type PresenceStatus = {
  --- Short connection state.
  --- @since 1.0
  state: "unused" | "no_client_id" | "waiting" | "connected" | "refused" | "stopped",
  --- Description suitable for display.
  --- @since 1.0
  text: string,
}

--- An OS notification for h7.os.notify.
--- @since 1.0
export type OsNote = {
  --- First line, at most 120 characters are shown.
  --- @since 1.0
  title: string,
  --- Text under the title, at most 400 characters are shown.
  --- @since 1.0
  body: string?,
  --- Notes with the same tag are about the same thing, such as a thread. At most 64 bytes.
  --- @since 1.0
  tag: string?,
  --- How much the note asks for attention. Defaults to "normal".
  --- @since 1.0
  urgency: ("low" | "normal" | "critical")?,
}

--- A background session to start.
--- @since 1.0
export type AgentStart = {
  --- First message, which must contain some non-whitespace text.
  --- @since 1.0
  prompt: string,
  --- Working directory relative to the chat's folder, or an absolute path.
  --- @since 1.0
  cwd: string?,
  --- Dashboard name, defaulting to the plugin name.
  --- @since 1.0
  name: string?,
  --- Model to use for this session.
  --- @since 1.0
  model: string?,
  --- Permission mode. Turning approvals off also requires the bypass permission.
  --- @since 1.0
  mode: PermissionMode?,
}

--- The new thread's H7 id or the reason it could not start.
--- @since 1.0
export type AgentResult = { session_id: string, error: nil } | { session_id: nil, error: string }

--- Run a program directly with the supplied arguments.
--- @since 1.0
export type Run = {
  --- Bare program name from the plugin's --! run declaration.
  --- @since 1.0
  cmd: string,
  --- Arguments in order, passed without shell expansion.
  --- @since 1.0
  args: {string}?,
  --- Working directory, defaulting to the chat's folder.
  --- @since 1.0
  cwd: string?,
  --- Time limit in seconds, defaulting to 60 and capped at 600.
  --- @since 1.0
  timeout: number?,
  --- Text to send to standard input.
  --- @since 1.0
  input: string?,
}

--- Captured output, including for nonzero exits, or the reason the run failed.
--- @since 1.0
export type RunResult = {
  --- Exit code, absent if the program ended without one.
  --- @since 1.0
  code: number?,
  --- Up to 1 MiB of standard output.
  --- @since 1.0
  stdout: string,
  --- Up to 1 MiB of standard error.
  --- @since 1.0
  stderr: string,
  --- Absent when the program returned output.
  --- @since 1.0
  error: nil,
} | { error: string, code: nil, stdout: nil, stderr: nil }

--- A handler receives the read-only payload followed by the callback context.
--- @since 1.0
export type Handler<T> = (event: T, ctx: Context) -> ()

--- H7 supplies the sender and depth for events published with h7.emit.
--- @since 1.0
export type BusContext = Context & {
  from: {
    plugin: string,
    origin: "builtin" | "home" | "folder",
    folder: string?,
  },
  --- The first emit has depth 1. Each reply adds one.
  depth: number,
}

--- A handler for "<plugin>.<name>" receives the sender's JSON payload.
--- @since 1.0
export type BusHandler = (payload: any, ctx: BusContext) -> ()

--- A tool approval H7 is about to ask the user. The table is read-only.
--- @since 1.0
export type ApprovalRequest = {
  session_id: string,
  request_id: string,
  tool: string,
  input: any,
  cwd: string,
  mode: string?,
  agent_id: string?,
  eligible: {{label: string, scope: string}},
  offer: {label: string, scopes: {string}}?,
}

--- An approvals hook's answer. nil passes. A hook can only narrow:
--- "allow" counts as "pass". offer = false hides "don't ask again";
--- offer = {scopes = {...}} keeps only these scopes.
--- @since 1.0
export type ApprovalVerdict = {
  verdict: ("pass" | "ask" | "deny" | "allow")?,
  reason: string?,
  offer: (boolean | {scopes: {string}})?,
}

--- Work under way: h7.spawn, and h7.complete, h7.run and h7.agents.start
--- called without a callback, return one. Inside a task (any entry point,
--- or a spawned function), :await() waits for it and returns
--- (value, nil) or (nil, error). It is userdata, not a table.
--- @since 1.0
export type Future<T> = {
  await: (self: Future<T>) -> (T?, H7Error?),
  done: (self: Future<T>) -> boolean,
  cancel: (self: Future<T>) -> (),
  on_done: (self: Future<T>, callback: (value: T?, err: H7Error?) -> ()) -> (),
}

--- What h7.on returns: off() stops that handler; calling it again does nothing.
--- @since 1.0
export type Subscription = {
  off: (self: Subscription) -> (),
}

--- An error value from H7 or h7.error: `code` is `h7/<code>` or `<plugin>/<code>`.
--- tostring gives "<code>: <message>". The table is read-only.
--- @since 1.0
export type H7Error = {
  code: string,
  message: string,
  retry: boolean?,
  after_ms: number?,
  details: any?,
}

--- A secret setting's handle (h7.settings.<key>). It never holds the
--- value: tostring gives "<secret key>", and only h7.http accepts it, as a
--- header value, for the hosts its setting lists. format wraps the value:
--- h7.settings.token:format("Bearer {}").
--- @since 1.0
export type Secret = {
  format: (self: Secret, template: string) -> Secret,
}

--- Options of h7.http.get and h7.http.post. timeout_ms covers the whole
--- request, redirects included (default 30000, at most 60000); max_bytes
--- caps the body after decoding (default 8 MiB, at most 32 MiB).
--- @since 1.0
export type HttpOptions = {
  headers: {[string]: string | Secret}?,
  timeout_ms: number?,
  max_bytes: number?,
}

--- A request for h7.http.request. A table body is sent as JSON, with
--- Content-Type: application/json unless a header sets it.
--- @since 1.0
export type HttpRequest = {
  url: string,
  method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")?,
  headers: {[string]: string | Secret}?,
  body: (string | {[string]: any})?,
  timeout_ms: number?,
  max_bytes: number?,
}

--- A response. A 4xx or 5xx is a response too. Header names are
--- lowercase. :json() decodes the body: (value, nil) or (nil, error).
--- @since 1.0
export type HttpResponse = {
  status: number,
  headers: {[string]: string},
  body: string,
  url: string,
  json: (self: HttpResponse) -> (any, H7Error?),
}


--- Subscribe by kind. Literal names select the corresponding payload type.
--- Global handlers hear a folder plugin's bus events only with {from_folders = true}.
--- @since 1.0
export type On =
  ((kind: "opened", callback: Handler<OpenedEvent>) -> Subscription)
  & ((kind: "session_opened", callback: Handler<SessionOpenedEvent>) -> Subscription)
  & ((kind: "attached", callback: Handler<AttachedEvent>) -> Subscription)
  & ((kind: "detached", callback: Handler<DetachedEvent>) -> Subscription)
  & ((kind: "dormant", callback: Handler<DormantEvent>) -> Subscription)
  & ((kind: "woke", callback: Handler<WokeEvent>) -> Subscription)
  & ((kind: "limit_warning", callback: Handler<LimitWarningEvent>) -> Subscription)
  & ((kind: "limit_reached", callback: Handler<LimitReachedEvent>) -> Subscription)
  & ((kind: "closed", callback: Handler<ClosedEvent>) -> Subscription)
  & ((kind: "session_closed", callback: Handler<SessionClosedEvent>) -> Subscription)
  & ((kind: "client_joined", callback: Handler<ClientJoinedEvent>) -> Subscription)
  & ((kind: "client_left", callback: Handler<ClientLeftEvent>) -> Subscription)
  & ((kind: "started", callback: Handler<StartedEvent>) -> Subscription)
  & ((kind: "user", callback: Handler<UserEvent>) -> Subscription)
  & ((kind: "text_delta", callback: Handler<TextDeltaEvent>) -> Subscription)
  & ((kind: "thinking_delta", callback: Handler<ThinkingDeltaEvent>) -> Subscription)
  & ((kind: "text", callback: Handler<TextEvent>) -> Subscription)
  & ((kind: "thinking", callback: Handler<ThinkingEvent>) -> Subscription)
  & ((kind: "usage", callback: Handler<UsageEvent>) -> Subscription)
  & ((kind: "tool_call", callback: Handler<ToolCallEvent>) -> Subscription)
  & ((kind: "tool_output", callback: Handler<ToolOutputEvent>) -> Subscription)
  & ((kind: "tool_result", callback: Handler<ToolResultEvent>) -> Subscription)
  & ((kind: "approval_needed", callback: Handler<ApprovalNeededEvent>) -> Subscription)
  & ((kind: "question", callback: Handler<QuestionEvent>) -> Subscription)
  & ((kind: "approval_cancelled", callback: Handler<ApprovalCancelledEvent>) -> Subscription)
  & ((kind: "approval_resolved", callback: Handler<ApprovalResolvedEvent>) -> Subscription)
  & ((kind: "turn_ended", callback: Handler<TurnEndedEvent>) -> Subscription)
  & ((kind: "status", callback: Handler<StatusEvent>) -> Subscription)
  & ((kind: "ended", callback: Handler<EndedEvent>) -> Subscription)
  & ((kind: "notice", callback: Handler<NoticeEvent>) -> Subscription)
  & ((kind: "agent", callback: Handler<AgentEvent>) -> Subscription)
  & ((kind: "agent_event", callback: Handler<AgentStreamEvent>) -> Subscription)
  & ((kind: "todos", callback: Handler<TodosEvent>) -> Subscription)
  & ((kind: "goal", callback: Handler<GoalEvent>) -> Subscription)
  & ((kind: "background_ended", callback: Handler<BackgroundEndedEvent>) -> Subscription)
  & ((kind: "claude.pre_tool_use", callback: Handler<ClaudeHook>) -> Subscription)
  & ((kind: "claude.post_tool_use", callback: Handler<ClaudeHook>) -> Subscription)
  & ((kind: "claude.user_prompt_submit", callback: Handler<ClaudeHook>) -> Subscription)
  & ((kind: "claude.stop", callback: Handler<ClaudeHook>) -> Subscription)
  & ((kind: "claude.subagent_stop", callback: Handler<ClaudeHook>) -> Subscription)
  & ((kind: "claude.pre_compact", callback: Handler<ClaudeHook>) -> Subscription)
  & ((kind: "claude.session_start", callback: Handler<ClaudeHook>) -> Subscription)
  & ((kind: "claude.notification", callback: Handler<ClaudeHook>) -> Subscription)
  & ((kind: "*", callback: Handler<WildcardEvent>) -> Subscription)
  & ((kind: string, callback: BusHandler, opts: {from_folders: boolean?}?) -> Subscription)

--- H7's plugin API. Each plugin gets its own table.
--- @since 1.0
--- One line of a Claude chat, from h7.history.scan.
--- @since 1.0
export type HistoryItem = {
  chat_id: string,
  cwd: string?,
  entry_id: string?,
  at_ms: number?,
  --- "user", "assistant" or "tool" for a tool name.
  role: string,
  text: string,
}

--- What h7.history.usage counts from.
--- @since 1.0
export type UsageOptions = {
  --- Unix time in whole milliseconds, as h7.now_ms() gives.
  since_ms: number?,
}

--- What one model used on one UTC day (h7.history.usage).
--- @since 1.0
export type UsageRow = {
  --- YYYY-MM-DD.
  day: string,
  model: string,
  input_tokens: number,
  output_tokens: number,
  cache_creation_tokens: number,
  cache_read_tokens: number,
  --- Claude's replies counted.
  messages: number,
}

--- A batch of h7.history.scan: pass cursor to the next call. reset lists
--- chats to read again from the start, gone the chats deleted.
--- @since 1.0
export type HistoryBatch = {
  cursor: string?,
  done: boolean?,
  restarted: boolean?,
  reset: {string}?,
  gone: {string}?,
  items: {HistoryItem}?,
  error: string?,
}

--- A plugin as h7.plugins.list gives it.
--- @since 1.1
export type PluginInfo = {
  name: string,
  version: string?,
  description: string?,
  --- The plugin.toml schema, 1 or 2; nil without one.
  schema: number?,
  --- "loaded", "lazy" (loads on first use), "waiting", "failed",
  --- "blocked" (its manifest or dependencies refused it), "disabled"
  --- (plugins.disabled), "off" (after repeated errors) or "unreadable".
  state: string,
  --- Why it is not loaded, when H7 knows.
  why: string?,
  --- "builtin", "home" or "folder".
  origin: string,
  --- H7 ships it.
  default: boolean,
  lazy: boolean,
}

--- What one kind of entry point of a plugin cost (h7.plugins.stats).
--- @since 1.1
export type EntryCost = {
  count: number,
  total_ms: number,
  max_ms: number,
  p95_ms: number?,
}

--- A plugin's costs since H7 started (h7.plugins.stats).
--- @since 1.1
export type PluginCost = {
  load_ms: number?,
  overruns: number,
  errors: number,
  --- By kind: "event", "key", "call" (commands and callbacks), "timer",
  --- "approval".
  entries: {[string]: EntryCost},
}

--- One check of a plugin's health.
--- @since 1.1
export type HealthCheck = {
  --- nil when it passed; else "error", "warn" or "info".
  level: string?,
  text: string,
  code: string?,
}

--- A plugin in the registry (h7.plugins.registry).
--- @since 1.1
export type RegistryPlugin = {
  name: string,
  --- Its latest version.
  version: string,
  description: string,
  --- H7 ships it.
  default: boolean,
  requires: {string},
  min_h7: string?,
  --- The latest version's release notes.
  notes: string?,
  --- The version installed ("?" for one H7 did not install); nil when not.
  installed: string?,
  --- Its files differ from what was installed.
  edited: boolean?,
}

--- What h7.plugins.registry read.
--- @since 1.1
export type RegistryRead = {
  plugins: {RegistryPlugin}?,
  error: string?,
}

--- What h7.plugins.health found.
--- @since 1.1
export type HealthReport = {
  name: string,
  checks: {HealthCheck}?,
  error: string?,
}

--- An entry of H7's error catalog (h7.plugins.help).
--- @since 1.1
export type ErrorHelp = {
  --- "error", "warn" or "info".
  level: string,
  message: string,
  help: string,
}

--- Totals in the shared index after one batch, or an error.
--- @since 1.0
export type IndexProgress = {
  items: number,
  chats: number,
  --- True once the index has caught up with all complete chat lines.
  done: boolean,
  error: nil,
} | { error: string, items: nil, chats: nil, done: nil }

--- Options for h7.history.search.
--- @since 1.0
export type SearchOptions = {
  --- Maximum number of hits, an integer from 1 to 200 (default 50).
  limit: number?,
}

--- One matching message, text block or tool name.
--- @since 1.0
export type SearchHit = {
  chat_id: string,
  cwd: string?,
  entry_id: string?,
  --- Unix time in milliseconds, when known.
  at_ms: number?,
  role: "user" | "assistant" | "tool",
  --- Matched text appears in square brackets.
  snippet: string,
  --- Lower BM25 scores rank first.
  score: number,
}

--- The list of hits from h7.history.search, or an error.
--- @since 1.0
export type SearchHits = { [number]: SearchHit, error: nil } | { error: string }

--- Receives the results of h7.history.search.
--- @since 1.0
export type SearchCallback = (hits: SearchHits, ctx: Context) -> ()

--- Whether h7.history.purge removed the shared index.
--- @since 1.0
export type PurgeResult = { ok: true, error: nil } | { ok: nil, error: string }

declare h7: {
  --- Plugin API version and feature checks.
  --- This table is read-only.
  --- @since 1.0
  api: {
    --- Semantic version of the plugin API.
    --- @since 1.0
    version: string,
    --- Whether this build provides the named feature.
    --- @since 1.0
    has: (name: string) -> boolean,
  },
  --- Call once after the delay in milliseconds, with no session.
  --- @since 1.0
  after: (ms: number, callback: (ctx: Context) -> ()) -> Timer,
  --- Call repeatedly without a session, at intervals of at least 250 ms.
  --- @since 1.0
  every: (ms: number, callback: (ctx: Context) -> ()) -> Timer,
  --- Add a slash command. Supply its name without the slash.
  --- @since 1.0
  command: (name: string, description: string, callback: (args: string, ctx: Context) -> ()) -> (),
  --- Listen for an event. "*" skips text_delta, thinking_delta and agent_event.
  --- @since 1.0
  on: On,
  --- Set the named colour palette.
  --- @since 1.0
  theme: (name: string, colors: {[string]: string}) -> (),
  --- Set shared animation timings, easing curves and presets.
  --- @since 1.0
  motion: (spec: Motion) -> (),
  --- Choose the words shown while Claude thinks.
  --- @since 1.0
  working_words: (words: {string}, opts: WorkingOptions?) -> (),
  --- Bind a key or the special "idle" trigger.
  --- @since 1.0
  key: (key: string, description: string, callback: (ctx: Context) -> (), opts: KeyOptions?) -> (),
  --- Read a dotted key from config.toml. Returns nil when missing.
  --- @since 1.0
  config: (key: string) -> any,
  --- This plugin's settings, as its plugin.toml declares them, read-only.
  --- A secret = true setting reads as a Secret handle (nil when unset, and
  --- always for a project folder's plugin); its value is in secrets.toml.
  --- @since 1.0
  settings: {[string]: any},
  --- Read small files and work with paths on the server.
  --- @since 1.0
  fs: {
    --- Read a UTF-8 file of at most 1 MiB, or return nil on failure (and
    --- for the H7 home's secrets.toml).
    --- @since 1.0
    read: (path: string) -> string?,
    --- Parent directory, or nil if there is no nonempty parent.
    --- @since 1.0
    parent: (path: string) -> string?,
    --- Join paths using the server's path rules. An absolute path replaces dir.
    --- @since 1.0
    join: (dir: string, path: string) -> string,
    --- Whether the local file or directory exists.
    --- @since 1.0
    exists: (path: string) -> boolean,
    --- Find one plain name in dir or its nearest ancestor containing it.
    --- @since 1.0
    find_up: (dir: string, name: string) -> string?,
  },
  --- Read the server's build, system and home directory.
  --- @since 1.0
  about: () -> About,
  --- Ask a model outside the chat. Requires the model permission. From an
  --- event or command of a thread, the answer is an error unless the thread is
  --- on Claude Code and Claude has its conversation: after a change of agent to
  --- Claude, not until the user's next message was answered.
  --- @since 1.0
  complete: ((spec: Completion, callback: (answer: Answer, ctx: Context) -> ()) -> ()) & ((spec: Completion) -> Future<Answer>),
  --- Manage Discord Rich Presence with the presence permission.
  --- @since 1.0
  presence: {
    --- Set the activity on the user's profile.
    --- @since 1.0
    set: (activity: Activity) -> (),
    --- Remove the activity.
    --- @since 1.0
    clear: () -> (),
    --- Read the connection state and a description.
    --- @since 1.0
    status: () -> PresenceStatus,
  },
  --- Operating-system services.
  --- @since 1.0
  os: {
    --- Show an OS notification with the notify permission; never for a folder's plugins.
    --- True once handed on, else false and h7/perm_pending (the first call asks the user
    --- and shows nothing), h7/perm_denied, h7/too_many or h7/unavailable.
    --- @since 1.0
    notify: (note: OsNote) -> (boolean, H7Error?),
  },
  --- Start background sessions with the agents permission.
  --- @since 1.0
  agents: {
    --- Start a session and receive its id or an error. Listen for background_ended for results.
    --- @since 1.0
    start: ((spec: AgentStart, callback: (result: AgentResult, ctx: Context) -> ()) -> ()) & ((spec: AgentStart) -> Future<AgentResult>),
  },
  --- Run a declared program with the run permission.
  --- @since 1.0
  run: ((spec: Run, callback: (result: RunResult, ctx: Context) -> ()) -> ()) & ((spec: Run) -> Future<RunResult>),
  --- Load a plugin or module by name and return its value.
  --- @since 1.0
  require: (name: string) -> any,
  --- Publish an interface such as "git.status" at a version such as "1.3.0".
  --- A schema-2 plugin declares the name and version in [exports] provides.
  --- Exported functions answer at once and cannot wait on a future.
  --- They run as the caller. H7 copies JSON data in the API, arguments
  --- and results and makes the copies read-only.
  --- @since 1.0
  provide: (interface: string, version: string, api: {[string]: any}) -> (),
  --- Get the highest matching version from plugins loaded in this runtime.
  --- The first plugin name alphabetically wins ties. Pass a semver range
  --- such as "^1" or omit it for any version. Call inside a handler to
  --- include plugins loaded after yours. Returns nil and h7/export_missing
  --- if nobody provides the interface, or h7/export_version if no version fits.
  --- @since 1.0
  use: (interface: string, range: string?) -> ({[string]: any}?, H7Error?),
  --- List all sessions the server holds, including dormant ones.
  --- @since 1.0
  sessions: () -> {SessionInfo},
  --- List the coding agents a thread may run on, those turned off too.
  --- @since 1.1
  backends: () -> {Backend},
  --- Ask how much of its plan's usage limit a coding agent has left, by its
  --- id from h7.backends(). It returns at once; the value comes within
  --- about six seconds, and nothing else waits for it. H7 asks Codex itself:
  --- it starts Codex's program for the one question, in no thread and no
  --- project folder. Claude Code cannot be asked, so the answer is what it
  --- last said in any thread since the server started, as long as that
  --- holds: until its reset time, or for five hours if it gave none. H7
  --- never starts the program of an agent that is not enabled. Not knowing
  --- is no error: the state is then "unknown", and why says why (not
  --- enabled, signed out, too old, too slow, nothing heard yet). The errors
  --- are h7/too_many (eight calls of the plugin still wait), h7/unavailable
  --- and h7/cancelled. No permission is needed.
  --- @since 1.1
  backend_usage: (backend: string) -> Future<BackendUsage>,
  --- List the connected clients that said hello.
  --- @since 1.0
  clients: () -> {H7Client},
  --- Look up a thread by H7 session id or chat id.
  --- @since 1.0
  session: (id: string) -> Session?,
  --- Run immediately with a context that sends UI to the thread's windows.
  --- @since 1.0
  with: (session: Session, callback: (ctx: Context) -> ()) -> (),
  --- Run in one window's context, or return false if the window is gone.
  --- @since 1.0
  window: (id: number, callback: (ctx: Context) -> ()) -> boolean,
  --- Return the cleaned name kept for this chat. An empty name clears it.
  --- @since 1.0
  rename_chat: (id: string, name: string) -> string?,
  --- Look up a chat's H7 metadata by Claude chat id, or return nil.
  --- @since 1.0
  chat: (id: string) -> Chat?,
  --- Pin or unpin a chat by Claude chat id.
  --- @since 1.0
  pin_chat: (id: string, pinned: boolean) -> (),
  --- This plugin's key-value store, kept in the H7 home across restarts.
  --- Values are JSON (h7.null and h7.array round-trip); 1 MiB per store.
  store: {
    --- The value of key, a fresh copy, or nil.
    --- @since 1.0
    get: (key: string) -> any,
    --- Set key to value: true, or false and h7/store_quota or
    --- h7/store_unserializable (the old value stays).
    --- @since 1.0
    set: (key: string, value: any) -> (boolean, H7Error?),
    --- Remove key.
    --- @since 1.0
    delete: (key: string) -> (),
    --- The keys, sorted, starting with prefix if given.
    --- @since 1.0
    keys: (prefix: string?) -> {string},
    --- Bytes used and the quota.
    --- @since 1.0
    usage: () -> {bytes: number, quota: number},
    --- A future resolved once what was set is on disk.
    --- @since 1.0
    flush: () -> Future<boolean>,
  },
  --- HTTP requests, only to the hosts in the plugin's [permissions] network
  --- (the user is asked once per host). H7 checks every host, redirects
  --- included, before connecting; bare and wildcard hosts never reach a
  --- private address. Failures are h7/net_* errors, h7/perm_denied when
  --- the user said no, and h7/unavailable without a network.
  http: {
    --- Send a request; its future gets the response or an error.
    --- @since 1.0
    request: (req: HttpRequest) -> Future<HttpResponse>,
    --- A GET request.
    --- @since 1.0
    get: (url: string, opts: HttpOptions?) -> Future<HttpResponse>,
    --- A POST request; a table body is sent as JSON.
    --- @since 1.0
    post: (url: string, body: string | {[string]: any}, opts: HttpOptions?) -> Future<HttpResponse>,
  },
  --- Publish "<plugin>.<name>". Built-in and home plugins reach every runtime.
  --- Folder plugins reach their own folder and global handlers that opt in.
  --- Handlers registered with h7.on("<plugin>.<name>", fn(payload, ctx)) run
  --- after the emitter returns, with ctx.from and ctx.depth set by H7. The payload
  --- must be JSON (at most 64 KiB). A receiving runtime with a full queue
  --- logs and drops the event without retrying. Returns true on local
  --- acceptance, or false and an error
  --- (h7/bus_too_large, h7/bus_too_deep, h7/bus_rate).
  --- @since 1.0
  emit: (name: string, payload: any?) -> (boolean, H7Error?),
  --- Read and search Claude chats on this computer with the history permission
  --- (asked once, never for folder plugins). One history call at a time per plugin.
  --- @since 1.0
  history: {
    --- Read the batch after cursor (nil: from the start), off the plugin thread.
    --- @since 1.0
    scan: (cursor: string?, callback: (batch: HistoryBatch, ctx: Context) -> ()) -> (),
    --- Tokens Claude used by UTC day and model, oldest first (each reply
    --- once), since since_ms if given. Shares scan's one-at-a-time limit.
    --- @since 1.0
    usage: (opts: UsageOptions?, callback: (rows: {UsageRow}, ctx: Context) -> ()) -> (),
    --- Update the shared full-text index in H7's home by one scan batch.
    --- Call again from the callback until progress.done or progress.error.
    --- @since 1.0
    index: (callback: (progress: IndexProgress, ctx: Context) -> ()) -> (),
    --- Search the current index, best matches first. Call index first to
    --- include recent changes. All whitespace-separated terms must match,
    --- the last as a prefix. An empty query returns no hits. The query
    --- may be up to 512 bytes. The limit defaults to 50 (1 to 200).
    --- @since 1.0
    search: ((query: string, callback: SearchCallback) -> ()) & ((query: string, opts: SearchOptions?, callback: SearchCallback) -> ()),
    --- Delete the shared index for all plugins. Claude's chat files stay intact.
    --- @since 1.0
    purge: (callback: (result: PurgeResult, ctx: Context) -> ()) -> (),
  },
  --- For plugin managers, with the manage permission (H7's own defaults
  --- have it; others from a shell: h7-server plugin allow <name> manage;
  --- never a project folder's plugin). Each call raises without it.
  --- @since 1.1
  plugins: {
    --- Every plugin here and its state.
    --- @since 1.1
    list: () -> {PluginInfo},
    --- Each plugin's costs, by name.
    --- @since 1.1
    stats: () -> {[string]: PluginCost},
    --- A plugin's last n log lines (at most 200), oldest first.
    --- @since 1.1
    log: (name: string, n: number?) -> {string},
    --- H7's catalog entry for an error code (h7/<code> or <code>), or nil.
    --- @since 1.1
    help: (code: string) -> ErrorHelp?,
    --- H7's checks of a plugin and its own health(), later: done gets
    --- {name, checks = {{level?, text, code?}}} (level nil when the check
    --- passed), or {name, error}. At most 8 wait at once.
    --- @since 1.1
    health: (name: string, done: (report: HealthReport, ctx: Context) -> ()) -> (),
    --- What the plugin registry has, later (the install handler reads it,
    --- and may fetch it): done gets {plugins = {...}} or {error}. One read
    --- at a time.
    --- @since 1.1
    registry: (done: (found: RegistryRead, ctx: Context) -> ()) -> (),
    --- Turn a plugin on or off (plugins.disabled in config.toml); the
    --- plugins reload with it.
    --- @since 1.1
    enable: (name: string, on: boolean) -> (),
  },
  --- Run a function as a task of its own, once the entry point under way
  --- returns. Its future gets what the function returns, or its error.
  --- At most 32 tasks per plugin.
  --- @since 1.0
  spawn: <T>(fn: () -> T) -> Future<T>,
  --- Approval hooks: one per plugin, which may only narrow what H7 does.
  approvals: {
    --- Set this plugin's hook (a second call replaces it). It answers at
    --- once: it cannot wait on a future.
    --- @since 1.0
    on_request: (callback: (req: ApprovalRequest, ctx: Context) -> ApprovalVerdict?) -> (),
  },
  --- Take home paths, user names, emails, tokens and keys, and account or
  --- session ids out of text, also the extra names given.
  --- @since 1.0
  scrub: (text: string?, extra_names: {string}?) -> string,
  --- The user names in the home paths of text, to pass to scrub.
  --- @since 1.0
  scrub_names: (text: string?) -> {string},
  --- The chat functions, grouped: rename, pin and get.
  --- @since 1.0
  chats: {
    --- Same as rename_chat.
    rename: (id: string, name: string) -> string?,
    --- Same as pin_chat.
    pin: (id: string, pinned: boolean) -> (),
    --- Same as chat.
    get: (id: string) -> Chat?,
  },
  --- The server's clock: Unix time in milliseconds.
  --- @since 1.0
  now_ms: () -> number,
  --- The JSON null: a value that stands for null in stored and sent data.
  --- @since 1.0
  null: any,
  --- Mark a table (or a new empty one) as a JSON array, so {} encodes as [].
  --- @since 1.0
  array: <T>(t: T?) -> T,
  --- A plugin error value, "<plugin>/<code>", with {name} filled from vars.
  --- @since 1.0
  error: (code: string, vars: {[string]: any}?) -> H7Error,
  --- Show problem "<plugin>/<code>" as ctx.problem does, then raise it.
  --- @since 1.0
  fail: (code: string, vars: {[string]: any}?) -> never,
}
