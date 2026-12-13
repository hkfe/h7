// The H7 protocol, version 1: the messages between the TUI and h7-server.
//
// This file will be generated from the `h7-protocol` crate later. Until
// then it is written by hand from
// docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md.
// The rest of the TUI depends only on the names exported here: Chat,
// SessionInfo, Command, Event, UiPiece, ClientMessage, ServerMessage.

/** A chat in the chat list. */
export interface Chat {
  id: string
  title: string
  cwd: string
  /** Unix time in milliseconds of the last change. */
  updated_at: number
  pinned: boolean
  /** A name given in H7; it replaces the title. */
  name?: string
}

/** A session the server runs. */
export interface SessionInfo {
  session_id: string
  chat_id?: string
  cwd: string
  model?: string
  mode: string
  busy: boolean
  attached_clients: number
}

/** A `/` command and where it comes from. */
export interface Command {
  name: string
  description: string
  source: "h7" | "claude" | "user" | "project" | "skill" | "plugin" | "script"
  /** More about the source: a script's file name, a skill's scope. */
  detail?: string
  /** False when another command of the same name runs instead. */
  runs: boolean
}

/** A footer, notice or panel style. */
interface Style {
  fg?: "accent" | "green" | "red" | "yellow" | "blue" | "magenta" | "cyan" | "dim"
  bold?: boolean
  dim?: boolean
  italic?: boolean
}

interface Question {
  question: string
  header: string
  multi_select: boolean
  options: { label: string; description: string }[]
}

/** Something that happened in a session. */
export type Event =
  | {
      kind: "started"
      session_id: string
      model: string
      cwd: string
      tools: string[]
      mcp_servers: string[]
      slash_commands: string[]
    }
  | { kind: "user"; text: string }
  | { kind: "text_delta"; text: string }
  | { kind: "thinking_delta"; text: string }
  | { kind: "text"; text: string }
  | { kind: "tool_call"; id: string; name: string; input: unknown }
  | { kind: "tool_result"; id: string; output: string; is_error: boolean }
  | { kind: "approval_needed"; request_id: string; tool: string; input: unknown }
  | { kind: "question"; request_id: string; questions: Question[] }
  /** Claude withdrew an approval or question (e.g. after an interrupt). */
  | { kind: "approval_cancelled"; request_id: string }
  | {
      kind: "turn_ended"
      usage: unknown
      cost_usd: number
      duration_ms: number
      context_used: number
      context_window: number
    }
  | { kind: "status"; model?: string; mode: string; busy: boolean }
  | { kind: "ended"; reason: string }
  | { kind: "notice"; text: string; level: "info" | "warn" | "error" }

/** What a plugin shows, in any frontend. */
export type UiPiece =
  | { kind: "status"; key: string; text: string; style?: Style }
  | { kind: "notice"; text: string; level: "info" | "warn" | "error" }
  | { kind: "pick"; title: string; options: { label: string; description?: string }[] }
  | { kind: "panel"; key: string; title: string; lines: { text: string; style?: Style }[][] }
  | { kind: "action"; name: "resume" | "help" | "quit" | "clear_screen" }

/** Client to server: the handshake and the requests. */
export type ClientMessage =
  | { type: "hello"; id: number; protocol: number; client: string; version: string }
  | { type: "chats.list"; id: number; cwd: string; scope: "here" | "all" }
  | { type: "session.open"; id: number; chat_id?: string; cwd: string }
  | { type: "session.attach"; id: number; session_id: string }
  | { type: "session.detach"; id: number; session_id: string }
  | { type: "session.send"; id: number; session_id: string; text: string }
  | {
      type: "session.approve"
      id: number
      session_id: string
      request_id: string
      decision: "allow" | "deny"
      input?: unknown
      reason?: string
    }
  | {
      type: "session.answer"
      id: number
      session_id: string
      request_id: string
      answers: Record<string, string>
    }
  | { type: "session.interrupt"; id: number; session_id: string }
  | { type: "session.set_model"; id: number; session_id: string; model: string }
  | { type: "session.set_mode"; id: number; session_id: string; mode: string }
  | { type: "sessions.list"; id: number }
  | { type: "commands.list"; id: number; session_id?: string; cwd: string }
  | { type: "command.run"; id: number; session_id?: string; cwd: string; name: string; args: string }
  /** The answer to a `pick`: the chosen index, or `null` if dismissed. */
  | { type: "ui.reply"; id: number; ui_id: string; value: number | null }
  | { type: "server.stop"; id: number }

/** Server to client: replies, events and plugin UI pieces. */
export type ServerMessage =
  | { type: "hello_ok"; id: number; protocol: number; server_version: string }
  | { type: "ok"; id: number; result: unknown }
  | {
      type: "error"
      id?: number
      code: "protocol_mismatch" | "bad_request" | "not_found" | "busy" | "claude_failed" | "internal"
      message: string
    }
  | { type: "event"; session_id: string; seq: number; event: Event }
  | { type: "ui"; ui_id: string; session_id?: string; piece: UiPiece }
