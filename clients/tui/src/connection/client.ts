// A connection to h7-server: the handshake, requests answered by `id`,
// and the stream of events and plugin UI pieces.

import { randomBytes } from "node:crypto"
import { connect, type Socket } from "node:net"

import {
  type AgentResult,
  type BackendsListResult,
  type ChatsListResult,
  type ClientKind,
  type ClientMessage,
  type CommandRunResult,
  type CommandsListResult,
  type ErrorCode,
  type Event,
  MIN_PROTOCOL,
  PROTOCOL,
  type QueueGetResult,
  type SendResult,
  type ServerMessage,
  type SessionResult,
  type SessionsListResult,
  type UiKeyResult,
  type UiLoadResult,
  type ViewEventResult,
} from "../protocol"
import { serverProof } from "./address"
import { declaration } from "./declare"
import { encode, LineReader } from "./lines"

/**
 * The H7 version. scripts/build.ts sets it from the workspace Cargo.toml;
 * an unbuilt TUI (bun src/main.tsx, the tests) says "dev".
 */
export const CLIENT_VERSION: string = process.env.H7_BUILD_VERSION ?? "dev"

/** How long connecting and saying hello may take by default. */
export const HANDSHAKE_MS = 15_000

/** The server asks this window to copy or read its clipboard (capability `clipboard`). */
export type ClipboardRequest = Extract<ServerMessage, { type: "clipboard.copy" | "clipboard.read" }>

/** What the window answers: `ok` false when it could not; `text` is what a read found. */
export interface ClipboardAnswer {
  ok: boolean
  text?: string
}

/** Copies or reads for the server; none answers `ok: false`. */
export type ClipboardHandler = (request: ClipboardRequest) => ClipboardAnswer | Promise<ClipboardAnswer>

type Omit_<T, K extends keyof T> = T extends unknown ? Omit<T, K> : never

/** A request as the caller writes it: the client adds the `id`. */
export type Request = Omit_<Exclude<ClientMessage, { type: "hello" }>, "id">
export type EventMessage = Extract<ServerMessage, { type: "event" }>
export type UiMessage = Extract<ServerMessage, { type: "ui" }>
export type ChatsChangedMessage = Extract<ServerMessage, { type: "chats_changed" }>
export type SessionsChangedMessage = Extract<ServerMessage, { type: "sessions_changed" }>
export type ChipsMessage = Extract<ServerMessage, { type: "chips" }>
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

/** An `error` reply. */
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
  return message.type === "hello" || message.type === "chats.list" || message.type === "clipboard.reply"
}

export class Client {
  private nextId = 1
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
  private reader = new LineReader()
  private eventHandlers: ((message: EventMessage) => void)[] = []
  private uiHandlers: ((message: UiMessage) => void)[] = []
  private chatsHandlers: ((message: ChatsChangedMessage) => void)[] = []
  private sessionsHandlers: ((message: SessionsChangedMessage) => void)[] = []
  private chipsHandlers: ((message: ChipsMessage) => void)[] = []
  private viewHandlers: ((message: ViewMessage) => void)[] = []
  /** Views mounted before anyone listened: they come right after hello. */
  private viewsHeld: ViewMessage[] = []
  /** What was said of the sessions before anyone listened: the list comes right after hello. */
  private sessionsHeld: SessionsChangedMessage[] = []
  private updateHandlers: ((version: string | undefined) => void)[] = []
  private clipboardHandler: ClipboardHandler | undefined
  private closeHandlers: ((error?: Error) => void)[] = []
  private closed = false
  /** Whether the connection has ended (closed here, or by the server). */
  get isClosed(): boolean {
    return this.closed
  }
  /** The version `h7 update` has ready while it waits for every thread to be idle (`update_ready`). */
  updateReady: string | undefined
  serverVersion = ""
  /** The server process: a new one (a restart) has another. Empty from an older server. */
  /** The server's epoch, as `hello_ok` says: each new server has a higher one. */
  serverEpoch = 0
  /** The protocol the connection speaks, as `hello_ok` says. */
  protocol = 0
  /** Protocol 7: the connection's number in the server's log. */
  conn: number | undefined
  /** The capabilities the server granted, as `hello_ok` says: none from an older server. */
  caps: string[] = []
  /** The server said it stops on purpose (`h7 stop`), not because it failed. */
  stopping = false

