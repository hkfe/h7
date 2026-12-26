// What this window tells the server of its user: whether it is looked at,
// and how long since the last key or click (`window.state`, capability
// `window.state`). The server's Windows service reads them for plugins: the
// notifications plugin says nothing of a thread that someone looks at. As in
// the TUI, without the size, which only a terminal has in cells. Which
// thread shows the server knows by itself (`session.open`). The page's
// events come from src/ui/presence.ts.

import type { Request } from "../connection/client"

/** Input is reported at most this often: a burst of keys is one report, and one more when it ends. */
export const INPUT_EVERY_MS = 2_000

/** What the reports need of the link. */
export interface PresenceLink {
  /** The capabilities the server granted. */
  readonly caps: string[]
  /** This window's id, the `conn` of its `hello_ok`: none while down. */
  readonly conn: number | undefined
  request(request: Extract<Request, { type: "window.state" }>): Promise<unknown>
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
  /** Whether the window has the focus and is in sight; none until the page says. */
  private focused: boolean | undefined
  /** The last key or click. Starting the window counts as one. */
  private lastInput: number
  /** When input was last reported on this connection. */
  private inputSentAt = Number.NEGATIVE_INFINITY
  /** The report due at the end of a burst of input. */
  private timer: unknown

  constructor(
    private readonly link: PresenceLink,
    options: PresenceOptions,
  ) {
    this.now = options.now
    this.setTimer = options.setTimer ?? ((run, ms) => setTimeout(run, ms))
    this.clearTimer = options.clearTimer ?? ((timer) => clearTimeout(timer as ReturnType<typeof setTimeout>))
    this.lastInput = this.now()
  }

  /** A connection is up (the first, or one after a drop): it is told everything known. */
  connected() {
    if (this.timer !== undefined) this.clearTimer(this.timer)
    this.timer = undefined
    this.inputSentAt = this.now()
    const focused = this.focused === undefined ? {} : { focused: this.focused }
    this.send({ ...focused, idle_ms: this.idle(this.inputSentAt) })
  }

  /** The window gained or lost the focus, or went out of sight. */
  focus(focused: boolean) {
    if (focused === this.focused) return
    this.focused = focused
    this.send({ focused })
  }

  /** A key, click, wheel turn or paste: reported now, or at the end of the burst it is part of. */
  input() {
    const now = this.now()
    this.lastInput = now
    // Nothing to report to: no timer is left behind.
    if (this.timer !== undefined || this.window === undefined) return
    const wait = this.inputSentAt + INPUT_EVERY_MS - now
    if (wait <= 0) return this.sendInput(now)
    this.timer = this.setTimer(() => {
      this.timer = undefined
      this.sendInput(this.now())
    }, wait)
  }

  private idle(now: number): number {
    return Math.max(0, Math.round(now - this.lastInput))
  }

  private sendInput(now: number) {
    this.inputSentAt = now
    this.send({ idle_ms: this.idle(now) })
  }

  /** This window's id, when the server takes `window.state`. */
  private get window(): number | undefined {
    return this.link.caps.includes("window.state") ? this.link.conn : undefined
  }

  private send(state: { focused?: boolean; idle_ms?: number }) {
    const { window } = this
    if (window === undefined) return
    // One lost with a dropped connection is not missed: `connected` tells the next one all.
    this.link.request({ type: "window.state", window, ...state }).catch(() => {})
  }
}
