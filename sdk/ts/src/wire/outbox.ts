// The sending side of a link (Plan 3 decisions 3, 4 and 9): one queue per
// lane (from, to), at most laneWindow unacked, busy pauses and rewinds the
// lane, a new connection resends everything unacked. In memory only: after
// a restart the log is the durable source, never the wire.
//
// Mirrors h7-wire's Outbox (server/wire/src/outbox.rs). Every transport is
// ordered and reliable, so there is no retransmit timer: unacked envelopes
// go again after a busy pause and on a new connection (`reset`). The link
// fails a connection whose oldest unacked envelope waits longer than its
// ack timeout (`oldestUnackedAt`).
//
// Contract: ack and busy are link control and are never queued; `push`
// drops them. Ids are unique per peer; `push` drops an id that is already
// queued or in flight, since one ack could not clear both copies. A stale
// busy (from before a resend) can pause a lane and cause one more resend:
// harmless, delivery is at-least-once and the receiver dedupes.

import { type Envelope, isControl, laneOf } from "../envelope.js"
import { idHex } from "../msgid.js"
import { DEFAULT_WIRE, type WireConfig } from "./config.js"

interface Inflight {
  env: Envelope
  id: string
  /** When it was last written; undefined: write at the next `ready` (after a busy or a reset). */
  sentAt?: number
}

interface Lane {
  /** Sent and unacked, in lane order; at most laneWindow long. */
  inflight: Inflight[]
  /** Not sent yet, from `head` on (a queue without O(n) shifts). */
  waiting: Envelope[]
  head: number
  pausedUntil?: number
}

const COMPACT_AT = 1024

function waitingLen(lane: Lane): number {
  return lane.waiting.length - lane.head
}

function isEmpty(lane: Lane): boolean {
  return lane.inflight.length === 0 && waitingLen(lane) === 0
}

export class Outbox {
  private readonly window: number
  private readonly maxRetryAfterMs: number
  // Map insertion order is the order lanes are written in.
  private readonly lanes = new Map<string, Lane>()
  /** Every queued or in-flight id (hex), with its lane. */
  private readonly index = new Map<string, string>()
  private count = 0

  constructor(cfg: WireConfig) {
    this.window = Math.max(1, Math.floor(cfg.laneWindow) || 0)
    // A broken config (NaN, Infinity) falls back to the default, so a
    // pause always ends at a finite time.
    this.maxRetryAfterMs = Number.isFinite(cfg.maxRetryAfterMs)
      ? Math.max(0, cfg.maxRetryAfterMs)
      : DEFAULT_WIRE.maxRetryAfterMs
  }

  /** Queues `env` on its lane; drops a control kind or an id already queued (see the contract). */
  push(env: Envelope): void {
    if (isControl(env.kind)) return
    const id = idHex(env.id)
    if (this.index.has(id)) return
    const key = laneOf(env)
    let lane = this.lanes.get(key)
    if (!lane) {
      lane = { inflight: [], waiting: [], head: 0 }
      this.lanes.set(key, lane)
    }
    lane.waiting.push(env)
    this.index.set(id, key)
    this.count++
  }

  /** What may be written now, in lane order; marks it in flight. */
  ready(nowMs: number): Envelope[] {
    const out: Envelope[] = []
    for (const [key, lane] of this.lanes) {
      if (lane.pausedUntil !== undefined) {
        if (lane.pausedUntil > nowMs) continue
        delete lane.pausedUntil
      }
      for (const f of lane.inflight) {
        if (f.sentAt === undefined) {
          f.sentAt = nowMs
          out.push(f.env)
        }
      }
      while (lane.inflight.length < this.window && lane.head < lane.waiting.length) {
        const env = lane.waiting[lane.head]
        if (env === undefined) break
        lane.head++
        out.push(env)
        lane.inflight.push({ env, id: idHex(env.id), sentAt: nowMs })
      }
      if (lane.head > COMPACT_AT && lane.head * 2 > lane.waiting.length) {
        lane.waiting = lane.waiting.slice(lane.head)
        lane.head = 0
      }
      if (isEmpty(lane)) this.lanes.delete(key)
    }
    return out
  }

