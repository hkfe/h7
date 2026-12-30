// Presentation policy (contract spec 6.4): which plugin mounts a window
// draws now. The server writes the mounts; this decides, the same way in
// every client, which of them are for this window, which screen covers it,
// when an idle screen shows, and which toasts show. The client only draws.
//
// - A mount with `client` set is for that one window (Mount.client). A
//   status mount with a target, a decoration and a card show only while
//   their thread is on screen.
// - A screen shown at once (show now) covers the window until the person
//   closes it. It shows again only when it is mounted anew or an intent
//   opens it.
// - An idle screen (a screensaver) shows once the person has done nothing
//   for IDLE_SCREEN_MS. A running turn or a question waiting on the person
//   is not idle. The next input closes it.
// - Notes (UI:Notify) and toast mounts are one queue: a toast mount shows
//   for TOAST_SHOW_MS from when it was first seen, a note for its ttl, and
//   at most NOTE_CAP show, oldest first. A toast mount that has the keys
//   stays until it gives them back.

import { type Clock, realClock, type Timer } from "../clock.js"
import { NOTE_CAP, type Toast, ToastQueue } from "../client/intents.js"
import type { MountView } from "../client/ui.js"
import { Signal } from "../signal.js"

/** How long the person must be idle before an idle screen shows. */
export const IDLE_SCREEN_MS = 120_000
/** How long a toast mount shows. */
export const TOAST_SHOW_MS = 5_000

/** The window that draws. */
export interface PresentWindow {
  /** This window's address (H7Client.address), h7://<owner>/<node>/client/<id>. */
  readonly client: string
  /** The thread on screen (h7://...); unset or "" for none. */
  readonly thread?: string
}

/** Whether `mount` is for `window` now: its window, and its thread on screen when it names one. */
export function forWindow(mount: MountView, window: PresentWindow): boolean {
  const c = mount.client ?? ""
  if (c !== "" && c !== window.client) return false
  const thread = window.thread ?? ""
  switch (mount.slot) {
    case "decoration":
    case "card":
      return mount.target !== "" && mount.target === thread
    case "status":
      return mount.target === "" || mount.target === thread
    default:
      return true
  }
}

/** The mounts `window` draws now, in the order given (mounts() sorts them). */
export function shownNow(mounts: readonly MountView[], window: PresentWindow): MountView[] {
  return mounts.filter((m) => forWindow(m, window))
}

/** One toast to draw: a note, or a toast mount. */
export type ShownToast =
  | { readonly kind: "note"; readonly toast: Toast; readonly since: number; readonly until: number }
  | { readonly kind: "mount"; readonly mount: MountView; readonly since: number; readonly until: number }

export interface PresentationOptions {
  /** The clock of the idle timer and the toasts (default realClock; tests pass fakeClock()). */
  clock?: Clock
  /** Default IDLE_SCREEN_MS. */
  idleMs?: number
  /** Default TOAST_SHOW_MS. */
  toastMs?: number
  /**
   * The notes. Pass IntentHandler.toasts so notes from intents join the
   * toast mounts; default a new queue on the clock.
   */
  notes?: ToastQueue
}

/**
 * One window's presentation state. Feed it every mount (`mounts(replica)`)
 * with `update` whenever they change, the person's input with `input`, and
 * whether the window is busy with `busy`. Read `nowScreen`, `idleScreen`,
 * `toasts` and `shown` to draw; `changed` fires when any of them may differ.
 */
export class Presentation {
  /** Fires when what shows may have changed. */
  readonly changed = new Signal<void>()
  readonly notes: ToastQueue
  private readonly clock: Clock
  private readonly idleMs: number
  private readonly toastMs: number
  private all: readonly MountView[] = []
  private mine: MountView[] = []
  /** Now screens and toast mounts the person closed, by address. */
  private readonly dismissed = new Set<string>()
  /** When each toast mount was first seen, by address. */
  private readonly toastsSeen = new Map<string, { since: number; timer: Timer }>()
  private idleAt: string | undefined
  private idleTimer: Timer | undefined
  private lastInput: number
  private isBusy = false
  private kept: string | undefined
  private readonly stopNotes: () => void

  constructor(
    private window: PresentWindow,
    opts: PresentationOptions = {},
  ) {
    this.clock = opts.clock ?? realClock
    this.idleMs = opts.idleMs ?? IDLE_SCREEN_MS
    this.toastMs = opts.toastMs ?? TOAST_SHOW_MS
    this.notes = opts.notes ?? new ToastQueue(this.clock)
    this.lastInput = this.clock.now()
    this.stopNotes = this.notes.changed.connect(() => this.changed.fire())
  }

  /** Stop the timers and stop following the notes. */
  dispose(): void {
    this.stopNotes()
    this.idleTimer?.cancel()
    this.idleTimer = undefined
    for (const t of this.toastsSeen.values()) t.timer.cancel()
    this.toastsSeen.clear()
  }

