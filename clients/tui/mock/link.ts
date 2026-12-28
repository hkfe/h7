// A reconnecting link over MockClient connections, for the App's
// reconnect tests: one connection at a time, and a new one when it drops
// (a restart, a crash, a stop). The app's handlers stay on the link, so
// they hear every connection, as they do on SdkServer's onLost/onBack.
// Never shipped: the SDK redials the 0.6 link (src/connection/sdk).

import type { MockClient as Client } from "./client"
import type {
  Attached,
  ChatsChangedMessage,
  ClipboardHandler,
  EventMessage,
  Request,
  Results,
  SessionsChangedMessage,
  UiMessage,
  ViewMessage,
} from "../src/connection/port"

/** How long the link tries to get a connection back before it gives up. */
export const RECONNECT_MS = 10_000

/**
 * How long a window whose server was stopped on purpose (`h7 stop`) waits
 * for one to appear (an upgrade starts it again) before it leaves.
 */
export const STOPPED_WAIT_MS = 5 * 60_000

/** The first wait between tries; it doubles up to `RETRY_MAX_MS`. */
const RETRY_MS = 100
const RETRY_MAX_MS = 2000

export interface LinkOptions {
  /** Opens a new connection, starting the server if none listens (as at startup). */
  connect: () => Promise<Client>
  /** Opens a new connection to a server already running, never starting one; `connect` by default. */
  find?: () => Promise<Client>
  /** How long to try; `RECONNECT_MS` by default. */
  windowMs?: number
  /** How long to wait for a server that was stopped on purpose; `STOPPED_WAIT_MS` by default. */
  stoppedMs?: number
  sleep?: (ms: number) => Promise<void>
  now?: () => number
}

/** An error no retry fixes: another version of the server answers. */
const hopeless = (error: Error) => /another version/.test(error.message)

export class Link {
  private client: Client | undefined
  private eventHandlers: ((message: EventMessage) => void)[] = []
  private uiHandlers: ((message: UiMessage) => void)[] = []
  private chatsHandlers: ((message: ChatsChangedMessage) => void)[] = []
  private sessionsHandlers: ((message: SessionsChangedMessage) => void)[] = []
  /** What was said of the sessions before anyone listened (the list that follows hello). */
  private sessionsHeld: SessionsChangedMessage[] = []
  private updateHandlers: ((version: string | undefined) => void)[] = []
  private clipboardHandler: ClipboardHandler | undefined
  private viewHandlers: ((message: ViewMessage) => void)[] = []
  /** Views mounted before anyone listened (right after hello). */
  private viewsHeld: ViewMessage[] = []
  private lostHandlers: ((stopped: boolean) => void)[] = []
  private backHandlers: (() => void)[] = []
  private goneHandlers: ((error: Error) => void)[] = []
  private closing = false
  private readonly sleep: (ms: number) => Promise<void>
  private readonly now: () => number

  constructor(
    first: Client,
    private options: LinkOptions,
  ) {
    this.sleep = options.sleep ?? ((ms) => new Promise((resolve) => setTimeout(resolve, ms)))
    this.now = options.now ?? Date.now
    this.use(first)
  }

  /** True while a connection is up. */
  get up(): boolean {
    return this.client !== undefined
  }

  get serverVersion(): string {
    return this.client?.serverVersion ?? ""
  }

  /** The epoch of the server connected to; 0 while down. */
  get epoch(): number {
    return this.client?.serverEpoch ?? 0
  }

  /** The capabilities the server connected to granted: those of the new one after a reconnect; none while down. */
  get caps(): string[] {
    return this.client?.caps ?? []
  }

  /** This window's id on the server connected to (`hello_ok.conn`): a new one after a reconnect; none while down. */
  get conn(): number | undefined {
    return this.client?.conn
  }