  private constructor(private socket: Socket) {
    socket.on("data", (chunk: Buffer) => this.data(chunk))
    socket.on("error", (error) => this.shut(error))
    socket.on("close", () => this.shut())
  }

  /** Opens a connection to `address` (a pipe or socket path). */
  static open(address: string): Promise<Client> {
    return new Promise((resolve, reject) => {
      const socket = connect(address)
      socket.once("connect", () => {
        socket.removeListener("error", reject)
        resolve(new Client(socket))
      })
      socket.once("error", reject)
    })
  }

  /**
   * Connects and says hello. With the home's server `key`, the server must
   * prove it knows it: a program that took the pipe's name is refused.
   */
  static async connect(address: string, protocol = PROTOCOL, key?: string, kind: ClientKind = "tui"): Promise<Client> {
    try {
      return await Client.once(address, protocol, key, kind)
    } catch (error) {
      // A server that speaks only an older protocol this client also
      // speaks (protocol 6: an h7-server 0.2) is served in it.
      const older = Client.spoken(error)
      if (older !== undefined && older < protocol && older >= MIN_PROTOCOL) {
        return Client.connect(address, older, key, kind)
      }
      if (error instanceof ServerError && error.code === "protocol_mismatch") {
        throw new Error(`h7-server is another version (${error.message}); stop it with \`h7 stop\` and start h7 again`)
      }
      throw error
    }
  }

  /**
   * How long connecting and saying hello may take. A server that accepts
   * the connection but never answers (stuck, or not an h7-server) would
   * otherwise keep `h7` waiting with an empty screen.
   */
  static handshakeMs = HANDSHAKE_MS

  /** Connects and says hello with `protocol`, once, within [`Client.handshakeMs`]. */
  private static async once(address: string, protocol: number, key: string | undefined, kind: ClientKind): Promise<Client> {
    let opened: Client | undefined
    let late = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const limit = Client.handshakeMs
    const deadline = new Promise<never>((_, reject) => {
      timer = setTimeout(() => {
        late = true
        reject(
          new Error(
            `h7-server at ${address} did not answer hello within ${Math.round(limit / 1000)} s: it may be stuck. ` +
              "Run `h7 stop`; if that hangs too, end the h7-server process",
          ),
        )
      }, limit)
    })
    const handshake = (async () => {
      const client = await Client.open(address)
      // Opened after the deadline: nobody will use it.
      if (late) {
        client.close()
        return client
      }
      opened = client
      await client.hello(protocol, key, kind)
      return client
    })()
    try {
      return await Promise.race([handshake, deadline])
    } catch (error) {
      opened?.close()
      // The handshake's own failure after the deadline is not news.
      handshake.catch(() => undefined)
      throw error
    } finally {
      clearTimeout(timer)
    }
  }

  /** The protocol a server that refused the hello says it speaks: the lowest, "speaks protocol 6 to 8". */
  private static spoken(error: unknown): number | undefined {
    if (!(error instanceof ServerError) || error.code !== "protocol_mismatch") return undefined
    const theirs = /speaks protocol (\d+)/.exec(error.message)
    return theirs ? Number(theirs[1]) : undefined
  }

  /**
   * Connects to a server of any version, speaking its protocol if it is
   * another (it says which when it refuses ours): only to stop it, as
   * `h7 stop` does, so a newer H7 can start its own.
   */
  static async connectAny(address: string): Promise<Client> {
    try {
      return await Client.once(address, PROTOCOL, undefined, "cli")
    } catch (error) {
      const theirs = /speaks protocol (\d+)/.exec((error as Error).message)
      if (!theirs) throw error
      return Client.once(address, Number(theirs[1]), undefined, "cli")
    }
  }

