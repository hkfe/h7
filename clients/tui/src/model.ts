// The TUI's model: the requests the App makes of its Server port
// (src/connection/port.ts), what comes back, and the shapes it draws
// (events, sessions, pieces, views). It began as a copy of the 0.5 wire
// protocol; it is now the TUI's own and is on no wire: SdkServer maps H7
// 0.6 (the state tree and the service calls) onto it.

import type { ClientCommand, ProblemAction, View } from "@h7/client"

export type ClientMessage =
  | { "type": "chats.list", id: number, cwd: string, scope: Scope }
  | { "type": "session.open", id: number, session_id?: string, chat_id?: string, cwd: string, env?: Record<string, string>, full?: boolean }
  | { "type": "session.detach", id: number, session_id: string }
  | { "type": "session.close", id: number, session_id: string }
  | { "type": "session.send", id: number, session_id: string, text: string, attachments?: Array<Attachment>, send_id?: string, steer?: boolean }
  | { "type": "session.chip_remove", id: number, session_id: string, chip: number }
  | { "type": "session.approve", id: number, session_id: string, request_id: string, decision: Decision, input?: unknown, reason?: string, scope?: ApproveScope }
  | { "type": "session.seen", id: number, session_id: string, request_id: string }
  | { "type": "session.answer", id: number, session_id: string, request_id: string, answers: Record<string, string> }
  | { "type": "session.interrupt", id: number, session_id: string }
  | { "type": "session.queue", id: number, session_id: string, item: string, rev: number, op: QueueOp }
  | { "type": "session.set_model", id: number, session_id: string, model: string }
  | { "type": "session.set_mode", id: number, session_id: string, mode: string }
  | { "type": "session.agent", id: number, session_id: string, agent_id: string }
  | { "type": "sessions.list", id: number }
  | { "type": "commands.list", id: number, session_id?: string, cwd: string }
  | { "type": "command.run", id: number, session_id?: string, cwd: string, name: string, args: string }
  | { "type": "ui.reply", id: number, ui_id: string, value: number | null, text?: string, values?: Array<number> }
  | { "type": "ui.highlight", id: number, ui_id: string, value: number }
  | { "type": "ui.query", id: number, ui_id: string, text: string }
  | { "type": "ui.form.reply", id: number, ui_id: string, rev: string, op: FormOp, values?: Record<string, unknown> }
  | { "type": "ui.load", id: number, cwd: string }
  | { "type": "ui.key", id: number, session_id?: string, cwd: string, key: string, view?: string, columns: number, rows: number, row?: string }
  | { "type": "server.stop", id: number }
  | { "type": "server.update_ready", id: number, version: string }
  | { "type": "backends.list", id: number }
  | { "type": "view.event", id: number, view: string, node: Array<number>, event: ViewEventKind, value?: unknown, rev: number }
  | { "type": "view.resync", id: number, view: string }
  | { "type": "view.size", id: number, window: number, columns: number, rows: number }
  | { "type": "clipboard.reply", id: number, req: number, ok: boolean, text?: string }
  | { "type": "window.state", id: number, window: number, focused?: boolean, idle_ms?: number }
  | { "type": "notice.clear", id: number }
  | { "type": "intent.closed", id: number, key: string }
  | { "type": "intent.open", id: number, view: View }

