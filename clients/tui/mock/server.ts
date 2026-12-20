// A stand-in for h7-server, for tests and `bun run dev:mock`: it speaks
// the protocol and replays scripted sessions. Never shipped.

import { createServer, type Server as NetServer, type Socket } from "node:net"

import { encode, LineReader } from "../src/connection/lines"
import { type Attachment, type Chat, type ClientMessage, type Command, type ErrorCode, type Event, MIN_PROTOCOL, PROTOCOL, type Queued, type ServerMessage, type SessionInfo, type UiPiece } from "../src/protocol"

export type Step = { delay: number } | { event: Event; denied?: Step[] }

/** The most of a queued text a record carries, in bytes of its JSON (UTF-8), as the server's limit. */
const QUEUED_PREVIEW = 4096
/** The most text of all of a thread's queued messages its record carries, in bytes of JSON. */
const QUEUED_BUDGET = 16 * 1024
/** The most messages a thread's queue holds. */
const MAX_QUEUED = 64
/** The most a queued message's text (as JSON) and images take, as the server's `MAX_ITEM`: its `get` reply fits in a line. */
const MAX_ITEM = 16 * 1024 * 1024 - 64 * 1024

/** What a queued message takes, as the server counts it: its text as JSON (UTF-8) and its images' data. */
function queuedSize(text: string, attachments: Attachment[]): number {
  return Buffer.byteLength(JSON.stringify(text)) + attachments.reduce((sum, a) => sum + a.data.length, 0)
}

/** `text` cut where its JSON (UTF-8, escapes counted) would pass `most` bytes, at a character's edge, and that size. */
function utf8Start(text: string, most: number): [string, number] {
  let bytes = 0
  let end = 0
  for (const ch of text) {
    const size = Buffer.byteLength(JSON.stringify(ch)) - 2
    if (bytes + size > most) break
    bytes += size
    end += ch.length
  }
  return [text.slice(0, end), bytes]
}

/** A record as a client of `protocol` reads it: a protocol-6 one gets no queue. */
function recordFor(info: SessionInfo, protocol: number | undefined): SessionInfo {
  if ((protocol ?? PROTOCOL) >= 7 || info.queued === undefined) return info
  const { queued: _, ...old } = info
  return old
}

export interface Turn {
  /** A regular expression (ignoring case) the sent text must match; the turn without one is the default. */
  match?: string
  steps: Step[]
}

export interface Script {
  model?: string
  /** Stored chats; `$CWD` in a chat's cwd is the folder the client asks about. */
  chats?: (Chat & { transcript?: Event[] })[]
  /** Extra commands (Claude's, skills, ...), after the built-ins and demo scripts. */
  commands?: Command[]
  /** What `ui.load` gives: the theme and keys. */
  ui?: UiPiece[]
  /** Keys a script takes, with the pieces it shows for each. */
  keys?: Record<string, UiPiece[]>
  /** Commands whose plugin does not answer in time: `command.run` is `busy`. */
  busy?: string[]
  turns: Turn[]
}

/** The built-ins `builtin.luau` will have, and the demo script commands. */
export const BUILTINS: Command[] = [
  { name: "clear", description: "Start a new chat in this folder", source: "h7", runs: true },
  { name: "model", description: "Switch the model: /model <name>", source: "h7", runs: true },
  { name: "mode", description: "Switch the permission mode: /mode <default|acceptEdits|plan|auto>", source: "h7", runs: true },
  { name: "resume", description: "Open another chat", source: "h7", runs: true },
  { name: "rename", description: "Name this chat in H7: /rename <name>", source: "h7", runs: true },
  { name: "pin", description: "Pin this chat to the top of the chat list (/unpin to undo)", source: "h7", runs: true },
  { name: "help", description: "Keys and commands", source: "h7", runs: true },
  { name: "quit", description: "Leave H7", source: "h7", runs: true },
  { name: "hello", description: "Say hello", source: "script", detail: "hello.luau", runs: true },
  { name: "pick", description: "Pick a fruit", source: "script", detail: "demo.luau", runs: true },
  { name: "status", description: "Toggle a footer segment", source: "script", detail: "demo.luau", runs: true },
  { name: "panel", description: "Toggle a panel", source: "script", detail: "demo.luau", runs: true },
]

