// One WebSocket to the `h7 web` gateway, speaking the server protocol: the
// hello, requests answered by `id`, and the stream of events and UI pieces.
// Each WebSocket text message is exactly one protocol message (JSON, no
// newline); the gateway passes them to and from h7-server unchanged, but
// adds the hello's nonce and checks the server's proof itself (see
// docs/design/web-client.md). Reconnecting is ./connection.ts's job.

import {
  type AgentResult,
  type BackendsListResult,
  type ChatsListResult,
  type ClientDeclaration,
  type ClientMessage,
  type CommandRunResult,
  type CommandsListResult,
  type ErrorCode,
  type Event,
  MIN_PROTOCOL,
  PROTOCOL,
  type ServerMessage,
  type SessionResult,
  type SessionsListResult,
  type UiKeyResult,
  type UiLoadResult,
} from "../protocol"

/** The H7 version the build says; "dev" unbuilt. */
export const CLIENT_VERSION: string = (import.meta.env?.VITE_H7_VERSION as string | undefined) ?? "dev"

/** The WebSocket subprotocol of this contract; the token rides as a second one. */
export const SUBPROTOCOL = "h7.v1"
export const TOKEN_PREFIX = "h7.token."

/** Close codes the gateway uses (docs/design/web-client.md, "Errors"). */
export const CLOSE = {
  /** h7-server closed the connection (it stopped or restarted): reconnect. */
  serverClosed: 4000,
  /** The first message was not a hello, or a second hello came. */
  notHello: 4001,
  /** The gateway could not reach or start h7-server: reconnect, slower. */
  unreachable: 4500,
  /** The program on the pipe did not prove it is our h7-server. */
  proof: 4502,
  /** A message was over the gateway's 16 MiB limit (the WebSocket "message too big"). */
  tooBig: 1009,
} as const

/** Said when the gateway refused a message as too large. */
export const TOO_BIG = "a message was too large to send (over 16 MB); it was not sent"

/** What this client understands (the hello's declaration). Not ui.screen, ui.keys or ui.list: those are the TUI's. */
export const CAPS = ["errors.v2", "ui.form", "images"]

/** How long opening the socket and saying hello may take. */
export const HANDSHAKE_MS = 15_000

type Omit_<T, K extends keyof T> = T extends unknown ? Omit<T, K> : never

/** A request as the caller writes it: the client adds the `id`. */
export type Request = Omit_<Exclude<ClientMessage, { type: "hello" }>, "id">
export type EventMessage = Extract<ServerMessage, { type: "event" }>
export type UiMessage = Extract<ServerMessage, { type: "ui" }>
export type ChatsChangedMessage = Extract<ServerMessage, { type: "chats_changed" }>
export type SessionsChangedMessage = Extract<ServerMessage, { type: "sessions_changed" }>

/** What each request's `ok` reply carries. */
export interface Results {
  "chats.list": ChatsListResult
  "session.open": SessionResult
  "session.detach": Record<string, never>
  "session.close": Record<string, never>
  "session.send": Record<string, never>
  "session.approve": Record<string, never>
  "session.answer": Record<string, never>
  "session.interrupt": Record<string, never>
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
  "backends.list": BackendsListResult
  "debug.tap": Record<string, never>
  "debug.untap": { tapping: boolean }
  "debug.state": Record<string, unknown>
}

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

/** An `error` reply. A code this build does not know is `internal`. */
export class ServerError extends Error {
  readonly code: ErrorCode
  constructor(
    code: string,
    message: string,
    readonly retry = false,
    readonly afterMs?: number,
    readonly details?: unknown,
  ) {
    super(message)
    this.code = CODES.has(code) ? (code as ErrorCode) : "internal"
  }
}

/** Why the socket closed: the WebSocket close code and reason. */
export interface Closed {
  code: number
  reason: string
}

/** The part of a WebSocket this client uses: the browser's, or a test's. */
export interface Socket {
  readonly protocol: string
  send(data: string): void
  close(code?: number, reason?: string): void
  addEventListener(type: "open", listener: () => void): void
  addEventListener(type: "message", listener: (event: { data: unknown }) => void): void
  addEventListener(type: "close", listener: (event: { code: number; reason: string }) => void): void
  addEventListener(type: "error", listener: () => void): void
}

