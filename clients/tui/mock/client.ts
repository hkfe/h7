// A window's connection to the MockServer, in memory: the App's Server
// port (src/connection/port.ts) with nothing on a wire. Messages go each
// way in order, one I/O turn later, as a pipe would deliver them. Never
// shipped: H7 0.6 windows link over @h7/client (src/connection/sdk).

import type { ClientMessage, Event, ServerMessage, SessionResult } from "../src/protocol"
import {
  type Attached,
  type ChatsChangedMessage,
  type ChipsMessage,
  type ClipboardAnswer,
  type ClipboardHandler,
  type ClipboardRequest,
  type EventMessage,
  type Request,
  type Results,
  ServerError,
  type Server,
  type SessionsChangedMessage,
  type UiMessage,
  type ViewMessage,
} from "../src/connection/port"

type Pending = {
  resolve: (result: unknown) => void
  reject: (error: Error) => void
  attached?: Attached
}

/** What the mock tells a connection as it is made. */
export interface MockHello {
  /** The connection's number (its window). */
  conn: number
  caps: string[]
  serverVersion: string
  epoch: number
}

export class MockClient implements Server {
  private nextId = 1
  private pending = new Map<number, Pending>()
  /** Session and agent replies whose earlier events are still coming, by request id. */
  private assembling = new Map<number, { result: Record<string, unknown>; key: "transcript" | "events"; earlier: Event[] }>()
  private eventHandlers: ((message: EventMessage) => void)[] = []
  private uiHandlers: ((message: UiMessage) => void)[] = []
  private chatsHandlers: ((message: ChatsChangedMessage) => void)[] = []
  private sessionsHandlers: ((message: SessionsChangedMessage) => void)[] = []
  private chipsHandlers: ((message: ChipsMessage) => void)[] = []
  private viewHandlers: ((message: ViewMessage) => void)[] = []
  /** Views mounted before anyone listened: they come right after the connection is made. */
  private viewsHeld: ViewMessage[] = []
  /** What was said of the sessions before anyone listened: the list comes as the connection is made. */
  private sessionsHeld: SessionsChangedMessage[] = []
  private updateHandlers: ((version: string | undefined) => void)[] = []
  private clipboardHandler: ClipboardHandler | undefined
  private closeHandlers: ((error?: Error) => void)[] = []
  private closed = false
  /** The version `h7 update` has ready (`update_ready`). */
  updateReady: string | undefined
  readonly serverVersion: string
  readonly serverEpoch: number
  readonly conn: number
  caps: string[]
  /** The server said it stops on purpose, not because it failed. */
  stopping = false

  constructor(
    hello: MockHello,
    /** Hands a request to the server, one I/O turn later. */
    private readonly toServer: (message: ClientMessage) => void,
    /** Tells the server this window went. */
    private readonly gone: () => void,
  ) {
    this.conn = hello.conn
    this.caps = hello.caps
    this.serverVersion = hello.serverVersion
    this.serverEpoch = hello.epoch
  }

  /** Whether the connection has ended (closed here, or by the server). */
  get isClosed(): boolean {
    return this.closed
  }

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

  onChats(handler: (message: ChatsChangedMessage) => void) {
    this.chatsHandlers.push(handler)
  }

  onSessions(handler: (message: SessionsChangedMessage) => void) {
    this.sessionsHandlers.push(handler)
    const held = this.sessionsHeld
    this.sessionsHeld = []
    held.forEach((message) => handler(message))
  }

  onChips(handler: (message: ChipsMessage) => void) {
    this.chipsHandlers.push(handler)
  }

  onUpdate(handler: (version: string | undefined) => void) {
    this.updateHandlers.push(handler)
    if (this.updateReady !== undefined) handler(this.updateReady)
  }

  onView(handler: (message: ViewMessage) => void) {
    this.viewHandlers.push(handler)
    const held = this.viewsHeld
    this.viewsHeld = []
    held.forEach((message) => handler(message))
  }

  onClose(handler: (error?: Error) => void) {
    this.closeHandlers.push(handler)
  }

  onClipboard(handler: ClipboardHandler) {
    this.clipboardHandler = handler
  }

  close() {
    if (this.closed) return
    this.shut()
    this.gone()
  }

  /** The server cut this window off. */
  cut() {
    this.shut()
  }

  private send(message: ClientMessage, attached?: Attached): Promise<unknown> {
    if (this.closed) return Promise.reject(new Error("the server connection is closed"))
    return new Promise((resolve, reject) => {
      this.pending.set(message.id, { resolve, reject, ...(attached ? { attached } : {}) })
      this.toServer(message)
    })
  }

  /** Messages the server wrote together, read in order. */
  receive(messages: ServerMessage[]) {
    for (const message of messages) if (!this.closed) this.receiveOne(message)
  }

  private receiveOne(message: ServerMessage) {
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
        if (message.id !== undefined) return this.settle(message.id, (p) => p.reject(error))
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
    this.send({ type: "clipboard.reply", id: this.nextId++, req: request.req, ok: answer.ok, ...text }).catch(() => undefined)
  }

  private settle(id: number, how: (pending: Pending) => void) {
    const pending = this.pending.get(id)
    if (!pending) return
    this.pending.delete(id)
    how(pending)
  }

  private shut(error?: Error) {
    if (this.closed) return
    this.closed = true
    const reason = error ?? new Error("the server closed the connection")
    for (const pending of this.pending.values()) pending.reject(reason)
    this.pending.clear()
    this.assembling.clear()
    this.closeHandlers.forEach((handler) => handler(error))
  }
}