interface Session {
  info: SessionInfo
  seq: number
  transcript: Event[]
  clients: Set<Connection>
  started: boolean
  /** Bumped to stop a running turn. */
  turn: number
  /** Approvals and questions waiting for a reply. */
  waiting: Map<string, (reply: ClientMessage) => void>
  /** Messages sent during a turn, each run as a turn of its own after it (also in `info.queued`), with their images. */
  queued: (Queued & { attachments: Attachment[] })[]
  /** The number the next queued message's id gets. */
  nextQueued: number
  /** The latest status and panel pieces, by kind and key, replayed on attach. */
  pieces: Map<string, UiPiece>
}

/** The capabilities the mock grants, as h7-server's `caps::ALL`. */
const CAPS = ["ui.screen", "ui.keys", "ui.list", "images", "errors.v2", "lanes"]

/** What a client without `errors.v2` is sent instead of a newer code, as the server's `ErrorCode::older`. */
function older(code: ErrorCode): ErrorCode {
  switch (code) {
    case "overloaded":
    case "deadline_exceeded":
    case "unavailable":
      return "busy"
    case "unauthorized":
    case "forbidden":
    case "cancelled":
    case "too_large":
      return "bad_request"
    case "unknown":
      return "internal"
    default:
      return code
  }
}

interface Connection {
  socket: Socket
  helloDone: boolean
  /** Its number, as `hello_ok` says (protocol 7). */
  id: number
  /** The protocol it speaks, and the capabilities it was granted. */
  protocol?: number
  caps?: string[]
  /** The one thread it is on. */
  on?: string
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

export class MockServer {
  /** As the server's: each mock server is a new one, so no id it gives was another's. */
  private static epochs = 0
  private readonly epoch = ++MockServer.epochs
  /** Connections made, for each one's number. */
  private connected = 0
  /** Every request received, in order. */
  readonly received: ClientMessage[] = []
  private server: NetServer | undefined
  private sessions = new Map<string, Session>()
  private picks = new Map<string, (value: unknown) => void>()
  /** Every `ui.key` request, in order. */
  readonly keys: Extract<ClientMessage, { type: "ui.key" }>[] = []
  private nextId = 1
  private connections = new Set<Connection>()
  private segments = new Set<string>()
  /** Requests answered this many ms late, by type: for races. */
  readonly slow = new Map<ClientMessage["type"], number>()
  /**
   * Events each coming attach plays in its thread right after its reply,
   * written in the same chunk as the reply (live events a client reads
   * together with it), first in first out.
   */
  readonly after: Event[][] = []
  onStop: (() => void) | undefined

  constructor(
    private script: Script,
    private options: { stepDelay?: number } = {},
  ) {}

  listen(address: string): Promise<void> {
    return new Promise((resolve, reject) => {
      this.server = createServer((socket) => this.connect(socket))
      this.server.once("error", reject)
      this.server.listen(address, () => resolve())
    })
  }

  close(): Promise<void> {
    for (const c of this.connections) c.socket.destroy()
    return new Promise((resolve) => (this.server ? this.server.close(() => resolve()) : resolve()))
  }

  /** Cuts every client off and keeps listening, sessions and all: as when the server lets a window go. */
  drop() {
    for (const c of this.connections) c.socket.destroy()
  }

  /** Forgets session `sessionId` and tells nobody: requests about it get `not_found`. */
  forget(sessionId: string) {
    this.sessions.delete(sessionId)
  }

  /** Plays one event in session `sessionId`, to its clients and its transcript. */
  play(sessionId: string, event: Event) {
    const s = this.sessions.get(sessionId)
    if (s) this.emit(s, event)
  }

  /** Changes a session's record, as a rename or pin on the server does. */
  record(sessionId: string, change: Partial<SessionInfo>) {
    const s = this.sessions.get(sessionId)
    if (s) this.update(s, change)
  }

  /** Tells every client a chat changed, open or not. */
  chatsChanged(chat: Chat) {
    for (const c of this.connections) this.write(c, { type: "chats_changed", chat })
  }

