// What the page draws and works on: threads, chats, messages and what waits
// for an answer. The link (connection/sdk) makes them of the server's nodes
// and log entries.

import type { WindowView } from "./connection/intents"

/** A button under a notice: the view it opens, or none where it tells how to report a fault of H7's. */
export interface NoticeStep {
  label: string
  view?: WindowView
}

/** What a notice has besides its words (src/connection/problem.ts): the fix and the cause, and what can be done. */
export interface ShownProblem {
  detail?: string
  steps?: readonly NoticeStep[]
}

/** What a thread's log says, one thing at a time. */
export type Event =
  | { "kind": "started", session_id: string, model: string, cwd: string, tools: Array<string>, mcp_servers: Array<string>, slash_commands: Array<string> }
  | { "kind": "user", text: string, send_id?: string, context?: Array<string> }
  | { "kind": "text_delta", text: string }
  | { "kind": "thinking_delta", text: string }
  | { "kind": "text", text: string, origin?: string }
  | { "kind": "thinking", id: string, text: string, duration_ms?: number }
  | { "kind": "usage", output_tokens: number }
  | { "kind": "tool_output", id: string, text: string }
  | { "kind": "tool_call", id: string, name: string, input: unknown, view?: ToolView }
  | { "kind": "tool_result", id: string, output: string, is_error: boolean }
  | { "kind": "approval_needed", request_id: string, tool: string, input: unknown, view?: ToolView, always?: string, always_scopes?: Array<ApproveScope>, agent_id?: string, tool_use_id?: string, cut?: boolean }
  | { "kind": "question", request_id: string, questions: Array<Question>, agent_id?: string, tool_use_id?: string, cut?: boolean }
  | { "kind": "approval_cancelled", request_id: string }
  | { "kind": "approval_resolved", request_id: string }
  | { "kind": "turn_ended", usage: unknown, cost_usd: number, duration_ms: number, context_used: number, context_window: number, is_error?: boolean }
  | { "kind": "ended", reason: string }
  | { "kind": "notice", text: string, level: Level } & ShownProblem
  | { "kind": "agent", agent: Agent }
  | { "kind": "agent_event", agent_id: string, index: number, event: Event }
  | { "kind": "todos", todos: Array<Todo> }
  | { "kind": "goal", condition: string, state: GoalState, reason?: string }
  | { "kind": "route", key: string, tone: RouteTone, text: string, body?: string, gone?: boolean }
  | { "kind": "origin", id: string, name: string }

/**
 * A row about what the chat runs on (src/connection/sdk/routes.ts): it moved
 * (`route`), it moves when the turn ends (`pending`), the history a message
 * carried (`seed`), or a summary (`summary`, its text as `body`). A text's
 * `origin` is the id of what wrote it, and the `origin` event what that is
 * called: again when it gets another name.
 */
export type RouteTone = "route" | "pending" | "seed" | "summary"

/** What is said or asked outside the threads' logs; `open_session`: the window shows thread `arg`. */
export type UiPiece =
  | { "kind": "notice", text: string, level: Level } & ShownProblem
  | { "kind": "pick", title: string, options: Array<PickOption>, preview?: { plugin: string, mount: string } }
  | { "kind": "action", name: "open_session", arg: string }
  | { "kind": "answered", ui_id: string }

/** `group`: the heading it is under. A pick's `preview` is the mount that shows the highlighted option. */
export type PickOption = {
  label: string,
  group?: string,
};

export type BackendTag = {
  id: string,
  name: string,
  /** The account's name alone, when it is not the main one; `name` has it too. */
  account?: string,
};

export type Chat = {
  id: string,
  title: string,
  cwd: string,
  updated_at: number,
  pinned: boolean,
  name?: string,
  backend?: BackendTag,
};

export type SessionInfo = {
  session_id: string,
  rev: number,
  chat_id?: string,
  title: string,
  name?: string,
  pinned: boolean,
  cwd: string,
  backend?: BackendTag,
  model?: string,
  mode: string,
  effort?: string,
  /** A turn is open. */
  busy: boolean,
  /** No turn is open, and a subagent works in the background. */
  works?: boolean,
  waiting: boolean,
  since_ms?: number,
  attached_clients: number,
  dormant?: boolean,
  queued?: Array<Queued>,
};

export type Queued = {
  id: string,
  rev: number,
  text: string,
  images?: number,
  waits?: boolean,
};

export type Command = {
  name: string,
  description: string,
  source: Source,
  detail?: string,
  runs: boolean,
};

export type Source = "h7" | "claude" | "skill" | "plugin";

export type Agent = {
  id: string,
  n: number,
  name: string,
  kind: string,
  state: AgentState,
  action?: string,
  started_at: number,
  ended_at?: number,
  tools: number,
  tokens: number,
  todos: Array<Todo>,
  result?: string,
  todo?: string,
  parent?: string,
};

export type AgentState = "running" | "waiting" | "done" | "failed";

export type Todo = {
  content: string,
  status: string,
  active_form?: string,
};

export type Question = {
  question: string,
  header: string,
  multi_select: boolean,
  options: Array<QuestionOption>,
};

export type QuestionOption = {
  label: string,
  description: string,
};

export type Level = "info" | "warn" | "error";

export type GoalState = "set" | "unmet" | "met" | "cleared";

export type ToolView = {
  kind: ToolKind,
  verb: string,
  target: string,
  summary: string,
};

export type ToolKind = "run" | "look" | "edit" | "create" | "web" | "agent" | "plan" | "mcp" | "other";

export type QueueOp =
  | { "kind": "edit", text: string }
  | { "kind": "withdraw" }
  | { "kind": "move", to: number }
  | { "kind": "send_now" }

export type Scope = "here" | "all";

export type Attachment = {
  "kind": "image",
  media_type: string,
  data: string,
};

export type Decision = "allow" | "always" | "deny";

export type ApproveScope = "session" | "folder" | "global";

/** A thread opened: its record, and all that was said in it. */
export type SessionResult = {
  session: SessionInfo,
  transcript: Array<Event>,
};

/** `queued`: it waits in the thread's queue. */
export type SendResult = {
  send_id: string,
  state: "queued" | "accepted",
};

export type AgentResult = {
  agent: Agent,
  events: Array<Event>,
  /** The number of the first event that comes live. */
  next: number,
};

/** One login of a provider (`accounts.list`). `id` is the backend's own for its main login; `state` and `billing` are the server's words. */
export interface Account {
  id: string
  backend: string
  name: string
  state: string
  billing: string
  isDefault: boolean
  removed: boolean
}