export type SocketFactory = (url: string, protocols: string[]) => Socket

const browserSocket: SocketFactory = (url, protocols) => new WebSocket(url, protocols) as unknown as Socket

type Pending = { resolve: (result: unknown) => void; reject: (error: Error) => void }

export interface ConnectOptions {
  /** ws://host/ws */
  url: string
  /** The gateway's per-run token. */
  token: string
  /** Who this client is; `declaration()` by default. */
  declaration?: ClientDeclaration
  socket?: SocketFactory
  handshakeMs?: number
}

let instance: string | undefined

/** One id for this page, kept across its reconnects. */
function pageInstance(): string {
  if (!instance) {
    const bytes = new Uint8Array(8)
    globalThis.crypto.getRandomValues(bytes)
    instance = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("")
  }
  return instance
}

/** This page as a protocol-7 client of kind `web`. */
export function declaration(): ClientDeclaration {
  const agent = typeof navigator === "undefined" ? "" : navigator.userAgent
  const os = /Windows/.test(agent) ? "windows" : /Mac OS/.test(agent) ? "macos" : /Linux/.test(agent) ? "linux" : "unknown"
  return {
    kind: "web",
    name: "h7-web",
    version: CLIENT_VERSION.slice(0, 64) || "dev",
    platform: { os, arch: "unknown", runtime: "browser" },
    caps: CAPS,
    instance: pageInstance(),
  }
}

export class Client {
  private nextId = 1
  private pending = new Map<number, Pending>()
  /** Session and agent replies whose earlier events are still coming, by request id. */
  private assembling = new Map<number, { result: Record<string, unknown>; key: "transcript" | "events"; earlier: Event[] }>()
  private eventHandlers: ((message: EventMessage) => void)[] = []
  private uiHandlers: ((message: UiMessage) => void)[] = []
  private chatsHandlers: ((message: ChatsChangedMessage) => void)[] = []
  private sessionsHandlers: ((message: SessionsChangedMessage) => void)[] = []
  /** What was said of the sessions before anyone listened: the list comes right after hello. */
  private sessionsHeld: SessionsChangedMessage[] = []
  private closeHandlers: ((closed: Closed) => void)[] = []
  private closed: Closed | undefined
  serverVersion = ""
  /** Each new server has a higher one: a reconnect to another epoch is a restarted server. */
  serverEpoch = 0
  protocol = 0
  caps: string[] = []
  /** The server said it stops on purpose (`h7 stop`). */
  stopping = false

  private constructor(private socket: Socket) {
    socket.addEventListener("message", (event) => this.data(event.data))
    socket.addEventListener("close", (event) => this.shut({ code: event.code, reason: event.reason }))
    // A failed connect or a dropped one: `close` follows, which says it.
    socket.addEventListener("error", () => undefined)
  }

  /** Opens the socket and says hello; rejects with the close (a `Closed`) or a `ServerError`. */
  static connect(options: ConnectOptions): Promise<Client> {
    const make = options.socket ?? browserSocket
    const limit = options.handshakeMs ?? HANDSHAKE_MS
    return new Promise((resolve, reject) => {
      let socket: Socket
      try {
        socket = make(options.url, [SUBPROTOCOL, TOKEN_PREFIX + options.token])
      } catch (error) {
        return reject(error)
      }
      const timer = setTimeout(() => {
        reject(new Error(`the gateway did not answer hello within ${Math.round(limit / 1000)} s`))
        socket.close()
      }, limit)
      const client = new Client(socket)
      client.onClose((closed) => {
        clearTimeout(timer)
        reject(closed)
      })
      socket.addEventListener("open", () => {
        client.hello(options.declaration ?? declaration()).then(
          () => {
            clearTimeout(timer)
            resolve(client)
          },
          (error) => {
            clearTimeout(timer)
            socket.close()
            reject(error)
          },
        )
      })
    })
  }