  /** Sends a plugin UI piece to every client. */
  ui(piece: UiPiece, sessionId?: string): string {
    const ui_id = `ui-${this.nextId++}`
    const message: ServerMessage = { type: "ui", ui_id, piece, ...(sessionId ? { session_id: sessionId } : {}) }
    for (const c of this.connections) this.write(c, message)
    return ui_id
  }

  private connect(socket: Socket) {
    const connection: Connection = { socket, helloDone: false, id: ++this.connected }
    this.connections.add(connection)
    const reader = new LineReader()
    socket.on("data", (chunk: Buffer) => {
      for (const line of reader.push(chunk)) void this.handle(connection, JSON.parse(line) as ClientMessage)
    })
    socket.on("error", () => {})
    socket.on("close", () => {
      this.connections.delete(connection)
      // As the server does: it leaves its thread, which ends if it was empty.
      this.leave(connection)
    })
  }

  private write(c: Connection, message: ServerMessage) {
    if (!c.socket.destroyed) c.socket.write(encode(this.forClient(c, message)))
  }

  /** `message` as `c` reads it: a protocol-6 client gets no queue in any record. */
  private forClient(c: Connection, message: ServerMessage): ServerMessage {
    if ((c.protocol ?? PROTOCOL) >= 7) return message
    const old = (info: SessionInfo) => recordFor(info, c.protocol)
    if (message.type === "sessions_changed") return { ...message, sessions: message.sessions.map(old) }
    if (message.type === "event" && message.event.kind === "session_updated") return { ...message, event: { ...message.event, session: old(message.event.session) } }
    if (message.type === "ok") {
      const result = message.result as { sessions?: SessionInfo[]; session?: SessionInfo } | undefined
      if (result?.sessions) return { ...message, result: { ...result, sessions: result.sessions.map(old) } }
      if (result?.session) return { ...message, result: { ...result, session: old(result.session) } }
    }
    return message
  }

  private ok(c: Connection, id: number, result: unknown = {}) {
    this.write(c, { type: "ok", id, result })
  }

  private error(c: Connection, id: number, code: ErrorCode, message: string) {
    // As the server does: a client without errors.v2 gets a code it knows.
    this.write(c, { type: "error", id, code: c.caps?.includes("errors.v2") ? code : older(code), message })
  }

  /** Changes the session's record and sends it whole, with a higher rev: to its clients, and to every client as news. */
  update(session: Session, change: Partial<SessionInfo>) {
    session.info = { ...session.info, ...change, rev: (session.info.rev ?? 0) + 1 }
    const event: Event = { kind: "session_updated", session: session.info }
    for (const c of session.clients) this.write(c, { type: "event", session_id: session.info.session_id, seq: session.seq, event })
    this.tell([session.info])
  }

  /** Lists the queue in the record as the server does: a long text by its start (UTF-8 bytes, within a budget for the thread), and none at all when it is empty. */
  private listQueue(s: Session) {
    s.info = { ...s.info }
    delete s.info.queued
    let left = QUEUED_BUDGET
    const queued = s.queued.map(({ attachments: _, ...q }): Queued => {
      const [start, bytes] = utf8Start(q.text, Math.min(left, QUEUED_PREVIEW))
      left -= bytes
      return start.length < q.text.length ? { ...q, text: start, cut: true } : q
    })
    this.update(s, queued.length > 0 ? { queued } : {})
  }

  /** Tells every client of sessions changed or removed, as the server does. */
  private tell(sessions: SessionInfo[], removed: string[] = []) {
    for (const c of this.connections) if (c.helloDone) this.write(c, { type: "sessions_changed", sessions, removed })
  }

  private emit(session: Session, event: Event) {
    session.seq++
    session.transcript.push(event)
    for (const c of session.clients) this.write(c, { type: "event", session_id: session.info.session_id, seq: session.seq, event })
  }

  private chats(cwd: string): (Chat & { transcript?: Event[] })[] {
    return (this.script.chats ?? []).map((chat) => ({ ...chat, cwd: chat.cwd.replace("$CWD", cwd) }))
  }