  /** The window shows another thread, or none. */
  setWindow(window: PresentWindow): void {
    this.window = window
    this.update(this.all)
  }

  /** Every mount, as mounts(replica) gives them. What is gone is forgotten. */
  update(all: readonly MountView[]): void {
    this.all = all
    this.mine = shownNow(all, this.window)
    const live = new Set(this.mine.map((m) => m.address))
    for (const a of [...this.dismissed]) if (!live.has(a)) this.dismissed.delete(a)
    for (const [a, t] of [...this.toastsSeen]) {
      if (live.has(a)) continue
      t.timer.cancel()
      this.toastsSeen.delete(a)
    }
    const now = this.clock.now()
    for (const m of this.mine) {
      if (m.slot !== "toast" || this.toastsSeen.has(m.address)) continue
      this.toastsSeen.set(m.address, { since: now, timer: this.clock.setTimer(() => this.changed.fire(), this.toastMs) })
    }
    if (this.idleAt !== undefined && !live.has(this.idleAt)) this.idleAt = undefined
    if (this.kept !== undefined && !live.has(this.kept)) this.kept = undefined
    this.armIdle()
    this.changed.fire()
  }

  /** The mounts this window draws (see shownNow). */
  shown(): readonly MountView[] {
    return this.mine
  }

  /** The screen shown at once (show now) that the person has not closed. */
  nowScreen(): MountView | undefined {
    return this.mine.find((m) => m.slot === "screen" && m.show === "now" && !this.dismissed.has(m.address))
  }

  /** The idle screen showing, if any. */
  idleScreen(): MountView | undefined {
    const at = this.idleAt
    return at === undefined ? undefined : this.mine.find((m) => m.address === at)
  }

  /** Notes and toast mounts to draw, oldest first, at most NOTE_CAP (a toast mount with the keys always shows). */
  toasts(): ShownToast[] {
    const now = this.clock.now()
    const notes: ShownToast[] = this.notes.current().map((toast) => ({ kind: "note", toast, since: toast.since, until: toast.expiresAt }))
    const mounts: ShownToast[] = this.mine.flatMap((mount) => {
      const seen = this.toastsSeen.get(mount.address)
      if (mount.slot !== "toast" || !seen || this.dismissed.has(mount.address)) return []
      const until = seen.since + this.toastMs
      return now < until || this.kept === mount.address ? [{ kind: "mount" as const, mount, since: seen.since, until }] : []
    })
    const all = [...notes, ...mounts].sort((a, b) => a.since - b.since)
    const shown = all.slice(-NOTE_CAP)
    const kept = all.find((t) => t.kind === "mount" && t.mount.address === this.kept)
    // It is older than those shown, so it goes first.
    if (kept && !shown.includes(kept)) shown.unshift(kept)
    return shown
  }

  /**
   * The person closed a now screen or a toast mount: it stays closed until
   * it is mounted anew (or, for a screen, reopened). Other mounts are the
   * client's to hide.
   */
  dismiss(address: string): void {
    const m = this.mine.find((x) => x.address === address)
    if (!m) return
    if (!(m.slot === "toast" || (m.slot === "screen" && m.show === "now"))) return
    this.dismissed.add(address)
    if (this.kept === address) this.kept = undefined
    this.changed.fire()
  }

  /** An intent opened a now screen the person closed: it shows again. */
  reopen(address: string): void {
    if (this.dismissed.delete(address)) this.changed.fire()
  }

  /** The toast mount that has the keys, which stays past its time; undefined when none has them. */
  keep(address: string | undefined): void {
    if (this.kept === address) return
    this.kept = address
    this.changed.fire()
  }

  /**
   * The person did something. The idle timer starts again. True when this
   * closed the idle screen: that input does nothing else.
   */
  input(): boolean {
    this.lastInput = this.clock.now()
    const closed = this.idleAt !== undefined
    this.idleAt = undefined
    this.armIdle()
    if (closed) this.changed.fire()
    return closed
  }

  /** Whether a turn runs or a question waits on the person: while busy the window is never idle. */
  busy(busy: boolean): void {
    if (busy === this.isBusy) return
    this.isBusy = busy
    // Idle time counts from when the window stopped being busy.
    if (!busy) this.lastInput = this.clock.now()
    this.armIdle()
  }

  private armIdle(): void {
    this.idleTimer?.cancel()
    this.idleTimer = undefined
    if (this.isBusy || this.idleAt !== undefined) return
    if (!this.mine.some((m) => m.slot === "screen" && m.show === "idle")) return
    const left = this.idleMs - (this.clock.now() - this.lastInput)
    this.idleTimer = this.clock.setTimer(() => this.goIdle(), Math.max(0, left))
  }

  private goIdle(): void {
    this.idleTimer = undefined
    const idle = this.mine.find((m) => m.slot === "screen" && m.show === "idle")
    if (!idle || this.isBusy) return
    this.idleAt = idle.address
    this.changed.fire()
  }
}
