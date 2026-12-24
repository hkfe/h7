// What this window tells the server of its user: its size (`view.size`,
// capability `view`), the terminal's focus and how long since the last
// key or click (`window.state`, capability `window.state`). The server's
// Windows service reads them for plugins: Window.Size, Window.Focused,
// Window.IdleMs and Windows.Focused.

import type { Request } from "../connection/client"

/** Input is reported at most this often: a burst of keys is one report, and one more when it ends. */
export const INPUT_EVERY_MS = 2_000

/** What the reports need of the server connection. */
export interface PresenceServer {
  /** The capabilities the server granted. */
  readonly caps?: string[]
  /** This window's id, the `conn` of its `hello_ok`: none while down or from an older server. */
  readonly conn?: number
  request(request: Extract<Request, { type: "view.size" | "window.state" }>): Promise<unknown>
}

export interface PresenceOptions {
  now: () => number
  setTimer?: (run: () => void, ms: number) => unknown
  clearTimer?: (timer: unknown) => void
}

export class Presence {
  private readonly now: () => number
  private readonly setTimer: (run: () => void, ms: number) => unknown
  private readonly clearTimer: (timer: unknown) => void
  /** The window's size as last laid out; none before the first layout. */
  private size: { columns: number; rows: number } | undefined
  /** The size this connection was told, as `columns x rows`. */
  private sentSize: string | undefined
  /** A `view.size` on its way: the next waits for it, so the last one sent is the size now. */
  private sizing = false
  /** The terminal's focus, as it last reported; none from a terminal that does not report it. */
  private focused: boolean | undefined
  /** The last key or click. Starting the window counts as one. */
  private lastInput: number
  /** When input was last reported on this connection. */
  private inputSentAt = Number.NEGATIVE_INFINITY
  /** The report due at the end of a burst of input. */
  private timer: unknown

  constructor(
    private readonly server: PresenceServer,
    options: PresenceOptions,
  ) {
    this.now = options.now
    // A report due does not keep the process alive.
    this.setTimer =
      options.setTimer ??
      ((run, ms) => {
        const timer = setTimeout(run, ms)
        ;(timer as { unref?: () => void }).unref?.()
        return timer
      })
    this.clearTimer = options.clearTimer ?? ((timer) => clearTimeout(timer as ReturnType<typeof setTimeout>))
    this.lastInput = this.now()
  }

  /** A connection is up (the first, or one after a drop): it is told everything known. */
  connected() {
    this.sentSize = undefined
    this.inputSentAt = Number.NEGATIVE_INFINITY
    this.cancel()
    this.sendSize()
    const window = this.window("window.state")
    if (window === undefined) return
    this.inputSentAt = this.now()
    const focused = this.focused === undefined ? {} : { focused: this.focused }
    this.send({ type: "window.state", window, ...focused, idle_ms: this.idle(this.inputSentAt) })
  }

  /** The screen was laid out at this size: a new one is told. */
  resized(columns: number, rows: number) {
    this.size = { columns, rows }
    this.sendSize()
  }

  /** The terminal gained or lost the focus. */
  focus(focused: boolean) {
    if (focused === this.focused) return
    this.focused = focused
    const window = this.window("window.state")
    if (window !== undefined) this.send({ type: "window.state", window, focused })
  }

  /** A key, click, wheel turn or paste: reported now, or at the end of the burst it is part of. */
  input() {
    const now = this.now()
    this.lastInput = now
    // Nothing to report to: no timer is left behind.
    if (this.timer !== undefined || this.window("window.state") === undefined) return
    const wait = this.inputSentAt + INPUT_EVERY_MS - now
    if (wait <= 0) {
      this.sendInput(now)
      return
    }
    this.timer = this.setTimer(() => {
      this.timer = undefined
      this.sendInput(this.now())
    }, wait)
  }

  /** The window closes: no report is left due. */
  dispose() {
    this.cancel()
  }

  private cancel() {
    if (this.timer === undefined) return
    this.clearTimer(this.timer)
    this.timer = undefined
  }

  private idle(now: number): number {
    return Math.max(0, Math.round(now - this.lastInput))
  }

  private sendInput(now: number) {
    const window = this.window("window.state")
    if (window === undefined) return
    this.inputSentAt = now
    this.send({ type: "window.state", window, idle_ms: this.idle(now) })
  }

  private sendSize() {
    const window = this.window("view")
    if (window === undefined || !this.size || this.sizing) return
    const { columns, rows } = this.size
    const key = `${columns}x${rows}`
    if (key === this.sentSize) return
    this.sentSize = key
    this.sizing = true
    // A refused size is not sent again until it changes.
    void this.server
      .request({ type: "view.size", window, columns, rows })
      .catch(() => {})
      .finally(() => {
        this.sizing = false
        this.sendSize()
      })
  }

  /** This window's id, when the server granted `cap`. */
  private window(cap: string): number | undefined {
    const conn = this.server.conn
    return conn !== undefined && (this.server.caps?.includes(cap) ?? false) ? conn : undefined
  }

  private send(request: Extract<Request, { type: "window.state" }>) {
    // One lost with a dropped connection is not missed: `connected` tells the next one all.
    this.server.request(request).catch(() => {})
  }
}