  private async handle(c: Connection, m: ClientMessage) {
    this.received.push(m)
    const late = this.slow.get(m.type)
    if (late) await sleep(late)
    if (m.type === "hello") {
      // As h7-server negotiates: the highest both speak, from 6 to 7.
      const spoken = Math.min(m.protocol, PROTOCOL)
      if (spoken < MIN_PROTOCOL || spoken < (m.min_protocol ?? m.protocol))
        return this.error(c, m.id, "protocol_mismatch", `the server speaks protocol ${MIN_PROTOCOL} to ${PROTOCOL}, not ${m.protocol}`)
      if (c.helloDone) return this.error(c, m.id, "bad_request", "already said hello")
      if (spoken >= 7 && !m.declaration) return this.error(c, m.id, "bad_request", "a protocol-7 hello needs a declaration")
      c.helloDone = true
      c.protocol = spoken
      const caps = spoken >= 7 ? CAPS.filter((cap) => (m.declaration?.caps ?? []).includes(cap)) : []
      c.caps = caps
      const limits = {
        max_line: 16 << 20, backlog: 4 << 20, max_backlog: 64 << 20,
        ...(caps.includes("lanes") ? { in_flight: 64, in_flight_bytes: 32 << 20 } : {}),
      }
      const v7 = spoken >= 7 ? { conn: c.id, ...(caps.length > 0 ? { caps } : {}), limits } : {}
      this.write(c, { type: "hello_ok", id: m.id, protocol: spoken, server_version: "0.1.0-mock", epoch: this.epoch, ...v7 })
      return this.write(c, { type: "sessions_changed", sessions: [...this.sessions.values()].map((x) => x.info), full: true })
    }
    if (!c.helloDone) return this.error(c, m.id, "bad_request", "say hello first")
    const session = "session_id" in m && m.session_id ? this.sessions.get(m.session_id) : undefined
    const needSession = () => {
      if (!session) this.error(c, m.id, "not_found", "no such session")
      return session
    }
    switch (m.type) {
      case "chats.list": {
        const chats = this.chats(m.cwd)
          .filter((chat) => m.scope === "all" || chat.cwd === m.cwd)
          .map(({ transcript: _, ...chat }) => chat)
        return this.ok(c, m.id, { chats })
      }
      case "session.open": {
        // As the server does: the thread by id, else the chat's, else a new one.
        if (session) return this.attach(c, m.id, session)
        const held = m.chat_id ? [...this.sessions.values()].find((x) => x.info.chat_id === m.chat_id) : undefined
        if (held) return this.attach(c, m.id, held)
        const stored = m.chat_id ? this.chats(m.cwd).find((chat) => chat.id === m.chat_id) : undefined
        if (m.chat_id && !stored) return this.error(c, m.id, "not_found", `no chat ${m.chat_id}`)
        const id = `s${this.epoch}-${this.nextId++}`
        const s: Session = {
          info: {
            session_id: id,
            rev: 0,
            title: stored?.name || stored?.title || "",
            pinned: stored?.pinned ?? false,
            ...(stored ? { chat_id: stored.id } : {}),
            cwd: stored?.cwd ?? m.cwd,
            model: this.script.model,
            mode: "default",
            busy: false,
            waiting: false,
            attached_clients: 0,
          },
          seq: 0,
          transcript: [...(stored?.transcript ?? [])],
          clients: new Set(),
          started: false,
          turn: 0,
          waiting: new Map(),
          queued: [],
          nextQueued: 1,
          pieces: new Map(),
        }
        this.sessions.set(id, s)
        return this.attach(c, m.id, s)
      }
      case "session.detach":
        if (!needSession()) return
        if (c.on === m.session_id) this.leave(c)
        return this.ok(c, m.id)
      case "session.close": {
        if (!needSession()) return
        const s = session!
        // Its turn ends with it: nothing more of it is sent, and nothing queued starts.
        s.turn++
        s.queued = []
        this.sessions.delete(m.session_id)
        for (const x of this.connections) if (x.on === m.session_id) x.on = undefined
        this.ok(c, m.id)
        // As the server does: the windows still on it hear it ended.
        s.seq++
        const ended: Event = { kind: "ended", reason: "the thread was closed" }
        for (const x of s.clients) if (x !== c) this.write(x, { type: "event", session_id: m.session_id, seq: s.seq, event: ended })
        return this.tell([], [m.session_id])
      }
      case "session.send":
        if (!needSession()) return
        if (session!.info.busy && session!.queued.length >= MAX_QUEUED) return this.error(c, m.id, "busy", `${MAX_QUEUED} messages wait already: send or withdraw one first`)
        if (session!.info.busy && queuedSize(m.text, (m.attachments ?? []).filter((a) => a.kind === "image")) > MAX_ITEM) {
          return this.error(c, m.id, "too_large", "the message is too long to queue (over 15 MiB with its images)")
        }
        this.ok(c, m.id)
        // As the server does: a message sent during a turn waits for it to end.
        if (session!.info.busy) {
          const attachments = (m.attachments ?? []).filter((a) => a.kind === "image")
          const images = attachments.length
          // As the server does: it goes ahead of the messages that wait.
          const waiting = session!.queued.findIndex((q) => q.waits)
          const item = { id: `q${session!.nextQueued++}`, rev: 1, text: m.text, ...(images > 0 ? { images } : {}), attachments }
          session!.queued.splice(waiting < 0 ? session!.queued.length : waiting, 0, item)
          this.listQueue(session!)
          this.emit(session!, { kind: "notice", text: "Queued: this message is sent when the current turn ends.", level: "info" })
          return
        }
        return this.runTurn(session!, m.text)
      case "session.queue": {
        if (!needSession()) return
        // As the server does: a change names the rev it saw.
        const s = session!
        const at = s.queued.findIndex((q) => q.id === m.item)
        if (at < 0) return this.error(c, m.id, "not_found", `no queued message ${m.item}: it was sent or withdrawn`)
        const item = s.queued[at]!
        if (item.rev !== m.rev) return this.error(c, m.id, "bad_request", `queued message ${m.item} changed (rev ${item.rev}, not ${m.rev}): look again`)
        const op = m.op
        if (op.kind === "get") return this.ok(c, m.id, { rev: item.rev, text: item.text, ...(item.attachments.length > 0 ? { attachments: item.attachments } : {}) })
        if (op.kind === "edit" && queuedSize(op.text, item.attachments) > MAX_ITEM) {
          return this.error(c, m.id, "too_large", "the message is too long to queue (over 15 MiB with its images)")
        }
        if (op.kind === "edit") s.queued[at] = { ...item, rev: item.rev + 1, text: op.text }
        else s.queued.splice(at, 1)
        if (op.kind === "move") s.queued.splice(Math.min(op.to, s.queued.length), 0, item)
        if (op.kind === "send_now") {
          // As the server does: "send now" goes on with a paused queue.
          for (const q of s.queued) delete q.waits
          delete item.waits
          if (s.info.busy) {
            s.queued.unshift(item)
            this.emit(s, { kind: "notice", text: "It goes next: this CLI cannot take a message in the middle of a turn, so it is sent when this turn ends.", level: "info" })
          }
        }
        this.ok(c, m.id)
        this.listQueue(s)
        if (op.kind === "send_now" && !s.info.busy) void this.runTurn(s, item.text)
        return
      }
      case "session.approve":
      case "session.answer": {
        if (!needSession()) return
        const waiter = session!.waiting.get(m.request_id)
        if (!waiter) return this.error(c, m.id, "not_found", "nothing waits for that")
        session!.waiting.delete(m.request_id)
        this.ok(c, m.id)
        // As the server does: an answered ask leaves the transcript, and every window hears it.
        session!.transcript = session!.transcript.filter(
          (e) => !((e.kind === "approval_needed" || e.kind === "question") && e.request_id === m.request_id),
        )
        this.emit(session!, { kind: "approval_resolved", request_id: m.request_id })
        return waiter(m)
      }
      case "session.interrupt":
        if (!needSession()) return
        this.ok(c, m.id)
        if (session!.info.busy) {
          // As the server does: Esc means stop, so the queued messages wait.
          if (session!.queued.length > 0) {
            for (const q of session!.queued) q.waits = true
            this.listQueue(session!)
            this.emit(session!, { kind: "notice", text: "Stopped: the queued messages wait. Send one now to go on.", level: "info" })
          }
          this.endTurn(session!, true)
        }
        return
      case "session.set_model":
      case "session.set_mode":
        if (!needSession()) return
        if (m.type === "session.set_model") session!.info.model = m.model
        else session!.info.mode = m.mode
        this.ok(c, m.id)
        return this.status(session!)
      case "session.agent": {
        if (!needSession()) return
        const agent = [...session!.transcript].reverse().find((e) => e.kind === "agent" && e.agent.id === m.agent_id)
        if (!agent || agent.kind !== "agent") return this.error(c, m.id, "not_found", "no such agent")
        const events = session!.transcript.flatMap((e) => (e.kind === "agent_event" && e.agent_id === m.agent_id ? [e.event] : []))
        return this.ok(c, m.id, { agent: agent.agent, events, next: events.length })
      }
      case "sessions.list":
        return this.ok(c, m.id, { sessions: [...this.sessions.values()].map((s) => s.info) })
      case "commands.list":
        return this.ok(c, m.id, { commands: [...BUILTINS, ...(this.script.commands ?? [])] })
      case "command.run":
        if (this.script.busy?.includes(m.name)) return this.error(c, m.id, "busy", `/${m.name} got no answer from the plugins in time; try again`)
        return this.ok(c, m.id, { handled: await this.command(c, m.name, m.args, session) })
      case "ui.reply": {
        const resolve = this.picks.get(m.ui_id)
        this.picks.delete(m.ui_id)
        this.ok(c, m.id)
        return resolve?.(m.value)
      }
      case "ui.form.reply":
        return this.ok(c, m.id)
      case "ui.load":
        return this.ok(c, m.id, { pieces: (this.script.ui ?? []).map((piece, i) => ({ ui_id: `l${i}`, piece })) })
      case "ui.key": {
        this.keys.push(m)
        const shown = this.script.keys?.[m.view ? `${m.view}:${m.key}` : m.key]
        for (const piece of shown ?? []) {
          this.write(c, { type: "ui", ui_id: `k${this.keys.length}`, ...(m.session_id ? { session_id: m.session_id } : {}), piece })
        }
        return this.ok(c, m.id, { handled: shown !== undefined })
      }
      case "backends.list":
        return this.ok(c, m.id, { backends: [{ id: "claude", name: "Claude Code", enabled: true, experimental: false }] })
      case "server.stop":
        // As the server does: every window hears it stops on purpose.
        for (const x of this.connections) this.write(x, { type: "server_stopping" })
        this.ok(c, m.id)
        await this.close()
        return this.onStop?.()
    }
  }

