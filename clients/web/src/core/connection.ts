// The page's connection to the gateway, kept up: a dropped WebSocket is
// opened again with a growing delay (RETRY_MS), and whoever listens is
// told when it is back so it can read the server's state again (the
// sessions, the open thread). Handlers are registered once here and
// outlive each WebSocket.

import {
  type ChatsChangedMessage,
  Client,
  CLOSE,
  type Closed,
  type EventMessage,
  type Request,
  type Results,
  type SessionsChangedMessage,
  type SocketFactory,
  TOO_BIG,
  type UiMessage,
} from "./client"

/** The delays between attempts; the last repeats. */
export const RETRY_MS = [250, 500, 1000, 2000, 5000]

export type Status =
  /** The first attempt, before any hello. */
  | "connecting"
  | "open"
  /** It dropped; trying again. `detail` says why. */
  | "lost"
  /** The gateway refused the token (`h7 web` was started again): only a new URL helps. */
  | "denied"
  /** `close()` was called. */
  | "closed"

export interface ConnectionOptions {
  /** The gateway's origin, `http://127.0.0.1:7700`; the page's own by default. */
  origin?: string
  token: string
  socket?: SocketFactory
  fetch?: typeof fetch
  retryMs?: number[]
}

/** What the gateway says of itself: GET /api/info. */
export interface Info {
  /** The folder `h7 web` was started in: new chats start there. */
  cwd: string
  /** The H7 version of the gateway. */
  version: string
}

export class Connection {
  client: Client | undefined
  status: Status = "connecting"
  detail = ""
  private attempt = 0
  private timer: ReturnType<typeof setTimeout> | undefined
  /** After `server_stopping` the gateway is asked to wait for a server, not start one. */
  private start = true
  private statusHandlers: ((status: Status, detail: string) => void)[] = []
  private openHandlers: ((client: Client, first: boolean) => void)[] = []
  private eventHandlers: ((message: EventMessage) => void)[] = []
  private uiHandlers: ((message: UiMessage) => void)[] = []
  private chatsHandlers: ((message: ChatsChangedMessage) => void)[] = []
  private sessionsHandlers: ((message: SessionsChangedMessage) => void)[] = []
  private infoHandlers: ((info: Info) => void)[] = []
  private opened = false

  constructor(private options: ConnectionOptions) {}

  private get origin(): string {
    return this.options.origin ?? globalThis.location.origin
  }

  /** The WebSocket URL: ws(s) of the origin, `/ws`, `?start=0` to not start a server. */
  url(): string {
    const base = this.origin.replace(/^http/, "ws")
    return `${base}/ws${this.start ? "" : "?start=0"}`
  }

  /**
   * GET /api/info with the token; `undefined` and status `denied` when the
   * token is refused (401). A 403 is the Origin check, not the token: it
   * is an error like any other, retried, and a new link would not help.
   */
  async info(): Promise<Info | undefined> {
    const get = this.options.fetch ?? globalThis.fetch.bind(globalThis)
    const response = await get(`${this.origin}/api/info`, { headers: { authorization: `Bearer ${this.options.token}` } })
    if (response.status === 401) {
      if (this.status !== "closed") this.set("denied", "this page's token is not the gateway's: open the URL `h7 web` printed")
      return undefined
    }
    if (response.status === 403) throw new Error("the gateway refused this page's origin (403): open the page at the address `h7 web` printed")
    if (!response.ok) throw new Error(`GET /api/info: ${response.status}`)
    return (await response.json()) as Info
  }

  /**
   * Reads /api/info, then connects, and keeps connecting until `close()`.
   * While the gateway cannot be reached, /api/info is asked again on the
   * same backoff as the WebSocket.
   */
  async begin(): Promise<void> {
    if (this.status === "closed" || this.status === "denied") return
    clearTimeout(this.timer)
    let got: Info | undefined
    try {
      got = await this.info()
    } catch (error) {
      return this.retry(error, () => void this.begin())
    }
    if (!got) return
    this.infoHandlers.forEach((h) => h(got))
    this.dial()
  }

  /**
   * Connects, and keeps connecting until `close()`. After a failed attempt
   * /api/info is read again first: a browser cannot see why a WebSocket
   * upgrade was refused, so a gateway started again with a new token (a
   * 401) would otherwise look like one that is down, forever.
   */
  connect(): void {
    if (this.status === "closed" || this.status === "denied") return
    clearTimeout(this.timer)
    if (this.attempt === 0) return this.dial()
    this.info().then(
      (got) => {
        if (!got) return
        this.infoHandlers.forEach((h) => h(got))
        this.dial()
      },
      (error: unknown) => this.retry(error),
    )
  }

  private dial(): void {
    if (this.status === "closed" || this.status === "denied") return
    Client.connect({ url: this.url(), token: this.options.token, socket: this.options.socket }).then(
      (client) => this.up(client),
      (error: unknown) => this.retry(error),
    )
  }