  request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]> {
    if (!this.client) return Promise.reject(new Error("reconnecting to h7-server"))
    return this.client.request(request, attached)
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

  /** Sessions added, changed or removed; what came before anyone listened is handed on at once. */
  onSessions(handler: (message: SessionsChangedMessage) => void) {
    this.sessionsHandlers.push(handler)
    const held = this.sessionsHeld
    this.sessionsHeld = []
    held.forEach((message) => handler(message))
  }

  /** `h7 update` waits to switch to a version (none: no longer), on this connection's server. */
  onUpdate(handler: (version: string | undefined) => void) {
    this.updateHandlers.push(handler)
    if (this.client?.updateReady !== undefined) handler(this.client.updateReady)
  }

  /** Copies or reads the clipboard when the server asks, on every connection. */
  onClipboard(handler: ClipboardHandler) {
    this.clipboardHandler = handler
  }

  /** Plugin views of the connection up: a new connection mounts its own again. What came before anyone listened is handed on at once. */
  onView(handler: (message: ViewMessage) => void) {
    this.viewHandlers.push(handler)
    const held = this.viewsHeld
    this.viewsHeld = []
    held.forEach((message) => handler(message))
  }

  /**
   * The connection dropped: the link tries to get one back. `stopped`: the
   * server was stopped on purpose, so it only waits for one to appear.
   */
  onLost(handler: (stopped: boolean) => void) {
    this.lostHandlers.push(handler)
  }

  /** A new connection is up (hello said); the window opens its thread again. */
  onBack(handler: () => void) {
    this.backHandlers.push(handler)
  }

  /** No connection came back in time, or none can: the window goes. */
  onGone(handler: (error: Error) => void) {
    this.goneHandlers.push(handler)
  }

  /** Closes for good: no reconnect. */
  close() {
    this.closing = true
    const client = this.client
    this.client = undefined
    client?.close()
  }

  private use(client: Client) {
    this.client = client
    client.onEvent((m) => this.eventHandlers.forEach((h) => h(m)))
    client.onUi((m) => this.uiHandlers.forEach((h) => h(m)))
    client.onChats((m) => this.chatsHandlers.forEach((h) => h(m)))
    client.onSessions((m) => {
      if (this.sessionsHandlers.length === 0) return void this.sessionsHeld.push(m)
      this.sessionsHandlers.forEach((h) => h(m))
    })
    client.onUpdate((version) => this.updateHandlers.forEach((h) => h(version)))
    client.onClipboard((request) => this.clipboardHandler?.(request) ?? { ok: false })
    client.onView((m) => {
      if (this.viewHandlers.length === 0) return void this.viewsHeld.push(m)
      this.viewHandlers.forEach((h) => h(m))
    })
    client.onClose(() => {
      if (this.client !== client) return
      this.client = undefined
      if (this.closing) return
      const stopped = client.stopping
      this.lostHandlers.forEach((h) => h(stopped))
      void this.reconnect(stopped)
    })
  }

  /**
   * Tries for `windowMs`, waiting longer between tries, then gives up. After
   * a stop on purpose it never starts a server: it waits `stoppedMs` for one.
   */
  private async reconnect(stopped: boolean) {
    const deadline = this.now() + (stopped ? (this.options.stoppedMs ?? STOPPED_WAIT_MS) : (this.options.windowMs ?? RECONNECT_MS))
    const connect = stopped ? (this.options.find ?? this.options.connect) : this.options.connect
    let wait = RETRY_MS
    let last: Error = stopped
      ? new Error("h7-server was stopped (h7 stop) and no server started again")
      : new Error("the server closed the connection")
    for (;;) {
      if (this.closing) return
      try {
        const client = await connect()
        if (this.closing) return client.close()
        this.use(client)
        this.backHandlers.forEach((h) => h())
        return
      } catch (error) {
        if (!stopped || hopeless(error as Error)) last = error as Error
        if (hopeless(last)) break
      }
      const left = deadline - this.now()
      if (left <= 0) break
      await this.sleep(Math.min(wait, left))
      wait = Math.min(wait * 2, RETRY_MAX_MS)
    }
    if (this.closing) return
    this.goneHandlers.forEach((h) => h(last))
  }
}