export type ServerMessage =
  | { "type": "ok", id: number, result: unknown }
  | { "type": "error", id?: number, code: ErrorCode, message: string, retry?: boolean, after_ms?: number, details?: unknown }
  | { "type": "event", session_id: string, seq: number, event: Event }
  | { "type": "ui", ui_id: string, session_id?: string, piece: UiPiece }
  | { "type": "chats_changed", chat: Chat }
  | { "type": "sessions_changed", sessions: Array<SessionInfo>, removed?: Array<string>, full?: boolean }
  | { "type": "server_stopping" }
  | { "type": "update_ready", version?: string }
  | { "type": "transcript", id: number, session_id: string, events: Array<Event>, last: boolean }
  | { "type": "chips", session_id: string, chips: Array<Chip> }
  | { "type": "view.mount", view: string, window: number, surface: ViewSurface, rev: number, tree: ViewNode }
  | { "type": "view.patch", view: string, rev: number, ops: Array<ViewOp>, surface?: ViewSurface }
  | { "type": "view.unmount", view: string }
  | { "type": "clipboard.copy", req: number, text: string }
  | { "type": "clipboard.read", req: number }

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
  | { "kind": "session_updated", session: SessionInfo }
  | { "kind": "turn_ended", usage: unknown, cost_usd: number, duration_ms: number, context_used: number, context_window: number, is_error?: boolean }
  | { "kind": "status", model?: string, mode: string, effort?: string, busy: boolean }
  | { "kind": "ended", reason: string }
  | { "kind": "notice", text: string, level: Level, problem?: ShownProblem }
  | { "kind": "agent", agent: Agent }
  | { "kind": "agent_event", agent_id: string, index: number, event: Event }
  | { "kind": "todos", todos: Array<Todo> }
  | { "kind": "goal", condition: string, state: GoalState, reason?: string }
  | { "kind": "route", key: string, tone: RouteTone, text: string, body?: string, gone?: boolean }

/**
 * A thread's route rows, as the SDK's TranscriptReducer gives them (routes
 * spec 11): it moved (`route`), it waits to move (`pending`), the history a
 * message carried (`seed`), or a summary (`summary`, with its text as `body`).
 */
export type RouteTone = "route" | "pending" | "seed" | "summary"

export type UiPiece =
  | { "kind": "status", key: string, text: string, style?: Style, spans?: Array<Span>, slot?: Slot }
  | { "kind": "notice", text: string, level: Level, problem?: ShownProblem }
  | { "kind": "pick", title: string, options: Array<PickOption>, text?: boolean, placeholder?: string, answer?: string, multi?: boolean, pattern?: string, preview?: AskPreview, provider?: AskPreview }
  | { "kind": "panel", key: string, title: string, lines: Array<Array<Span>> }
  | { "kind": "action", name: Action, arg?: string, session_id?: string, back?: string }
  | { "kind": "theme", name: string, colors: Record<string, string> }
  | { "kind": "keys", bindings: Array<KeyBinding> }
  | { "kind": "screen", key: string, lines: Array<Array<Span>>, view?: ScreenView, hint?: Array<Span>, tick_ms?: number, transition?: Transition }
  | { "kind": "popup", key: string, title: string, right?: string, footer?: string, lines: Array<Array<Span>>, width?: number, transition?: Transition }
  | { "kind": "list", key: string, title: string, placement?: Placement, columns: Array<Column>, rows: Array<Row>, selected?: string, right?: string, keys?: Array<Hint>, empty?: string, width?: number, transition?: Transition }
  | { "kind": "form", key: string, title: string, fields: Array<FormField>, note?: string, rev: string }
  | { "kind": "close", key: string }
  | { "kind": "answered", ui_id: string }
  /** The picker provider drawing an ask failed: the window draws its own rows for it from now on. */
  | { "kind": "pick_native", ui_id: string }
  | { "kind": "label", target: string, text: string, style?: Style }
  | { "kind": "words", words: Array<string>, every_ms?: number, style?: Style }
  | { "kind": "view", op: IntentOp, key: string, view: IntentView }
  | { "kind": "reply", text: string, tone: Tone, problem?: ShownProblem }
  | { "kind": "notes", notes: Array<Note> }
  | { "kind": "motion", tokens: { [key in string]: number }, easings: { [key in string]: [number, number, number, number] }, presets: { [key in string]: Anim }, reduced: boolean, fps?: number }

/** One action of a problem, with the key that runs it in transcript mode and its words (error codes spec 10.1). */
export interface ProblemHint {
  key: string
  label: string
  action: ProblemAction
}

/** What a notice keeps of its problem: its code, the fix and cause for the details toggle, and its actions. */
export interface ShownProblem {
  code: string
  detail?: string
  hints: ProblemHint[]
}

/** What an intent does to a view (contract spec 5.1). */
export type IntentOp = "open" | "focus" | "close"

