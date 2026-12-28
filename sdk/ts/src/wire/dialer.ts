// A client's link to its node: dial, handshake, run a Link, and on a drop
// redial with backoff (100 ms doubling to 10 s). The outbox and the inbox
// outlive connections, so unacked envelopes are resent on the next one
// and duplicates of delivered ones are dropped.

import type { Address } from "../address.js"
import { type Clock, realClock, type Timer } from "../clock.js"
import type { Envelope } from "../envelope.js"
import { asH7, H7Error, serverText } from "../errors.js"
import { MsgIdGen } from "../msgid.js"
import { Signal } from "../signal.js"
import { DEFAULT_WIRE, type WireConfig } from "./config.js"
import type { Conn } from "./conn.js"
import { clientHello, dialHandshake, type ExpectedServer, type Peer } from "./handshake.js"
import { type Deliver, Inbox } from "./inbox.js"
import type { Signer } from "./keys.js"
import { Link, type LinkEnd } from "./link.js"
import { Outbox } from "./outbox.js"

export type LinkStatus = "connecting" | "up" | "down" | "closed"
export type DialFn = (endpoint: string, cfg: WireConfig) => Promise<Conn>

export interface DialerOptions {
  endpoint: string
  addr: Address
  signer: Signer
  /** The node this client must reach: its address and key (clientHello). */
  server?: ExpectedServer
  dial: DialFn
  deliver: Deliver
  cfg?: WireConfig
  gen?: MsgIdGen
  /** The backoff's, the handshake's and the link's timers (default realClock). */
  clock?: Clock
  /** Overrides clock.now for the link. */
  now?: () => number
  /** After the first connection, give up when this many redials in a row fail (default: never). */
  maxRedials?: number
}

/** Refusals that never get better by redialing with the same key and version. */
export const FATAL_CODES: ReadonlySet<string> = new Set([
  "h7/wire_not_admitted",
  "h7/wire_refused",
  "h7/wire_version",
  "h7/wire_feature_missing",
  "h7/wire_bad_key",
  "h7/wire_bad_proof",
  "h7/wire_peer_key",
  "h7/sdk_refused",
  "h7/sdk_wrong_server",
  // Not a refusal: the node's key is missing from the home, which no redial adds.
  "h7/sdk_node_key",
])

/**
 * What a client shows when the link ends for good: the error's message and,
 * when not empty, its `next` on its own line, both as the SDK gives them. A
 * next step the message already ends with (a version refusal's upgrade step
 * is in its message, for clients that show only the message) is shown once.
 * Undefined for a code not in FATAL_CODES, so the client shows its usual
 * lost-connection text. Clients add no words of their own (design section 4).
 */
export function refusalText(error: Pick<H7Error, "code" | "message" | "next">): string | undefined {
  if (!FATAL_CODES.has(error.code)) return undefined
  return serverText(error)
}

export class Dialer {
  readonly status = new Signal<LinkStatus>()
  /** Each new connection, after the handshake and before anything is resent. */
  readonly connected = new Signal<{ peer: Peer; first: boolean }>()
  /** The dialer gave up; status is "closed". */
  readonly gone = new Signal<H7Error>()
  private readonly cfg: WireConfig
  private readonly outbox: Outbox
  private readonly inbox: Inbox
  private readonly generator: MsgIdGen
  private readonly clock: Clock
  private current: LinkStatus = "down"
  private link: Link | undefined
  private linkPeer: Peer | undefined
  private closing = false
  private everUp = false
  private started: Promise<Peer> | undefined
  private wake: (() => void) | undefined
  // The conn of a dial still in its handshake, so close() can end it.
  private pending: Conn | undefined

  constructor(private readonly opts: DialerOptions) {
    this.cfg = opts.cfg ?? DEFAULT_WIRE
    this.generator = opts.gen ?? new MsgIdGen()
    this.clock = opts.clock ?? realClock
    this.outbox = new Outbox(this.cfg)
    this.inbox = new Inbox(this.cfg, this.generator)
  }

  get state(): LinkStatus {
    return this.current
  }

  get peer(): Peer | undefined {
    return this.linkPeer
  }

  get gen(): MsgIdGen {
    return this.generator
  }

