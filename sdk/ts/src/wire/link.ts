// One connection's delivery loop (Plan 3 decisions 3 to 6, 9 and 12):
// inbound checks, acks, busy, credit-limited writes and the ack timeout.

import type { Address } from "../address.js"
import { type Clock, realClock, type Timer } from "../clock.js"
import { busyRetryAfter, type Envelope } from "../envelope.js"
import { asH7, H7Error } from "../errors.js"
import { idHex, type MsgIdGen } from "../msgid.js"
import { Signal } from "../signal.js"
import type { WireConfig } from "./config.js"
import type { Conn } from "./conn.js"
import { type Peer, speaksFor } from "./handshake.js"
import type { Deliver, Inbox } from "./inbox.js"
import type { Outbox } from "./outbox.js"
import { Codes } from "../gen/errors.js"

export interface LinkEnd {
  reason: "closed" | "lost" | "timeout" | "protocol"
  error?: H7Error
}

export interface LinkDeps {
  conn: Conn
  peer: Peer
  local: Address
  cfg: WireConfig
  gen: MsgIdGen
  outbox: Outbox
  inbox: Inbox
  deliver: Deliver
  /** The ack timeout's and the busy waits' timers (default realClock). */
  clock?: Clock
  /** Overrides clock.now. */
  now?: () => number
}

const TICK_MS = 1000

export class Link {
  private readonly clock: Clock
  private readonly now: () => number
  private ended?: LinkEnd
  private finish!: (end: LinkEnd) => void
  private readonly done: Promise<LinkEnd>
  private timer: Timer | undefined
  // One chain for every write, so the order on the conn is the call order.
  private writing: Promise<void> = Promise.resolve()
  private reading = false
  private readonly deliver: Deliver

  constructor(private readonly d: LinkDeps) {
    this.clock = d.clock ?? realClock
    const clock = this.clock
    this.now = d.now ?? (() => clock.now())
    // A deliver that throws is a bug in the handler, not in the peer: the
    // envelope is reported, acked and dropped, so one bad payload cannot
    // end the link and come back first on every reconnect.
    this.deliver = (env) => {
      try {
        return d.deliver(env)
      } catch (e) {
        Signal.onError(e)
        return true
      }
    }
    this.done = new Promise((resolve) => {
      this.finish = resolve
    })
  }

  /** Runs until the connection ends; never rejects. */
  start(): Promise<LinkEnd> {
    if (!this.reading && !this.ended) {
      this.reading = true
      this.kick()
      void this.readLoop()
    }
    return this.done
  }

  /** Something was pushed to the outbox: write what credit allows. */
  kick(): void {
    if (this.ended) return
    const now = this.now()
    for (const env of this.d.outbox.ready(now)) this.write(env)
    this.schedule(now)
  }

  async close(): Promise<void> {
    this.end({ reason: "closed" })
    await this.d.conn.close().catch(() => {})
  }

  private write(env: Envelope): void {
    this.writing = this.writing
      .then(() => (this.ended ? undefined : this.d.conn.send(env)))
      .catch((e) => this.end({ reason: "lost", error: asH7(e) }))
  }

  private schedule(now: number): void {
    this.timer?.cancel()
    if (this.ended) return
    const wake = this.d.outbox.nextWakeAt(now)
    const oldest = this.d.outbox.oldestUnackedAt()
    const deadline = oldest === undefined ? undefined : oldest + this.d.cfg.ackTimeoutMs
    const next = Math.min(wake ?? Infinity, deadline ?? Infinity, now + TICK_MS)
    this.timer = this.clock.setTimer(() => this.tick(), Math.max(0, next - now))
  }

  private tick(): void {
    if (this.ended) return
    const oldest = this.d.outbox.oldestUnackedAt()
    if (oldest !== undefined && this.now() - oldest >= this.d.cfg.ackTimeoutMs) {
      this.end({ reason: "timeout", error: H7Error.sdk(Codes.SDK_TIMEOUT, "no ack in time; reconnecting") })
      return
    }
    this.kick()
  }

  private async readLoop(): Promise<void> {
    for (;;) {
      let env: Envelope | undefined
      try {
        env = await this.d.conn.recv()
      } catch (e) {
        // A transport error (a broken frame, a decode failure) is the
        // peer's fault: report it, and let the dialer keep backing off.
        if (this.ended) return
        return this.end({ reason: "protocol", error: asH7(e, Codes.SDK_PROTOCOL) })
      }
      if (this.ended) return
      if (!env) return this.end({ reason: "lost" })
      const bad = this.check(env)
      if (bad) return this.end({ reason: "protocol", error: bad })
      try {
        this.handle(env)
      } catch (e) {
        // A broken busy payload: a peer fault, so the link ends and the
        // dialer starts over (deliver errors are caught in the constructor).
        return this.end({ reason: "protocol", error: asH7(e, Codes.SDK_PROTOCOL) })
      }
    }
  }

  private check(env: Envelope): H7Error | undefined {
    if (env.ver !== this.d.peer.ver) return H7Error.sdk(Codes.SDK_PROTOCOL, `envelope version ${env.ver}`)
    if (env.grant.kind === "ref") return H7Error.sdk(Codes.SDK_PROTOCOL, "a grant reference was not negotiated")
    if (!speaksFor(this.d.peer, env.from)) return H7Error.sdk(Codes.SDK_SPOOFED, `${env.from}`)
    if (!env.to.isWithin(this.d.local)) return H7Error.sdk(Codes.SDK_PROTOCOL, `an envelope for ${env.to}`)
    return undefined
  }

  private handle(env: Envelope): void {
    const now = this.now()
    if (env.kind === "ack") {
      if (env.cause) this.d.outbox.ack(idHex(env.cause))
      this.kick()
      return
    }
    if (env.kind === "busy") {
      if (env.cause) this.d.outbox.busy(idHex(env.cause), busyRetryAfter(env), now)
      this.schedule(now)
      return
    }
    const out = this.d.inbox.receive(env, this.deliver, now)
    this.write(out.reply)
  }

  /** Ends the link once; the conn is always closed, so a pending read returns. */
  private end(end: LinkEnd): void {
    if (this.ended) return
    this.ended = end
    this.timer?.cancel()
    this.timer = undefined
    void this.d.conn.close().catch(() => {})
    this.finish(end)
  }
}