  /**
   * Puts `c` on `s`, as the server does: it leaves the thread it was on
   * (which ends if nobody used it), then gets the reply and the thread's
   * status and panel pieces. On it already: the reply alone, with no
   * transcript. `after`, given before the reply goes, is written in the
   * same chunk right after it (a test's live events).
   */
  private attach(c: Connection, id: number, s: Session) {
    const again = c.on === s.info.session_id
    const left = again ? undefined : c.on
    if (!again) {
      c.on = s.info.session_id
      s.clients.add(c)
      s.info = { ...s.info, attached_clients: s.clients.size, rev: (s.info.rev ?? 0) + 1 }
    }
    // As the server does: the reply and the session's pieces leave together,
    // so a client reads them in one chunk.
    const transcript = again ? [] : [...s.transcript]
    const lines: ServerMessage[] = [{ type: "ok", id, result: { session: s.info, transcript, more: false, seq: s.seq } }]
    if (!again) {
      for (const piece of s.pieces.values()) {
        lines.push({ type: "ui", ui_id: `ui-${this.nextId++}`, session_id: s.info.session_id, piece })
      }
    }
    lines.push(...(this.after.shift() ?? []).map((event) => this.played(s, event, c)))
    if (!c.socket.destroyed) c.socket.write(lines.map((line) => encode(this.forClient(c, line))).join(""))
    if (!again) this.tell([s.info])
    // After the reply, as the server does.
    if (left !== undefined) this.leave(c, left)
  }

