// A connection to h7-server: requests answered by `id`, and the stream of
// events and plugin UI pieces. The transport opened it and said hello.

import type {
  AgentResult,
  BackendsListResult,
  ChatsListResult,
  ClientMessage,
  CommandRunResult,
  CommandsListResult,
  ErrorCode,
  Event,
  QueueGetResult,
  SendResult,
  ServerMessage,
  SessionResult,
  SessionsListResult,
  UiKeyResult,
  UiLoadResult,
  ViewEventResult,
} from "../protocol"
import { declared } from "./declare"
import { encode } from "./lines"
import type { OpenTransport, Transport } from "./transport"

/**
 * The H7 version. vite.config.ts sets it from the workspace Cargo.toml;
 * an unbuilt page (the tests) says "dev".
 */
export const CLIENT_VERSION: string = process.env.H7_BUILD_VERSION ?? "dev"

/**
 * Why a transport did not open: `protocol_mismatch` is a server of another
 * version, `not_ours` one that does not know the home's key, `denied` a pipe
 * or socket this user may not open.
 */
export type OpenErrorKind = "nothing_listens" | "protocol_mismatch" | "not_ours" | "denied" | "failed"

/** A connection that did not open. */
export class OpenError extends Error {
  constructor(
    readonly kind: OpenErrorKind,
    message: string,
  ) {
    super(message)
  }
}

type Omit_<T, K extends keyof T> = T extends unknown ? Omit<T, K> : never

/** A request as the caller writes it: the client adds the `id`. */
export type Request = Omit_<Exclude<ClientMessage, { type: "hello" }>, "id">
export type EventMessage = Extract<ServerMessage, { type: "event" }>
export type UiMessage = Extract<ServerMessage, { type: "ui" }>
export type ChatsChangedMessage = Extract<ServerMessage, { type: "chats_changed" }>
export type SessionsChangedMessage = Extract<ServerMessage, { type: "sessions_changed" }>
export type ViewMessage = Extract<ServerMessage, { type: "view.mount" | "view.patch" | "view.unmount" }>
export type Opened = SessionResult

/** What each request's `ok` reply carries. */
export interface Results {
  "chats.list": ChatsListResult
  "session.open": SessionResult
  "session.detach": Record<string, never>
  "session.close": Record<string, never>
  /** A `SendResult` when the request has a `send_id`. */
  "session.send": Record<string, never> | SendResult
  "session.chip_remove": Record<string, never>
  "session.approve": Record<string, never>
  "session.answer": Record<string, never>
  "session.seen": Record<string, never>
  "session.interrupt": Record<string, never>
  /** `QueueGetResult` for `get`; empty otherwise. */
  "session.queue": QueueGetResult | Record<string, never>
  "session.set_model": Record<string, never>
  "session.set_mode": Record<string, never>
  "session.agent": AgentResult
  "sessions.list": SessionsListResult
  "commands.list": CommandsListResult
  "command.run": CommandRunResult
  "ui.reply": Record<string, never>
  "ui.form.reply": Record<string, never>
  "ui.load": UiLoadResult
  "ui.key": UiKeyResult
  "server.stop": Record<string, never>
  "server.update_ready": Record<string, never>
  "backends.list": BackendsListResult
  "debug.tap": Record<string, never>
  "debug.untap": { tapping: boolean }
  "debug.state": Record<string, unknown>
  "view.event": ViewEventResult
  "view.resync": Record<string, never>
  "view.size": Record<string, never>
  "clipboard.reply": Record<string, never>
  "window.state": Record<string, never>
}

/** The codes this build knows; a newer server's other code is `internal`. */
const CODES: ReadonlySet<string> = new Set<ErrorCode>([
  "protocol_mismatch",
  "bad_request",
  "not_found",
  "busy",
  "claude_failed",
  "internal",
  "unauthorized",
  "forbidden",
  "overloaded",
  "deadline_exceeded",
  "cancelled",
  "too_large",
  "unavailable",
])

/** The code a client acts on: one it knows, else `internal`. */
export function knownCode(code: string): ErrorCode {
  return CODES.has(code) ? (code as ErrorCode) : "internal"
}

/** An `error` reply. */
export class ServerError extends Error {
  readonly code: ErrorCode
  constructor(
    code: string,
    message: string,
    /** errors.v2: the same request may work if sent again (after `afterMs`). */
    readonly retry = false,
    readonly afterMs?: number,
    readonly details?: unknown,
  ) {
    super(message)
    this.code = knownCode(code)
  }
}

/**
 * Called with a `session.open` reply as soon as it is
 * read (its last transcript part, for a long one), before the next message
 * is: so what follows the reply on the wire is taken in after it.
 */
export type Attached = (reply: SessionResult) => void

type Pending = {
  resolve: (result: unknown) => void
  reject: (error: Error) => void
  attached?: Attached
  /** The request as sent, to send again when the server was too busy. */
  message: ClientMessage
  /** How often the server refused it as `overloaded`. */
  refusals: number
}

