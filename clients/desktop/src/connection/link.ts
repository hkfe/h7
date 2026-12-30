// The window's link to h7-server: one connection at a time, and a new one
// when it drops (a server restart, a crash, `h7 stop`, or the server
// letting a window go that stopped reading). The app's handlers stay on
// the link, so they hear every connection.

import type { Catalog } from "@h7/client"

import type { ApproveScope } from "../protocol"
import {
  type Attached,
  type ChatsChangedMessage,
  type Client,
  type EventMessage,
  OpenError,
  type Request,
  type Results,
  type SessionsChangedMessage,
  type UiMessage,
  type ViewMessage,
} from "./client"
import type { PluginUiLink } from "./plugin_ui"
import type { AskOf, Keeps } from "./sdk/rules"
import type { LinkFacts } from "./sdk/facts"
import type { CatalogPick } from "./sdk/types"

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
  /** Opens a new connection to a server already running, never starting one (a transport with `start` false); `connect` by default. */
  find?: () => Promise<Client>
  /** How long to try; `RECONNECT_MS` by default. */
  windowMs?: number
  /** How long to wait for a server that was stopped on purpose; `STOPPED_WAIT_MS` by default. */
  stoppedMs?: number
  sleep?: (ms: number) => Promise<void>
  now?: () => number
}

/**
 * What the app needs of its link to the server: the 0.5 `Link` below (the
 * mock and the tests), or the H7 0.6 one (`./sdk/server.ts`), which serves
 * the same requests and messages.
 */
export interface ServerLink {
  /** True while a connection is up. */
  readonly up: boolean
  readonly serverVersion: string
  /** Each new server (0.5), or each new connection (0.6), has a higher one; 0 while down. */
  readonly epoch: number
  /** The protocol the connection speaks; 0 while down. */
  readonly protocol: number
  /** The capabilities the server granted. */
  readonly caps: string[]
  /** This window's id (the 0.5 `conn` of its `hello_ok`); none while down. */
  readonly conn: number | undefined
  request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]>
  onEvent(handler: (message: EventMessage) => void): void
  onUi(handler: (message: UiMessage) => void): void
  onChats(handler: (message: ChatsChangedMessage) => void): void
  onSessions(handler: (message: SessionsChangedMessage) => void): void
  onView(handler: (message: ViewMessage) => void): void
  onLost(handler: (stopped: boolean) => void): void
  onBack(handler: () => void): void
  onGone(handler: (error: Error) => void): void
  close(): void
  /** False when the core shows no system dialog before a lasting answer on this link; both the 0.5 and the 0.6 link do. */
  readonly dialogs?: boolean
  /** H7 0.6: the server's questions with choices that are not a thread's (`tree.Prompt`) are drawn and answered on this link. */
  readonly serverPrompts?: boolean
  /** H7 0.6: the server's lists (models and their options, commands, settings) and each thread's selection. */
  readonly catalog?: Catalog
  /** H7 0.6: a thread's provider, model or model options picked (`catalog.select`). */
  select?(thread: string, pick: CatalogPick): Promise<void>
  /** H7 0.6: a thread goes on with another coding agent. */
  swapAgent?(thread: string, to: string): Promise<void>
  /** H7 0.6: where "don't ask again" may be kept for an ask of `thread`; it changes with the thread's prompts (`onUi`). */
  keeps?(thread: string, ask: AskOf): Keeps | undefined
  /** H7 0.6: allows the ask of `prompt` (`Keeps.prompt`) and keeps its rule at `scope`. */
  keepRule?(prompt: string, scope: ApproveScope): Promise<void>
  /** H7 0.6: stops the server; the core asks the user first. With `ifIdle` it runs on if a chat works. Resolves once it stops. */
  stopServer?(ifIdle: boolean): Promise<void>
  /** H7 0.6: the version `h7 update` waits to switch to; undefined when none waits. */
  onUpdate?(handler: (version: string | undefined) => void): void
  /** H7 0.6: a setting's value (`catalog.set`); "" clears it, so its default holds. The core asks the user before most. */
  set?(id: string, value: string): Promise<void>
  /** H7 0.6: stores a plugin's secret (`secrets.set_plugin`), write-only; "" removes it. */
  setSecret?(plugin: string, key: string, value: string): Promise<void>
  /** H7 0.6: what a thread used, its context chips, and the limits. */
  readonly facts?: LinkFacts
  /** H7 0.6: takes a context chip off a thread's next message. */
  removeContext?(thread: string, id: string): Promise<void>
  /** H7 0.6: clears a notice for every window; false when it is not one the server clears. */
  clearNotice?(id: string): Promise<boolean>
  /** H7 0.6: answers a question without choices with the words typed. */
  replyText?(uiId: string, text: string): Promise<void>
  /** H7 0.6: the catalog changed. */
  onCatalog?(handler: () => void): void
  /** H7 0.6: what the plugins show, and the palettes and words they offer. */
  readonly pluginUi?: PluginUiLink
}

/** An error no retry fixes: another version of the server answers. */
const hopeless = (error: Error) => error instanceof OpenError && error.kind === "protocol_mismatch"

export class Link implements ServerLink {
  private client: Client | undefined
  private eventHandlers: ((message: EventMessage) => void)[] = []
  private uiHandlers: ((message: UiMessage) => void)[] = []
  private chatsHandlers: ((message: ChatsChangedMessage) => void)[] = []
  private sessionsHandlers: ((message: SessionsChangedMessage) => void)[] = []
  /** What was said of the sessions before anyone listened (the list that follows hello). */
  private sessionsHeld: SessionsChangedMessage[] = []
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

  /** The protocol the connection speaks; 0 while down. */
  get protocol(): number {
    return this.client?.protocol ?? 0
  }

  /** The connection's number, by which the server knows this window; none while down. */
  get conn(): number | undefined {
    return this.client?.conn
  }

  /** The capabilities the server connected to granted: those of the new one after a reconnect; none while down. */
  get caps(): string[] {
    return this.client?.caps ?? []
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