  /** Takes `c` off its thread (or `from`); the thread ends if it was its last window and nobody used it. True if it ended. */
  private leave(c: Connection, from = c.on): boolean {
    const s = from === undefined ? undefined : this.sessions.get(from)
    if (c.on === from) c.on = undefined
    if (!s || !s.clients.delete(c)) return false
    const used = s.info.chat_id !== undefined || s.info.busy || s.info.waiting || s.transcript.some((e) => e.kind === "user")
    if (s.clients.size === 0 && !used) {
      this.sessions.delete(s.info.session_id)
      this.tell([], [s.info.session_id])
      return true
    }
    this.update(s, { attached_clients: s.clients.size })
    return false
  }

  /** Plays `event` in `s` for its transcript and its clients but `to`; the message, for `to`. */
  private played(s: Session, event: Event, to: Connection): ServerMessage {
    s.seq++
    s.transcript.push(event)
    const message: ServerMessage = { type: "event", session_id: s.info.session_id, seq: s.seq, event }
    for (const x of s.clients) if (x !== to) this.write(x, message)
    return message
  }

  /** A status or panel piece: kept for later clients and sent to all the session's clients. */
  private sessionPiece(s: Session, piece: Extract<UiPiece, { kind: "status" | "panel" }>) {
    s.pieces.set(`${piece.kind}:${piece.key}`, piece)
    const message: ServerMessage = { type: "ui", ui_id: `ui-${this.nextId++}`, session_id: s.info.session_id, piece }
    for (const client of s.clients) this.write(client, message)
  }

