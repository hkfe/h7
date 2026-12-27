// A Clock that moves only when a test says so, for tests of the SDK and of
// its users: timers fire in advance(), never on their own.

import type { Clock, Timer } from "../clock.js"
import { Signal } from "../signal.js"

export interface FakeClock extends Clock {
  /** Moves the time forward by `ms`, running every timer due on the way, in due order (then set order). */
  advance(ms: number): void
  /** Moves the time forward without running the timers now due: a timer that is late. */
  skew(ms: number): void
  /** Timers set and not yet run or cancelled. */
  readonly pending: number
  /** Fires each time a timer is set, with its due time. */
  readonly armed: Signal<number>
}

interface Entry {
  at: number
  seq: number
  fn: () => void
}

export function fakeClock(start = 1_000_000): FakeClock {
  let now = start
  let seq = 0
  const timers = new Set<Entry>()
  const armed = new Signal<number>()
  const nextDue = (until: number): Entry | undefined => {
    let best: Entry | undefined
    for (const t of timers) {
      if (t.at > until) continue
      if (!best || t.at < best.at || (t.at === best.at && t.seq < best.seq)) best = t
    }
    return best
  }
  return {
    now: () => now,
    setTimer(fn, ms): Timer {
      const entry: Entry = { at: now + Math.max(0, ms), seq: seq++, fn }
      timers.add(entry)
      armed.fire(entry.at)
      return { cancel: () => void timers.delete(entry) }
    },
    advance(ms) {
      const until = now + ms
      // Timers set by a callback run too when they fall due in the window.
      for (let t = nextDue(until); t; t = nextDue(until)) {
        timers.delete(t)
        now = Math.max(now, t.at)
        t.fn()
      }
      now = until
    },
    skew(ms) {
      now += ms
    },
    get pending() {
      return timers.size
    },
    armed,
  }
}