/** A view an intent names, as the window finds it (contract spec 5.2, intents.View). */
export type IntentView =
  | { kind: "mount", address: string }
  | { kind: "thread", thread: string }
  | { kind: "picker", option: string }
  | { kind: "settings" }
  | { kind: "plugins" }
  | { kind: "help" }
  | { kind: "log", plugin: string, lines: Array<string> }
  | { kind: "pack" }

/** A meaning, not a colour (intents.Tone). */
export type Tone = "normal" | "ok" | "warn" | "error"

/** A short note that goes away by itself, as the SDK's ToastQueue holds it. */
export type Note = { id: number, text: string, tone: Tone }

export type BackendTag = {
  id: string,
  name: string,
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
  aliases?: Array<string>,
  title: string,
  name?: string,
  pinned: boolean,
  cwd: string,
  backend?: BackendTag,
  model?: string,
  mode: string,
  may_bypass?: boolean,
  effort?: string,
  busy: boolean,
  waiting: boolean,
  since_ms?: number,
  action?: string,
  asks?: string,
  attached_clients: number,
  background?: Background,
  dormant?: boolean,
  interrupted?: boolean,
  queued?: Array<Queued>,
};

export type Background = {
  by: string,
  name: string,
  started_at: number,
  action?: string,
  tools: number,
  ended: boolean,
};

export type Queued = {
  id: string,
  rev: number,
  text: string,
  images?: number,
  cut?: boolean,
  waits?: boolean,
};

export type Command = {
  name: string,
  description: string,
  source: Source,
  detail?: string,
  runs: boolean,
  sends?: string,
};

export type Source = "h7" | "claude" | "user" | "project" | "skill" | "plugin" | "script";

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

export type PickOption = {
  label: string,
  description?: string,
  current?: boolean,
  /** The heading it is listed under. */
  group?: string,
  /** More words the filter finds it by. */
  keywords?: Array<string>,
};

/**
 * A plugin's mount drawn with an ask: a preview beside its choices, or a
 * picker provider's mount in place of them (plugin API v3 9.3). It hears
 * the highlighted choice.
 */
export type AskPreview = {
  plugin: string,
  mount: string,
};

export type Span = {
  text: string,
  style?: Style,
};

export type Style = {
  fg?: string,
  bg?: string,
  bold?: boolean,
  dim?: boolean,
  italic?: boolean,
  underline?: boolean,
  spin?: boolean,
  anim?: Anim,
};

export type KeyBinding = {
  key: string,
  description: string,
  after_ms?: number,
  action?: string,
};

export type ScreenView = {
  agent_id: string,
};

export type Slot = "bottom" | "top";

export type Anim = {
  kind?: AnimKind,
  preset?: string,
  ms?: number,
  ease?: string,
  loop?: boolean,
  delay_ms?: number,
  from?: string,
  to?: string,
  strength?: number,
  width?: number,
  frames?: Array<string>,
  from_value?: number,
};

export type AnimKind = "spin" | "pulse" | "sweep" | "fade" | "tween";

export type Transition = {
  kind: TransitionKind,
  ms: number,
  ease?: string,
  first_only?: boolean,
};

export type TransitionKind = "fade" | "dissolve";

export type Action = "resume" | "help" | "quit" | "clear_screen" | "open_agent" | "open_session" | "compose" | "toast" | "open_chat";

export type Placement = "screen" | "popup";

export type Column = {
  key: string,
  align?: Align,
  kind?: CellKind,
  min: number,
  max?: number,
  flex?: boolean,
  drop?: number,
};

export type Align = "left" | "right";

export type CellKind = "text" | "ago";

export type Row = {
  id: string,
  depth?: number,
  mark?: Span,
  glyph?: Span,
  cells: Record<string, Cell>,
  dim?: boolean,
  heading?: boolean,
};

export type Cell =
  | { ago_ms: number }
  | BarCell
  | Array<Span>

export type BarCell = {
  start: number,
  len: number,
  style?: Style,
};

export type Hint = {
  key: string,
  label: string,
};

export type FormField = {
  id: string,
  label: string,
  help?: string,
  group?: string,
  advanced?: boolean,
  kind: FieldKind,
  value: unknown,
  default: unknown,
  error?: string,
  secret?: boolean,
  optional?: boolean,
};