  private status(s: Session) {
    this.emit(s, { kind: "status", model: s.info.model, mode: s.info.mode, busy: s.info.busy })
  }

  /** What `builtin.luau` and the demo scripts would do. */
  private async command(c: Connection, name: string, args: string, session: Session | undefined): Promise<boolean> {
    const notice = (text: string) => this.ui({ kind: "notice", text, level: "info" })
    const action = (name: "resume" | "help" | "quit" | "clear_screen") => this.ui({ kind: "action", name })
    switch (name) {
      case "clear":
        action("clear_screen")
        return true
      case "resume":
      case "help":
      case "quit":
        action(name)
        return true
      case "model":
      case "mode":
        if (!session) return true
        if (!args) notice(name === "model" ? `model: ${session.info.model ?? "the default"}` : `permission mode: ${session.info.mode}`)
        else {
          if (name === "model") session.info.model = args
          else session.info.mode = args
          this.status(session)
        }
        return true
      case "rename":
      case "pin":
      case "unpin":
        notice(session?.info.chat_id ? `${name}: done` : "send a message first: the chat has no id yet")
        return true
      case "hello":
        notice("Hello from hello.luau")
        return true
      case "pick": {
        const options = [{ label: "Apple", description: "crisp" }, { label: "Banana" }, { label: "Cherry", description: "small", current: true }]
        const id = this.ui({ kind: "pick", title: "Pick a fruit", options })
        this.picks.set(id, (value) => {
          const label = typeof value === "number" ? options[value]?.label : undefined
          notice(label ? `you picked ${label}` : "nothing picked")
        })
        return true
      }
      case "status": {
        const on = !this.segments.delete("demo")
        if (on) this.segments.add("demo")
        const piece = { kind: "status" as const, key: "demo", text: on ? "demo on" : "", style: { fg: "green" as const } }
        if (session) this.sessionPiece(session, piece)
        else this.ui(piece)
        return true
      }
      case "panel": {
        const on = !this.segments.delete("panel")
        if (on) this.segments.add("panel")
        const lines = on ? [[{ text: "build " }, { text: "passing", style: { fg: "green" as const, bold: true } }], [{ text: "3 tests", style: { dim: true } }]] : []
        const piece = { kind: "panel" as const, key: "demo", title: "CI", lines }
        if (session) this.sessionPiece(session, piece)
        else this.ui(piece)
        return true
      }
      default:
        return false
    }
  }

  private turnFor(text: string): Turn | undefined {
    const turns = this.script.turns
    return turns.find((t) => t.match !== undefined && new RegExp(t.match, "i").test(text)) ?? turns.find((t) => t.match === undefined)
  }