  /** Resolves at the first connection; rejects with the first dial's error (the caller may start a server and retry). */
  start(): Promise<Peer> {
    this.started ??= new Promise((resolve, reject) => {
      void this.run(resolve, reject)
    })
    return this.started
  }

  /** Queued in the outbox, kept across reconnects, written when credit allows. */
  send(env: Envelope): void {
    if (this.closing || this.current === "closed") throw H7Error.sdk("h7/sdk_closed")
    this.outbox.push(env)
    this.link?.kick()
  }

  /** Drops unacked envelopes by id or cause (hex) so the next connection does not resend them (Outbox.withdraw). */
  withdraw(ids: ReadonlySet<string>): void {
    this.outbox.withdraw(ids)
  }

  async close(): Promise<void> {
    this.closing = true
    this.wake?.()
    await this.pending?.close().catch(() => {})
    await this.link?.close()
    this.set("closed")
  }

  private set(s: LinkStatus): void {
    if (this.current === s || this.current === "closed") return
    this.current = s
    this.status.fire(s)
  }

  private async connectOnce(): Promise<{ conn: Conn; peer: Peer }> {
    const conn = await this.opts.dial(this.opts.endpoint, this.cfg)
    this.pending = conn
    try {
      if (this.closing) throw H7Error.sdk("h7/sdk_closed", "closed while dialing")
      const peer = await dialHandshake(conn, clientHello(this.opts.addr, this.opts.signer, this.opts.server), this.cfg.handshakeTimeoutMs, this.generator, this.clock)
      return { conn, peer }
    } catch (e) {
      await conn.close().catch(() => {})
      throw e
    } finally {
      this.pending = undefined
    }
  }

  private async run(resolve: (p: Peer) => void, reject: (e: H7Error) => void): Promise<void> {
    let delay = this.cfg.redialInitialMs
    let failures = 0
    while (!this.closing) {
      this.set("connecting")
      let got: { conn: Conn; peer: Peer }
      try {
        got = await this.connectOnce()
      } catch (e) {
        if (this.closing) break
        const err = asH7(e)
        failures++
        const fatal = FATAL_CODES.has(err.code)
        const giveUp = !this.everUp || fatal || (this.opts.maxRedials !== undefined && failures >= this.opts.maxRedials)
        if (giveUp) {
          this.set("closed")
          if (this.everUp) this.gone.fire(err)
          else reject(err)
          return
        }
        this.set("down")
        await this.sleep(delay)
        delay = Math.min(delay * 2, this.cfg.redialMaxMs)
        continue
      }
      if (this.closing) {
        await got.conn.close().catch(() => {})
        break
      }
      failures = 0
      this.linkPeer = got.peer
      this.outbox.reset()
      const link = new Link({
        conn: got.conn,
        peer: got.peer,
        local: this.opts.addr,
        cfg: this.cfg,
        gen: this.generator,
        outbox: this.outbox,
        inbox: this.inbox,
        deliver: this.opts.deliver,
        clock: this.clock,
        ...(this.opts.now ? { now: this.opts.now } : {}),
      })
      this.link = link
      const first = !this.everUp
      this.everUp = true
      this.set("up")
      // Before link.start(), so handlers run before anything is resent.
      this.connected.fire({ peer: got.peer, first })
      if (first) resolve(got.peer)
      const end: LinkEnd = await link.start()
      this.link = undefined
      if (this.closing) break
      this.set("down")
      if (end.reason === "protocol" || end.reason === "timeout") {
        // A node that breaks the link right after the handshake would
        // otherwise be redialed in a tight loop: keep backing off.
        await this.sleep(delay)
        delay = Math.min(delay * 2, this.cfg.redialMaxMs)
      } else {
        delay = this.cfg.redialInitialMs
        await this.sleep(delay)
      }
    }
    this.set("closed")
    if (!this.everUp) reject(H7Error.sdk("h7/sdk_closed", "closed before the first connection"))
  }

  private sleep(ms: number): Promise<void> {
    if (this.closing) return Promise.resolve()
    return new Promise((resolve) => {
      let t: Timer | undefined
      const done = () => {
        t?.cancel()
        if (this.wake === done) this.wake = undefined
        resolve()
      }
      t = this.clock.setTimer(done, ms)
      this.wake = done
    })
  }
}
