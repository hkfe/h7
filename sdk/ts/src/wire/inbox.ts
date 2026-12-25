// The receiving side of a link (Plan 3 decisions 4 to 6): dedupe, the
// lane gate that keeps order after a busy, and the ack or busy answer.
//
// Not ported from h7-wire's Inbox, on purpose: the peer window limit and
// the cap on blocked lanes. They defend the server against a peer that
// ignores busy; the SDK's only peer is the server, whose outbox honours
// busy, and a client has a handful of lanes. The busy hint is
// `cfg.busyHintMs` (Plan 3 decision 4), not a mailbox estimate.

import { ackFor, busyFor, type Envelope, isControl, laneOf } from "../envelope.js"
import { H7Error } from "../errors.js"
import { idHex, type MsgIdGen } from "../msgid.js"
import type { WireConfig } from "./config.js"
import { DedupeWindow } from "./dedupe.js"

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
    if (isControl(env.kind)) throw H7Error.sdk("h7/sdk_protocol", `a ${env.kind} reached the inbox`)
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
      this.blocked.set(lane, { id, until: nowMs + this.cfg.laneBlockTtlMs })
      return this.busy(env)
    }
    this.dedupe.record(from, id)
    if (block) this.blocked.delete(lane)
    return { kind: "delivered", reply: ackFor(env, this.gen) }
  }

  private busy(env: Envelope): Outcome {
    return { kind: "busy", reply: busyFor(env, this.cfg.busyHintMs, this.gen) }
  }
}
