// The time source of the SDK's timers: the dialer's backoff, the link's
// ack timeout, the handshake timeout and the rpc's busy and limit waits.
// realClock is the platform's; tests pass fakeClock() (@h7/client/testing),
// which moves only when told to.

export interface Timer {
  /** The callback never runs after this (a no-op once it ran). */
  cancel(): void
}

export interface Clock {
  /** Milliseconds, as Date.now(). */
  now(): number
  /** Runs `fn` once, `ms` from now. */
  setTimer(fn: () => void, ms: number): Timer
}

export const realClock: Clock = {
  now: () => Date.now(),
  setTimer(fn, ms) {
    const t = setTimeout(fn, ms)
    return { cancel: () => clearTimeout(t) }
  },
}