/**
 * How many requests the server queues for a window without lanes
 * (h7-server's IN_FLIGHT). The client writes no more than this ahead of
 * their replies, so the queue does not overflow and its order holds.
 */
export const IN_FLIGHT = 64

/** How often one request is sent again after `overloaded` before it fails. */
export const MAX_REFUSALS = 25

/** Requests the server answers outside its queue: they never wait behind it. */
function unqueued(message: ClientMessage): boolean {
  return message.type === "chats.list"
}

export class Client {
  /** The transport's hello was request 1. */
  private nextId = 2
  private pending = new Map<number, Pending>()
  /** Queued requests on the wire without a reply, by id. */
  private queued = new Set<number>()
  /** Requests not yet written, in order: behind a full queue or a refused request. */
  private outbox: ClientMessage[] = []
  /** Requests the server refused as `overloaded` and that have no reply yet: later ones wait. */
  private held = new Set<number>()
  /** Refused requests waiting for `retryTimer` to go again. */
  private refused: number[] = []
  private retryTimer: ReturnType<typeof setTimeout> | undefined
  /**
   * Session and agent replies whose earlier events are still coming, by
   * request id; `key` is the list they go before (`transcript` or `events`).
   */
  private assembling = new Map<number, { result: Record<string, unknown>; key: "transcript" | "events"; earlier: Event[] }>()
  private eventHandlers: ((message: EventMessage) => void)[] = []
  private uiHandlers: ((message: UiMessage) => void)[] = []
  private chatsHandlers: ((message: ChatsChangedMessage) => void)[] = []
  private sessionsHandlers: ((message: SessionsChangedMessage) => void)[] = []
  private viewHandlers: ((message: ViewMessage) => void)[] = []
  /** Views mounted before anyone listened: they come right after hello. */
  private viewsHeld: ViewMessage[] = []
  /** What was said of the sessions before anyone listened: the list comes right after hello. */
  private sessionsHeld: SessionsChangedMessage[] = []
  private closeHandlers: ((error?: Error) => void)[] = []
  private closed = false
  /** Whether the connection has ended (closed here, or by the server). */
  get isClosed(): boolean {
    return this.closed
  }
  readonly serverVersion: string
  /** The server's epoch, as `hello_ok` says: each new server has a higher one. */
  readonly serverEpoch: number
  /** The protocol the connection speaks, as `hello_ok` says. */
  readonly protocol: number
  /** The connection's number in the server's log. */
  readonly conn: number | undefined
  /** The capabilities the server granted, as `hello_ok` says: none from an older server. */
  readonly caps: string[]
  /** The server said it stops on purpose (`h7 stop`), not because it failed. */
  stopping = false

  private constructor(private transport: Transport) {
    const { hello } = transport
    this.serverVersion = hello.server_version
    this.serverEpoch = hello.epoch
    this.protocol = hello.protocol
    this.conn = hello.conn
    this.caps = Array.isArray(hello.caps) ? hello.caps : []
  }

  /** Opens a connection with `open`, which says hello for this client. */
  static async connect(open: OpenTransport): Promise<Client> {
    // The transport calls no handler before `open` has resolved, so the client is there by then.
    let client: Client | undefined
    const transport = await open(declared(), {
      message: (message) => client?.receive(message),
      closed: (error) => client?.shut(error),
    })
    client = new Client(transport)
    return client
  }