export type FieldKind =
  | { "type": "toggle" }
  | { "type": "number", min?: number, max?: number, integer?: boolean }
  | { "type": "text", pattern?: string, max_len?: number }
  | { "type": "choice", options: Array<Choice>, free?: boolean }
  | { "type": "multi", options: Array<Choice> }
  | { "type": "text_list", max_items?: number }
  | { "type": "path", dir?: boolean }

export type Choice = {
  value: string,
  label: string,
};

export type FormOp =
  | { "kind": "save" }
  | { "kind": "reset", field: string }
  | { "kind": "cancel" }

export type QueueOp =
  | { "kind": "edit", text: string }
  | { "kind": "withdraw" }
  | { "kind": "move", to: number }
  | { "kind": "send_now" }
  | { "kind": "get" }

export type ErrorCode = "protocol_mismatch" | "bad_request" | "not_found" | "busy" | "claude_failed" | "internal" | "unauthorized" | "forbidden" | "overloaded" | "deadline_exceeded" | "cancelled" | "too_large" | "unavailable" | "unknown";

export type Scope = "here" | "all";

export type Attachment = {
  "kind": "image",
  media_type: string,
  data: string,
};

export type Decision = "allow" | "always" | "deny";

export type ApproveScope = "session" | "folder" | "global";

export type ChatsListResult = {
  chats: Array<Chat>,
};

export type SessionResult = {
  session: SessionInfo,
  transcript: Array<Event>,
  more: boolean,
  seq: number,
};

export type SendResult = {
  send_id: string,
  state: SendState,
  duplicate?: boolean,
};

export type SendState = "sending" | "queued" | "accepted" | "interrupted" | "unknown" | "withdrawn";

export type SessionsListResult = {
  sessions: Array<SessionInfo>,
};

export type QueueGetResult = {
  rev: number,
  text: string,
  attachments?: Array<Attachment>,
};

export type CommandsListResult = {
  commands: Array<Command>,
};

/**
 * How a `/` line went (the SDK's runCommand): handled by the server, a
 * command this window runs itself (`local`), or text the window sends to
 * the thread (`send`, when it is not the line as typed).
 */
export type CommandRunResult = {
  handled: boolean,
  local?: ClientCommand,
  send?: string,
};

export type AgentResult = {
  agent: Agent,
  events: Array<Event>,
  more: boolean,
  next: number,
};

export type UiItem = {
  ui_id: string,
  piece: UiPiece,
};

export type UiLoadResult = {
  pieces: Array<UiItem>,
};

export type UiKeyResult = {
  handled: boolean,
};

export type Chip = {
  id: number,
  plugin: string,
  title: string,
  body: string,
  kind: string,
  sticky: boolean,
};

export type BackendsListResult = {
  backends: Array<BackendEntry>,
};

export type BackendEntry = {
  id: string,
  name: string,
  enabled: boolean,
  experimental: boolean,
  why?: string,
};

export type ViewNode = {
  t: string,
  k?: string,
  p: Record<string, unknown>,
  c?: Array<ViewNode>,
};

export type ViewOp =
  | { "op": "set", path: Array<number>, props: Record<string, unknown> }
  | { "op": "insert", path: Array<number>, index: number, node: ViewNode }
  | { "op": "remove", path: Array<number> }
  | { "op": "move", path: Array<number>, from: number, to: number }
  | { "op": "replace", path: Array<number>, node: ViewNode }

export type ViewSurface =
  | { "kind": "segment", bar: string, order: number }
  | { "kind": "decoration", session_id: string, row: string, place: string }
  | { "kind": "row", session_id: string, after?: string }
  | { "kind": "split", side: string, size?: number, min_columns?: number, title?: string }
  | { "kind": "float", anchor?: string, width?: number, height?: number, title?: string, right?: string, footer?: string, focus: boolean, keys?: Array<string> }
  | { "kind": "screen", title?: string, keys?: Array<string> }

export type ViewEventKind = "activate" | "select" | "toggle" | "submit" | "change" | "key";

export type ViewColor = "none" | "16" | "256" | "truecolor";

export type ViewEventResult = {
  stale?: boolean,
};