  private async runTurn(s: Session, text: string) {
    const turn = ++s.turn
    const wasBusy = s.info.busy
    s.info.busy = true
    this.emit(s, { kind: "user", text })
    // As the server does: before a name, the first message is the title.
    // Busy is in a record of its own rev: one that said idle is not left standing.
    if (!s.info.title) this.update(s, { title: text.split("\n").find((l) => l.trim())?.trim() ?? "" })
    else if (!wasBusy) this.update(s, {})
    this.status(s)
    if (!s.started) {
      s.started = true
      s.info.chat_id ??= `chat-${s.info.session_id}`
      this.emit(s, {
        kind: "started",
        session_id: s.info.chat_id,
        model: s.info.model ?? "claude",
        cwd: s.info.cwd,
        tools: [],
        mcp_servers: [],
        slash_commands: [],
      })
    }
    const started = Date.now()
    const play = async (steps: Step[]): Promise<boolean> => {
      for (const step of steps) {
        if (s.turn !== turn) return false
        if ("delay" in step) {
          await sleep(step.delay)
          continue
        }
        await sleep(this.options.stepDelay ?? 0)
        if (s.turn !== turn) return false
        let event = step.event
        // Agent times in a script count from the turn's start.
        if (event.kind === "agent" && event.agent.started_at < 1e12) {
          const at = (ms: number) => started + ms
          event = { ...event, agent: { ...event.agent, started_at: at(event.agent.started_at), ended_at: event.agent.ended_at === undefined ? undefined : at(event.agent.ended_at) } }
        }
        this.emit(s, event)
        if (event.kind === "approval_needed" || event.kind === "question") {
          const asked = new Promise<ClientMessage>((resolve) => s.waiting.set(event.request_id, resolve))
          // What it asks, as the server says it: `Tool arg`, or the first question.
          const asks = event.kind === "question" ? event.questions[0]?.question : `${event.tool} ${mockArg(event.input)}`.trim()
          this.update(s, { waiting: true, asks: asks?.slice(0, 80) })
          const reply = await asked
          this.update(s, { waiting: s.waiting.size > 0, asks: s.waiting.size > 0 ? s.info.asks : undefined })
          if (s.turn !== turn) return false
          if (reply.type === "session.approve" && reply.decision === "deny") {
            await play(step.denied ?? [{ event: { kind: "text", text: "OK, I won't." } }])
            return false
          }
        }
      }
      return true
    }
    const steps = this.turnFor(text)?.steps ?? [{ event: { kind: "text", text: "(no scripted reply)" } }]
    const cwd = JSON.stringify(s.info.cwd).slice(1, -1)
    await play(JSON.parse(JSON.stringify(steps).replaceAll("$CWD", cwd)) as Step[])
    if (s.turn === turn) this.endTurn(s, false)
  }

  private endTurn(s: Session, interrupted: boolean) {
    s.turn++
    for (const request_id of s.waiting.keys()) this.emit(s, { kind: "approval_cancelled", request_id })
    if (s.waiting.size > 0) {
      s.waiting.clear()
      this.update(s, { waiting: false })
    }
    if (interrupted) this.emit(s, { kind: "notice", text: "interrupted", level: "info" })
    this.emit(s, { kind: "turn_ended", usage: {}, cost_usd: 0.01, duration_ms: 1200, context_used: 8000, context_window: 200000 })
    s.info.busy = false
    this.status(s)
    // The next queued message, as the server sends it once a turn ends.
    const next = s.queued[0]?.waits ? undefined : s.queued.shift()
    if (next !== undefined) {
      // Busy again in the record that drops it from the queue: no rev says both.
      s.info.busy = true
      this.listQueue(s)
      void this.runTurn(s, next.text)
    } else {
      // Idle, at a higher rev than any that said busy.
      this.update(s, { busy: false })
    }
  }
}

/** A tool input's main argument, roughly as the server's `action` gives it. */
function mockArg(input: unknown): string {
  if (typeof input !== "object" || input === null) return ""
  const fields = input as Record<string, unknown>
  const arg = fields.command ?? fields.file_path ?? fields.pattern ?? fields.path ?? ""
  return typeof arg === "string" ? arg.split("\n")[0]! : ""
}