  private async hello(declared: ClientDeclaration): Promise<void> {
    const reply = (await this.send({
      type: "hello",
      id: this.nextId++,
      protocol: PROTOCOL,
      min_protocol: MIN_PROTOCOL,
      client: "h7-web",
      version: declared.version,
      declaration: declared,
    })) as Extract<ServerMessage, { type: "hello_ok" }>
    const spoken = reply.protocol ?? PROTOCOL
    if (!Number.isInteger(spoken) || spoken < MIN_PROTOCOL || spoken > PROTOCOL) {
      throw new Error(`the server chose protocol ${spoken}, outside the ${MIN_PROTOCOL} to ${PROTOCOL} this client speaks`)
    }
    this.serverVersion = reply.server_version
    this.serverEpoch = reply.epoch
    this.protocol = spoken
    this.caps = reply.caps ?? []
  }

  /** Sends a request; resolves with its `ok` result, rejects with a `ServerError` or the close. */
  request<R extends Request>(request: R): Promise<Results[R["type"]]> {
    const message = { ...request, id: this.nextId++ } as ClientMessage
    return this.send(message) as Promise<Results[R["type"]]>
  }

  onEvent(handler: (message: EventMessage) => void) {
    this.eventHandlers.push(handler)
  }

  onUi(handler: (message: UiMessage) => void) {
    this.uiHandlers.push(handler)
  }

  onChats(handler: (message: ChatsChangedMessage) => void) {
    this.chatsHandlers.push(handler)
  }

  /** Sessions added, changed or removed; what came before is handed on at once. */
  onSessions(handler: (message: SessionsChangedMessage) => void) {
    this.sessionsHandlers.push(handler)
    const held = this.sessionsHeld
    this.sessionsHeld = []
    held.forEach((message) => handler(message))
  }

  onClose(handler: (closed: Closed) => void) {
    if (this.closed) return handler(this.closed)
    this.closeHandlers.push(handler)
  }

  get isClosed(): boolean {
    return this.closed !== undefined
  }

  close() {
    this.socket.close(1000, "closed by the page")
    this.shut({ code: 1000, reason: "closed by the page" })
  }

  private send(message: ClientMessage): Promise<unknown> {
    if (this.closed) return Promise.reject(new Error("the connection is closed"))
    return new Promise((resolve, reject) => {
      this.pending.set(message.id, { resolve, reject })
      this.socket.send(JSON.stringify(message))
    })
  }

  private data(data: unknown) {
    if (typeof data !== "string") return
    let message: ServerMessage
    try {
      message = JSON.parse(data) as ServerMessage
    } catch {
      return
    }
    if (message && typeof message === "object") this.receive(message)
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
      case "hello_ok":
        return this.settle(message.id, (p) => p.resolve(message))
      case "ok": {
        const result = (message.result ?? {}) as Partial<SessionResult>
        // A long transcript (or agent): its earlier events follow in `transcript` messages.
        if (result.more && this.pending.has(message.id)) {
          const key = Array.isArray(result.transcript) ? "transcript" : "events"
          this.assembling.set(message.id, { result: result as Record<string, unknown>, key, earlier: [] })
          return
        }
        return this.settle(message.id, (p) => p.resolve(result))
      }
      case "transcript": {
        const parts = this.assembling.get(message.id)
        if (!parts) return
        parts.earlier.push(...message.events)
        if (!message.last) return
        this.assembling.delete(message.id)
        const whole = parts.earlier.concat((parts.result[parts.key] as Event[] | undefined) ?? [])
        return this.settle(message.id, (p) => p.resolve({ ...parts.result, [parts.key]: whole, more: false }))
      }
      case "error": {
        const error = new ServerError(message.code, message.message, message.retry ?? false, message.after_ms, message.details)
        if (message.id !== undefined) return this.settle(message.id, (p) => p.reject(error))
        // A line the server could not read has no id. With one request waiting, it was that one.
        if (this.pending.size === 1) return this.settle([...this.pending.keys()][0]!, (p) => p.reject(error))
        return
      }
      case "tap":
        return
    }
  }

  private settle(id: number, how: (pending: Pending) => void) {
    const pending = this.pending.get(id)
    if (!pending) return
    this.pending.delete(id)
    how(pending)
  }

  private shut(closed: Closed) {
    if (this.closed) return
    this.closed = closed
    const reason = new Error(closed.code === CLOSE.tooBig ? TOO_BIG : closed.reason || `the connection closed (${closed.code})`)
    for (const pending of this.pending.values()) pending.reject(reason)
    this.pending.clear()
    this.assembling.clear()
    this.closeHandlers.forEach((handler) => handler(closed))
  }
}
