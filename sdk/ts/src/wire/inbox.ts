// The receiving side of a link (Plan 3 decisions 4 to 6): dedupe, the
// lane gate that keeps order after a busy, and the ack or busy answer.
//
// Not ported from h7-wire's Inbox, on purpose: the peer window limit. It
// defends the server against a peer that ignores busy; the SDK's only
// peer is the server, whose outbox honours busy. Blocked lanes are capped
// at `cfg.dedupeSenders` (expired blocks go first, then the oldest), so a
// lane that is never sent on again cannot hold memory forever. The busy
// hint is `cfg.busyHintMs` (Plan 3 decision 4), not a mailbox estimate.

import { ackFor, busyFor, type Envelope, isControl, laneOf } from "../envelope.js"
import { H7Error } from "../errors.js"
import { idHex, type MsgIdGen } from "../msgid.js"
import type { WireConfig } from "./config.js"
import { DedupeWindow } from "./dedupe.js"
import { Codes } from "../gen/errors.js"

/** Hands an envelope to its mailbox; false means the mailbox is full. */
export type Deliver = (env: Envelope) => boolean
export type Outcome = { kind: "delivered" | "duplicate" | "busy"; reply: Envelope }

export class Inbox {
  private readonly dedupe: DedupeWindow
  // A lane blocked on a refused id: every other id on it gets busy until
  // that id is delivered or the block expires.
  private readonly blocked = new Map<string, { id: string; until: number }>()

  constructor(
    private readonly cfg: WireConfig,
    private readonly gen: MsgIdGen,
  ) {
    this.dedupe = new DedupeWindow(cfg.dedupeWindow, cfg.dedupeSenders)
  }

  /** Decides one data envelope. The caller writes `reply` at once. */
  receive(env: Envelope, deliver: Deliver, nowMs: number): Outcome {
    if (isControl(env.kind)) throw H7Error.sdk(Codes.SDK_PROTOCOL, `a ${env.kind} reached the inbox`)
    const id = idHex(env.id)
    const from = env.from.toString()
    if (this.dedupe.seen(from, id)) return { kind: "duplicate", reply: ackFor(env, this.gen) }
    const lane = laneOf(env)
    let block = this.blocked.get(lane)
    if (block && block.until <= nowMs) {
      this.blocked.delete(lane)
      block = undefined
    }
    if (block && block.id !== id) return this.busy(env)
    if (!deliver(env)) {
      this.block(lane, id, nowMs)
      return this.busy(env)
    }
    this.dedupe.record(from, id)
    if (block) this.blocked.delete(lane)
    return { kind: "delivered", reply: ackFor(env, this.gen) }
  }

  /** Blocks `lane` on `id`, making room first if the cap is reached. */
  private block(lane: string, id: string, nowMs: number): void {
    const cap = Math.max(1, Math.floor(this.cfg.dedupeSenders) || 0)
    if (!this.blocked.has(lane) && this.blocked.size >= cap) {
      for (const [key, b] of this.blocked) {
        if (b.until <= nowMs) this.blocked.delete(key)
      }
      if (this.blocked.size >= cap) {
        const oldest = this.blocked.keys().next()
        if (!oldest.done) this.blocked.delete(oldest.value)
      }
    }
    this.blocked.set(lane, { id, until: nowMs + this.cfg.laneBlockTtlMs })
  }

  private busy(env: Envelope): Outcome {
    return { kind: "busy", reply: busyFor(env, this.cfg.busyHintMs, this.gen) }
  }
}
