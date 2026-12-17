// The window's link to h7-server: one connection at a time, and a new one
// when it drops (a server restart, a crash, `h7 stop`, or the server
// letting a window go that stopped reading). The app's handlers stay on
// the link, so they hear every connection.

import type { ChatsChangedMessage, Client, EventMessage, Request, Results, SessionsChangedMessage, UiMessage } from "./client"

/** How long the link tries to get a connection back before it gives up. */
export const RECONNECT_MS = 10_000

/** The first wait between tries; it doubles up to `RETRY_MAX_MS`. */
const RETRY_MS = 100
const RETRY_MAX_MS = 2000

export interface LinkOptions {
  /** Opens a new connection, starting the server if none listens (as at startup). */
  connect: () => Promise<Client>
  /** How long to try; `RECONNECT_MS` by default. */
  windowMs?: number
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
  private lostHandlers: (() => void)[] = []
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

  request<R extends Request>(request: R): Promise<Results[R["type"]]> {
    if (!this.client) return Promise.reject(new Error("reconnecting to h7-server"))
    return this.client.request(request)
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
  }

  /** The connection dropped: the link tries to get one back. */
  onLost(handler: () => void) {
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
    client.onSessions((m) => this.sessionsHandlers.forEach((h) => h(m)))
    client.onClose(() => {
      if (this.client !== client) return
      this.client = undefined
      if (this.closing) return
      this.lostHandlers.forEach((h) => h())
      void this.reconnect()
    })
  }

  /** Tries for `windowMs`, waiting longer between tries, then gives up. */
  private async reconnect() {
    const deadline = this.now() + (this.options.windowMs ?? RECONNECT_MS)
    let wait = RETRY_MS
    let last: Error = new Error("the server closed the connection")
    for (;;) {
      if (this.closing) return
      try {
        const client = await this.options.connect()
        if (this.closing) return client.close()
        this.use(client)
        this.backHandlers.forEach((h) => h())
        return
      } catch (error) {
        last = error as Error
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