  /** Clears an in-flight envelope; false for an unknown id or one not sent yet. */
  ack(causeHex: string): boolean {
    const key = this.index.get(causeHex)
    const lane = key === undefined ? undefined : this.lanes.get(key)
    if (key === undefined || !lane) return false
    const at = lane.inflight.findIndex((f) => f.id === causeHex)
    if (at < 0) return false
    lane.inflight.splice(at, 1)
    this.index.delete(causeHex)
    this.count--
    // A paused lane stays, so a later push still honours the pause.
    if (isEmpty(lane) && lane.pausedUntil === undefined) this.lanes.delete(key)
    return true
  }

  /** Pauses the refused envelope's lane and rewinds it from that envelope on. Ignores an id not in flight. */
  busy(causeHex: string, retryAfterMs: number, nowMs: number): void {
    const key = this.index.get(causeHex)
    const lane = key === undefined ? undefined : this.lanes.get(key)
    if (!lane) return
    const at = lane.inflight.findIndex((f) => f.id === causeHex)
    if (at < 0) return
    const ms = Number.isFinite(retryAfterMs) ? Math.max(0, retryAfterMs) : 0
    lane.pausedUntil = nowMs + Math.min(ms, this.maxRetryAfterMs)
    for (let i = at; i < lane.inflight.length; i++) {
      const f = lane.inflight[i]
      if (f) delete f.sentAt
    }
  }

  /** A new connection: every pause ends and everything unacked goes again, in order. */
  reset(): void {
    for (const lane of this.lanes.values()) {
      delete lane.pausedUntil
      for (const f of lane.inflight) delete f.sentAt
    }
  }

  /**
   * Drops every queued or in-flight envelope whose id or cause (hex) is in
   * `ids`, so a reset does not resend it. For envelopes that belong to a
   * connection that ended: a stream_open, its cancel and its chunks.
   */
  withdraw(ids: ReadonlySet<string>): void {
    if (ids.size === 0) return
    const gone = (env: Envelope) => ids.has(idHex(env.id)) || (env.cause !== undefined && ids.has(idHex(env.cause)))
    for (const [key, lane] of this.lanes) {
      const before = lane.inflight.length + waitingLen(lane)
      lane.inflight = lane.inflight.filter((f) => {
        if (!gone(f.env)) return true
        this.index.delete(f.id)
        return false
      })
      lane.waiting = lane.waiting.slice(lane.head).filter((env) => {
        if (!gone(env)) return true
        this.index.delete(idHex(env.id))
        return false
      })
      lane.head = 0
      this.count -= before - (lane.inflight.length + lane.waiting.length)
      if (isEmpty(lane) && lane.pausedUntil === undefined) this.lanes.delete(key)
    }
  }

  /** When the oldest written and unacked envelope was written; rewound ones do not count. */
  oldestUnackedAt(): number | undefined {
    let oldest: number | undefined
    for (const lane of this.lanes.values()) {
      for (const f of lane.inflight) {
        if (f.sentAt !== undefined && (oldest === undefined || f.sentAt < oldest)) oldest = f.sentAt
      }
    }
    return oldest
  }

  /** The earliest end of a pause, after `nowMs`, on a lane with something to write. */
  nextWakeAt(nowMs: number): number | undefined {
    let next: number | undefined
    for (const lane of this.lanes.values()) {
      const until = lane.pausedUntil
      if (until === undefined || until <= nowMs) continue
      if (waitingLen(lane) === 0 && lane.inflight.every((f) => f.sentAt !== undefined)) continue
      if (next === undefined || until < next) next = until
    }
    return next
  }

  /** Queued plus in-flight envelopes. */
  get pending(): number {
    return this.count
  }
}
