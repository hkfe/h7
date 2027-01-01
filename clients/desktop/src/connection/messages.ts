// What the app asks of its link and hears from it.

import type { ClientCommand } from "@h7/client"

import type { AgentResult, ApproveScope, Attachment, Chat, Command, Decision, Event, QueueOp, Scope, SendResult, SessionInfo, SessionResult, UiPiece } from "../model"

type Nothing = Record<string, never>

/** How a `/` line settled: done by the server (`handled`), the window's own to do (`local`), or words for the agent (`send`; without it, the line as typed). */
export interface CommandRun {
  handled: boolean
  local?: ClientCommand
  send?: string
}

/** Each request by its `type`: what it says, and what its answer is. */
interface Requests {
  "chats.list": [{ cwd: string; scope: Scope }, { chats: Chat[] }]
  /** Opens thread `session_id` or chat `chat_id`, or makes a new thread in `cwd`. */
  "session.open": [{ session_id?: string; chat_id?: string; cwd: string }, SessionResult]
  "session.detach": [{ session_id: string }, Nothing]
  "session.close": [{ session_id: string }, Nothing]
  /** `steer`: into the running turn. */
  "session.send": [{ session_id: string; text: string; attachments?: Attachment[]; send_id: string; steer?: boolean }, SendResult]
  "session.approve": [{ session_id: string; request_id: string; decision: Decision; input?: unknown; reason?: string; scope?: ApproveScope }, Nothing]
  "session.answer": [{ session_id: string; request_id: string; answers: Record<string, string> }, Nothing]
  /** The ask is on the screen. */
  "session.seen": [{ session_id: string; request_id: string }, Nothing]
  "session.interrupt": [{ session_id: string }, Nothing]
  "session.queue": [{ session_id: string; item: string; rev: number; op: QueueOp }, Nothing]
  "session.agent": [{ session_id: string; agent_id: string }, AgentResult]
  "sessions.list": [object, { sessions: SessionInfo[] }]
  "commands.list": [{ session_id?: string; cwd: string }, { commands: Command[] }]
  /** `handled`: false when no such command is the server's to run. */
  "command.run": [{ session_id?: string; cwd: string; name: string; args: string }, CommandRun]
  /** Answers a `pick` with option `value`; null closes it. */
  "ui.reply": [{ ui_id: string; value: number | null }, Nothing]
  /** Whether the user looks at the window, and since when they did nothing. */
  "window.state": [{ focused?: boolean; idle_ms?: number }, Nothing]
}

export type Request = { [T in keyof Requests]: { type: T } & Requests[T][0] }[keyof Requests]
export type Results = { [T in keyof Requests]: Requests[T][1] }

/** Called with a `session.open` answer before anything that comes after it is taken in. */
export type Attached = (reply: SessionResult) => void

export type EventMessage = { type: "event"; session_id: string; seq: number; event: Event }
export type UiMessage = { type: "ui"; ui_id: string; session_id?: string; piece: UiPiece }
/** `full`: these are all there are. */
export type SessionsChangedMessage = { type: "sessions_changed"; sessions: SessionInfo[]; removed?: string[]; full?: boolean }