  /** Sends a request; `attached` takes a session reply in wire order (see `Attached`). */
  request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]> {
    const message = { ...request, id: this.nextId++ } as ClientMessage
    return this.send(message, attached) as Promise<Results[R["type"]]>
  }

  onEvent(handler: (message: EventMessage) => void) {
    this.eventHandlers.push(handler)
  }

  onUi(handler: (message: UiMessage) => void) {
    this.uiHandlers.push(handler)
  }

  /** A chat was renamed or (un)pinned, open or not. */
  onChats(handler: (message: ChatsChangedMessage) => void) {
    this.chatsHandlers.push(handler)
  }

  /** Sessions added, changed or removed, any window's; what came before is handed on at once. */
  onSessions(handler: (message: SessionsChangedMessage) => void) {
    this.sessionsHandlers.push(handler)
    const held = this.sessionsHeld
    this.sessionsHeld = []
    held.forEach((message) => handler(message))
  }

  /** Plugin views mounted, patched and unmounted (protocol 8); what came before anyone listened is handed on at once. */
  onView(handler: (message: ViewMessage) => void) {
    this.viewHandlers.push(handler)
    const held = this.viewsHeld
    this.viewsHeld = []
    held.forEach((message) => handler(message))
  }

  onClose(handler: (error?: Error) => void) {
    this.closeHandlers.push(handler)
  }

  close() {
    this.transport.close()
    this.shut()
  }

  private send(message: ClientMessage, attached?: Attached): Promise<unknown> {
    if (this.closed) return Promise.reject(new Error("the server connection is closed"))
    return new Promise((resolve, reject) => {
      this.pending.set(message.id, { resolve, reject, attached, message, refusals: 0 })
      if (unqueued(message)) return void this.transport.send(encode(message))
      if (this.held.size > 0 || this.outbox.length > 0 || this.queued.size >= IN_FLIGHT) return void this.outbox.push(message)
      this.write(message)
    })
  }

  /** Writes a queued request and counts it as in the server's queue. */
  private write(message: ClientMessage) {
    this.queued.add(message.id)
    this.transport.send(encode(message))
  }

  /** Writes what waits, in order, while nothing refused is unanswered and the queue has room. */
  private pump() {
    if (this.closed) return
    while (this.held.size === 0 && this.outbox.length > 0 && this.queued.size < IN_FLIGHT) {
      const message = this.outbox.shift()!
      if (this.pending.has(message.id)) this.write(message)
    }
  }

  /**
   * The server's queue was full: send `id` again after `afterMs`, and hold
   * every later request until it has its reply, so they run in order.
   */
  private refuse(id: number, afterMs: number | undefined): boolean {
    const pending = this.pending.get(id)
    if (!pending || unqueued(pending.message) || pending.refusals >= MAX_REFUSALS) return false
    pending.refusals++
    this.queued.delete(id)
    this.held.add(id)
    this.refused.push(id)
    if (this.retryTimer === undefined) {
      this.retryTimer = setTimeout(() => {
        this.retryTimer = undefined
        const again = this.refused.sort((a, b) => a - b)
        this.refused = []
        if (this.closed) return
        for (const each of again) {
          const waiting = this.pending.get(each)
          if (waiting) this.write(waiting.message)
        }
      }, afterMs ?? 200)
    }
    return true
  }

  private receive(message: ServerMessage) {
    switch (message.type) {
      case "event":
        return this.eventHandlers.forEach((handler) => handler(message))
      case "ui":
        return this.uiHandlers.forEach((handler) => handler(message))
      case "chats_changed":
        return this.chatsHandlers.forEach((handler) => handler(message))
      case "sessions_changed":
        if (this.sessionsHandlers.length === 0) return void this.sessionsHeld.push(message)
        return this.sessionsHandlers.forEach((handler) => handler(message))
      case "server_stopping":
        this.stopping = true
        return
      case "view.mount":
      case "view.patch":
      case "view.unmount":
        if (this.viewHandlers.length === 0) return void this.viewsHeld.push(message)
        return this.viewHandlers.forEach((handler) => handler(message))
      case "ok": {
        const result = (message.result ?? {}) as Partial<SessionResult>
        // A long transcript (or agent): its earlier events follow in `transcript` messages.
        if (result.more && this.pending.has(message.id)) {
          const key = Array.isArray(result.transcript) ? "transcript" : "events"
          this.assembling.set(message.id, { result: result as Record<string, unknown>, key, earlier: [] })
          return
        }
        return this.settle(message.id, (p) => {
          if (result.session) p.attached?.(result as SessionResult)
          p.resolve(result)
        })
      }
      case "transcript": {
        const parts = this.assembling.get(message.id)
        if (!parts) return
        parts.earlier.push(...message.events)
        if (!message.last) return
        this.assembling.delete(message.id)
        const whole = parts.earlier.concat((parts.result[parts.key] as Event[] | undefined) ?? [])
        const result = { ...parts.result, [parts.key]: whole, more: false }
        return this.settle(message.id, (p) => {
          if (parts.key === "transcript") p.attached?.(result as unknown as SessionResult)
          p.resolve(result)
        })
      }
      case "error": {
        const error = new ServerError(message.code, message.message, message.retry ?? false, message.after_ms, message.details)
        if (message.id !== undefined && error.code === "overloaded" && error.retry && this.refuse(message.id, message.after_ms)) return
        if (message.id !== undefined) return this.settle(message.id, (p) => p.reject(error))
        // A line the server could not read, so it has no id. With one request waiting, it was that one.
        if (this.pending.size === 1) return this.settle([...this.pending.keys()][0]!, (p) => p.reject(error))
        return
      }
    }
  }

  private settle(id: number, how: (pending: Pending) => void) {
    const pending = this.pending.get(id)
    if (!pending) return
    this.pending.delete(id)
    this.queued.delete(id)
    this.held.delete(id)
    how(pending)
    this.pump()
  }

  private shut(error?: Error) {
    if (this.closed) return
    this.closed = true
    const reason = error ?? new Error("the server closed the connection")
    for (const pending of this.pending.values()) pending.reject(reason)
    this.pending.clear()
    this.assembling.clear()
    this.queued.clear()
    this.held.clear()
    this.outbox = []
    this.refused = []
    clearTimeout(this.retryTimer)
    this.retryTimer = undefined
    this.closeHandlers.forEach((handler) => handler(error))
  }
}