  close(): void {
    clearTimeout(this.timer)
    this.set("closed", "")
    this.client?.close()
    this.client = undefined
  }

  /** A request on the current WebSocket; rejects when there is none. */
  request<R extends Request>(request: R): Promise<Results[R["type"]]> {
    if (!this.client || this.client.isClosed) return Promise.reject(new Error("not connected to h7"))
    return this.client.request(request)
  }

  onStatus(handler: (status: Status, detail: string) => void) {
    this.statusHandlers.push(handler)
  }

  /** Each successful hello; `first` is false for a reconnect (state may have changed meanwhile). */
  onOpen(handler: (client: Client, first: boolean) => void) {
    this.openHandlers.push(handler)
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

  /** Each /api/info answer (the first, and each one read again after a failed attempt). */
  onInfo(handler: (info: Info) => void) {
    this.infoHandlers.push(handler)
  }

  private up(client: Client) {
    if (this.status === "closed") return client.close()
    this.client = client
    this.attempt = 0
    this.start = true
    client.onEvent((m) => this.eventHandlers.forEach((h) => h(m)))
    client.onUi((m) => this.uiHandlers.forEach((h) => h(m)))
    client.onChats((m) => this.chatsHandlers.forEach((h) => h(m)))
    client.onSessions((m) => this.sessionsHandlers.forEach((h) => h(m)))
    client.onClose((closed) => {
      if (this.client !== client) return
      this.client = undefined
      // After `h7 stop` the page waits for a server instead of starting one.
      if (client.stopping) this.start = false
      this.retry(closed)
    })
    const first = !this.opened
    this.opened = true
    this.set("open", "")
    this.openHandlers.forEach((h) => h(client, first))
  }

  private retry(why: unknown, next: () => void = () => this.connect()) {
    if (this.status === "closed" || this.status === "denied") return
    const delays = this.options.retryMs ?? RETRY_MS
    const delay = delays[Math.min(this.attempt, delays.length - 1)] ?? 1000
    this.attempt++
    this.set(this.opened || this.attempt > 1 ? "lost" : "connecting", describe(why))
    this.timer = setTimeout(next, delay)
  }

  private set(status: Status, detail: string) {
    this.status = status
    this.detail = detail
    this.statusHandlers.forEach((h) => h(status, detail))
  }
}

function isClosed(why: unknown): why is Closed {
  return typeof why === "object" && why !== null && "code" in why && typeof (why as Closed).code === "number"
}

/** A close or error, said for the status line. */
export function describe(why: unknown): string {
  if (isClosed(why)) {
    if (why.code === CLOSE.tooBig) return TOO_BIG
    if (why.reason) return why.reason
    if (why.code === CLOSE.serverClosed) return "h7-server closed the connection"
    if (why.code === CLOSE.unreachable) return "the gateway cannot reach h7-server"
    if (why.code === CLOSE.proof) return "the program on the H7 pipe is not your h7-server"
    return `the gateway closed the connection (${why.code})`
  }
  return why instanceof Error ? why.message : String(why)
}

/**
 * The token: from the URL's `#token=` (the link `h7 web` prints), kept in
 * sessionStorage so a reload works, and taken out of the address bar so it
 * is not bookmarked or shared by accident.
 */
type TokenWindow = Pick<Window, "location" | "history" | "sessionStorage">

const TOKEN_KEY = "h7.token"

export function takeToken(win: TokenWindow = window): string | undefined {
  const found = /(?:^#|&)token=([0-9a-zA-Z_-]+)/.exec(win.location.hash)?.[1]
  if (found) {
    win.sessionStorage.setItem(TOKEN_KEY, found)
    win.history.replaceState(null, "", win.location.pathname + win.location.search)
    return found
  }
  return win.sessionStorage.getItem(TOKEN_KEY) ?? undefined
}

/** Drops the kept token: the gateway refused it, so a reload must not use it again. */
export function forgetToken(win: Pick<Window, "sessionStorage"> = window): void {
  win.sessionStorage.removeItem(TOKEN_KEY)
}

/**
 * Pasting a new link into a tab that is already open only changes the
 * fragment: the page is not loaded again. On each `hashchange` the token
 * is taken again, and `reload` is called when it is not `current` (the
 * page then starts over with the new one). Returns a function that stops
 * watching.
 */
export function watchToken(
  current: string | undefined,
  reload: () => void,
  win: TokenWindow & Pick<Window, "addEventListener" | "removeEventListener"> = window,
): () => void {
  const changed = () => {
    if (!/(?:^#|&)token=/.test(win.location.hash)) return
    const token = takeToken(win)
    if (token !== undefined && token !== current) reload()
  }
  win.addEventListener("hashchange", changed)
  return () => win.removeEventListener("hashchange", changed)
}