  /** Says hello: from protocol 7 on with the protocols this client speaks and who it is. */
  async hello(protocol = PROTOCOL, key?: string, kind: ClientKind = "tui"): Promise<void> {
    const nonce = key === undefined ? undefined : randomBytes(16).toString("hex")
    const lowest = protocol >= 7 ? Math.min(MIN_PROTOCOL, protocol) : protocol
    const declared = protocol >= 7 ? { min_protocol: lowest, declaration: declaration(kind, CLIENT_VERSION) } : {}
    const reply = (await this.send({
      type: "hello",
      id: this.nextId++,
      protocol,
      client: kind === "cli" ? "h7-stop" : "h7-tui",
      version: CLIENT_VERSION,
      ...(nonce === undefined ? {} : { nonce }),
      ...declared,
    })) as { protocol?: number; server_version: string; epoch: number; proof?: string; conn?: number; caps?: string[] }
    if (key !== undefined && nonce !== undefined && reply.proof !== serverProof(key, nonce)) {
      throw new Error(
        "the program listening on the H7 pipe is not your h7-server (it does not know your H7 home's server-key); " +
          "another user may have taken the pipe's name. If you just updated H7, stop the old server with `h7 stop`",
      )
    }
    const spoken = reply.protocol ?? protocol
    if (!Number.isInteger(spoken) || spoken < lowest || spoken > protocol) {
      throw new Error(`the server chose protocol ${spoken}, outside the ${lowest} to ${protocol} this client asked for`)
    }
    this.serverVersion = reply.server_version
    this.serverEpoch = reply.epoch
    this.protocol = spoken
    this.conn = reply.conn
    this.caps = Array.isArray(reply.caps) ? reply.caps : []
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

  /** A thread's context chips changed (or a window came onto a thread that has some). */
  onChips(handler: (message: ChipsMessage) => void) {
    this.chipsHandlers.push(handler)
  }

  /** `h7 update` waits to switch to a version (none: no longer); told at once of one that waits already. */
  onUpdate(handler: (version: string | undefined) => void) {
    this.updateHandlers.push(handler)
    if (this.updateReady !== undefined) handler(this.updateReady)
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

  /** Copies or reads the clipboard when the server asks (one handler; a later one replaces it). */
  onClipboard(handler: ClipboardHandler) {
    this.clipboardHandler = handler
  }

  close() {
    this.socket.end()
    this.shut()
  }

  private send(message: ClientMessage, attached?: Attached): Promise<unknown> {
    if (this.closed) return Promise.reject(new Error("the server connection is closed"))
    return new Promise((resolve, reject) => {
      this.pending.set(message.id, { resolve, reject, attached, message, refusals: 0 })
      if (unqueued(message)) return void this.socket.write(encode(message))
      if (this.held.size > 0 || this.outbox.length > 0 || this.queued.size >= IN_FLIGHT) return void this.outbox.push(message)
      this.write(message)
    })
  }

  /** Writes a queued request and counts it as in the server's queue. */
  private write(message: ClientMessage) {
    this.queued.add(message.id)
    this.socket.write(encode(message))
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

  private data(chunk: Buffer) {
    let lines: string[]
    try {
      lines = this.reader.push(chunk)
    } catch (error) {
      this.socket.destroy()
      return this.shut(error as Error)
    }
    for (const line of lines) {
      let message: ServerMessage
      try {
        message = JSON.parse(line) as ServerMessage
      } catch {
        continue
      }
      this.receive(message)
    }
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
      case "chips":
        return this.chipsHandlers.forEach((handler) => handler(message))
      case "server_stopping":
        this.stopping = true
        return
      case "update_ready":
        this.updateReady = message.version
        return this.updateHandlers.forEach((handler) => handler(message.version))
      case "clipboard.copy":
      case "clipboard.read":
        return void this.answerClipboard(message)
      case "view.mount":
      case "view.patch":
      case "view.unmount":
        if (this.viewHandlers.length === 0) return void this.viewsHeld.push(message)
        return this.viewHandlers.forEach((handler) => handler(message))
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

  /** Answers `clipboard.reply`: what the handler did, or `ok: false` without one or when it fails. */
  private async answerClipboard(request: ClipboardRequest) {
    let answer: ClipboardAnswer = { ok: false }
    try {
      if (this.clipboardHandler) answer = await this.clipboardHandler(request)
    } catch {
      answer = { ok: false }
    }
    if (this.closed) return
    const text = answer.ok && answer.text !== undefined ? { text: answer.text } : {}
    // The server answers `ok`, or `not_found` once it stopped waiting: nothing to do either way.
    this.send({ type: "clipboard.reply", id: this.nextId++, req: request.req, ok: answer.ok, ...text }).catch(() => undefined)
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
