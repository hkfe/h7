// The generated Transport over a link (Decisions 4 to 6). Calls and
// streams are matched by `cause`; stream items wait in a bounded mailbox.
// All of a client's streams share one lane (gateway/main to this client),
// so a full mailbox makes the Inbox answer busy for that whole lane:
// callers of open() must read or cancel what they open (H7Client does).

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import type { Address } from "../address.js"
import { type Clock, realClock, type Timer } from "../clock.js"
import { type Envelope, envelope, type Kind } from "../envelope.js"
import { H7Error, type ProblemWarnings } from "../errors.js"
import { idHex, type MsgIdGen } from "../msgid.js"
import { AsyncQueue } from "../queue.js"
import { Signal } from "../signal.js"
import { CallSchema, EventSchema, ReplySchema, type ServiceError, StreamCloseSchema } from "../gen/pb/h7/svc/common_pb.js"
import { BusySchema } from "../gen/pb/h7/svc/gateway_pb.js"
import type { Transport } from "../gen/transport.js"
import { Codes } from "../gen/errors.js"

export const CLIENT_MAILBOX = 1024
export const ATTACH_QUEUE = 256
export const BUSY_WAIT_MS = 120_000
const BUSY_DEFAULT_MS = 50
const BUSY_MAX_MS = 30_000

export interface RpcOptions {
  send: (env: Envelope) => void
  local: Address
  node: Address
  gen: MsgIdGen
  addressOf?: (service: string) => Address
  mailbox?: number
  busyWaitMs?: number
  /** Where an error thrown by a listen or subscribe handler goes (default Signal.onError). */
  onError?: (e: unknown) => void
  /** Drops unacked envelopes by id or cause (hex) from the link's outbox (Dialer.withdraw). */
  withdraw?: (ids: ReadonlySet<string>) => void
  /** The busy waits' and the limit windows' time (default realClock). */
  clock?: Clock
  /** Where a server error with a code this client does not know is reported (H7Client.warnings). */
  warnings?: ProblemWarnings
}

export interface StreamHandle {
  readonly id: Uint8Array
  readonly items: AsyncIterable<Uint8Array>
  readonly ended: Promise<H7Error | undefined>
  cancel(): void
}

export function serviceAddress(node: Address, service: string): Address {
  return service === "gateway" ? node.child("gateway", "main") : node.child("svc", service)
}

/** A server's error as an H7Error, classified by its Problem, else by CODES (an unknown code warns on `warnings`). */
export function fromServiceError(e: ServiceError | undefined, warnings?: ProblemWarnings): H7Error {
  if (!e) return H7Error.sdk(Codes.SDK_DECODE, "an error with no body")
  let retryAfterMs: number | undefined
  if (e.code === Codes.BUSY && e.details.length > 0) {
    try {
      retryAfterMs = Number(fromBinary(BusySchema, e.details).retryAfterMs)
    } catch {
      // Not a gateway.Busy: the default wait applies.
    }
  }
  return new H7Error(e.code, e.message, {
    next: e.next,
    cause: e.cause,
    details: e.details,
    ...(retryAfterMs === undefined ? {} : { retryAfterMs }),
    problem: e.problem,
    from: "server",
    ...(warnings ? { warnings } : {}),
  })
}

/** An invoke that waits in a limit's queue; `wake` is set while it sleeps. */
interface Waiter {
  wake?: () => void
}

/** A limit window (AttachInfo.limits): send times in the window, and the paced invokes in arrival order. */
interface Bucket {
  count: number
  perMs: number
  sent: number[]
  queue: Waiter[]
}

interface OpenStream {
  queue: AsyncQueue<Uint8Array>
  end: (e: H7Error | undefined) => void
  to: Address
}

export class Rpc implements Transport {
  private readonly calls = new Map<string, { resolve: (b: Uint8Array) => void; reject: (e: H7Error) => void }>()
  private readonly streams = new Map<string, OpenStream>()
  private readonly events = new Map<string, Set<(b: Uint8Array) => void>>()
  private readonly remotes = new Map<string, Set<(b: Uint8Array) => void>>()
  private readonly reliable: { name: string; body: Uint8Array }[] = []
  private readonly latest = new Map<string, Uint8Array>()
  private readonly mailbox: number
  private readonly clock: Clock
  private attach: Uint8Array | undefined
  private closedWith: H7Error | undefined
  private waitingNow = 0
  private buckets = new Map<string, Bucket>()
  // Wakers of every sleep in progress, so close() ends them at once.
  private readonly sleepers = new Set<() => void>()
  readonly waiting = new Signal<number>()

  constructor(private readonly o: RpcOptions) {
    this.mailbox = o.mailbox ?? CLIENT_MAILBOX
    this.clock = o.clock ?? realClock
  }

  addressOf(service: string): Address {
    return this.o.addressOf?.(service) ?? serviceAddress(this.o.node, service)
  }

  /**
   * `sent`, when given, gets the id of each envelope the call goes out in (a
   * busy reply sends it again in a new one). The server keeps it as the
   * `cause` of what the call logs, so a client can match the two (`send`).
   */
  call(service: string, method: string, request: Uint8Array, sent?: (id: Uint8Array) => void): Promise<Uint8Array> {
    return this.request(service, { case: "method", value: method }, request, sent)
  }

  invoke(service: string, remote: string, payload: Uint8Array): Promise<Uint8Array> {
    return this.request("gateway", { case: "remote", value: `${service}.${remote}` }, payload)
  }

  stream(service: string, method: string, request: Uint8Array): AsyncIterable<Uint8Array> {
    const h = this.open(service, method, request)
    return {
      [Symbol.asyncIterator]: () => {
        const it = h.items[Symbol.asyncIterator]()
        return {
          next: async () => {
            const r = await it.next()
            if (r.done) {
              const e = await h.ended
              if (e) throw e
            }
            return r
          },
          return: async () => {
            h.cancel()
            return { done: true, value: undefined }
          },
        }
      },
    }
  }

  open(service: string, method: string, request: Uint8Array): StreamHandle {
    this.alive()
    const to = this.addressOf(service)
    const env = this.out("stream_open", to, toBinary(CallSchema, create(CallSchema, { target: { case: "method", value: method }, args: request })))
    const key = idHex(env.id)
    const queue = new AsyncQueue<Uint8Array>()
    let end!: (e: H7Error | undefined) => void
    const ended = new Promise<H7Error | undefined>((resolve) => {
      end = (e) => {
        if (!this.streams.delete(key)) return
        queue.close()
        resolve(e)
      }
    })
    this.streams.set(key, { queue, end, to })
    try {
      this.o.send(env)
    } catch (e) {
      this.streams.delete(key)
      queue.close()
      throw e
    }
    const items: AsyncIterable<Uint8Array> = {
      [Symbol.asyncIterator]: () => ({
        async next() {
          const v = await queue.next()
          if (v === undefined) return { done: true, value: undefined }
          return { done: false, value: v }
        },
      }),
    }
    return {
      id: env.id,
      items,
      ended,
      cancel: () => {
        if (!this.streams.has(key)) return
        end(undefined)
        if (this.closedWith) return
        try {
          this.o.send(this.out("cancel", to, new Uint8Array(), env.id))
        } catch {
          // The link is closing: the node drops the stream with it.
        }
      },
    }
  }

  subscribe(service: string, event: string, fn: (payload: Uint8Array) => void): () => void {
    return this.on(this.events, `${this.addressOf(service)} ${event}`, fn)
  }

  listen(service: string, remote: string, fn: (payload: Uint8Array) => void): () => void {
    return this.on(this.remotes, `${service}.${remote}`, fn)
  }

  fire(service: string, remote: string, payload: Uint8Array, unreliable: boolean): void {
    this.alive()
    const name = `${service}.${remote}`
    if (!this.attach) {
      if (unreliable) this.latest.set(name, payload)
      else if (this.reliable.length < ATTACH_QUEUE) this.reliable.push({ name, body: payload })
      else throw H7Error.sdk(Codes.SDK_NOT_ATTACHED, `${ATTACH_QUEUE} remote events already wait`)
      return
    }
    this.sendEvent(name, payload)
  }

  setAttach(id: Uint8Array | undefined): void {
    this.attach = id
    if (!id) return
    for (const { name, body } of this.reliable.splice(0)) this.sendEvent(name, body)
    for (const [name, body] of this.latest) this.sendEvent(name, body)
    this.latest.clear()
  }

  /** Replaces the limits. A kept remote keeps its window and queue; waiters of a dropped one send at once. */
  setLimits(limits: readonly { remote: string; count: number; perSecs: number }[]): void {
    const next = new Map<string, Bucket>()
    for (const l of limits) {
      if (!(l.count > 0 && l.perSecs > 0)) continue
      const b = this.buckets.get(l.remote) ?? { count: 0, perMs: 0, sent: [], queue: [] }
      b.count = l.count
      b.perMs = l.perSecs * 1000
      next.set(l.remote, b)
    }
    const old = this.buckets
    this.buckets = next
    for (const [remote, b] of old) {
      // The head re-reads its window; every waiter of a dropped limit leaves in order.
      if (next.has(remote)) b.queue[0]?.wake?.()
      else for (const w of [...b.queue]) w.wake?.()
    }
  }

  deliver(env: Envelope): boolean {
    const key = env.cause ? idHex(env.cause) : undefined
    switch (env.kind) {
      case "reply": {
        const pending = key === undefined ? undefined : this.calls.get(key)
        if (!pending || key === undefined) return true
        this.calls.delete(key)
        try {
          const r = fromBinary(ReplySchema, env.payload)
          if (r.result.case === "ok") pending.resolve(r.result.value)
          else pending.reject(fromServiceError(r.result.value, this.o.warnings))
        } catch (e) {
          pending.reject(H7Error.sdk(Codes.SDK_DECODE, (e as Error).message))
        }
        return true
      }
      case "stream_chunk": {
        const s = key === undefined ? undefined : this.streams.get(key)
        if (!s) return true
        if (this.buffered() >= this.mailbox) return false
        try {
          const r = fromBinary(ReplySchema, env.payload)
          if (r.result.case === "ok") {
            s.queue.push(r.result.value)
          } else {
            s.end(fromServiceError(r.result.value, this.o.warnings))
          }
        } catch (e) {
          s.end(H7Error.sdk(Codes.SDK_DECODE, (e as Error).message))
        }
        return true
      }
      case "stream_close": {
        const s = key === undefined ? undefined : this.streams.get(key)
        if (!s) return true
        try {
          const c = fromBinary(StreamCloseSchema, env.payload)
          s.end(c.error ? fromServiceError(c.error, this.o.warnings) : undefined)
        } catch (e) {
          s.end(H7Error.sdk(Codes.SDK_DECODE, (e as Error).message))
        }
        return true
      }
      case "event": {
        let ev
        try {
          ev = fromBinary(EventSchema, env.payload)
        } catch {
          return true
        }
        const fns = ev.name.case === "remote" ? this.remotes.get(ev.name.value) : ev.name.case === "event" ? this.events.get(`${env.from} ${ev.name.value}`) : undefined
        for (const fn of [...(fns ?? [])]) {
          try {
            fn(ev.body)
          } catch (e) {
            ;(this.o.onError ?? Signal.onError)(e)
          }
        }
        return true
      }
      default:
        return true
    }
  }

  /**
   * The connection dropped. Streams live on one connection, so they end, and
   * their unacked opens, cancels and chunks (the attach's events too) are
   * withdrawn: resent on the next connection, an old attach open would attach
   * there before the new one. Calls stay: they are resent and answered.
   */
  reconnected(): void {
    const ids = new Set<string>(this.streams.keys())
    if (this.attach) ids.add(idHex(this.attach))
    this.attach = undefined
    for (const s of [...this.streams.values()]) s.end(H7Error.sdk(Codes.SDK_RECONNECTED))
    this.o.withdraw?.(ids)
  }

  close(error: H7Error = H7Error.sdk(Codes.SDK_CLOSED)): void {
    this.closedWith = error
    for (const [k, c] of this.calls) {
      this.calls.delete(k)
      c.reject(error)
    }
    for (const s of [...this.streams.values()]) s.end(error)
    this.reliable.length = 0
    this.latest.clear()
    for (const wake of [...this.sleepers]) wake()
  }

  /** Unread items of the streams still open (ended streams no longer count). */
  private buffered(): number {
    let n = 0
    for (const s of this.streams.values()) n += s.queue.size
    return n
  }

  private async request(service: string, target: { case: "method" | "remote"; value: string }, args: Uint8Array, sent?: (id: Uint8Array) => void): Promise<Uint8Array> {
    const remote = target.case === "remote" ? target.value : undefined
    const deadline = this.clock.now() + (this.o.busyWaitMs ?? BUSY_WAIT_MS)
    for (;;) {
      // Send at once when there is room and no invoke waits: only a paced invoke yields first.
      // Every send of a limited remote takes a slot, busy resends too.
      let reply: Promise<Uint8Array>
      if (remote === undefined || this.take(remote)) {
        reply = this.once(service, target, args, sent)
      } else {
        // The head of the queue leaves only after its send, so a later invoke cannot overtake it.
        const leave = await this.pace(remote)
        try {
          reply = this.once(service, target, args, sent)
        } finally {
          leave()
        }
      }
      try {
        return await reply
      } catch (e) {
        if (!(e instanceof H7Error) || e.code !== Codes.BUSY) throw e
        // A hint of 0 is no hint: the default applies.
        const wait = Math.min(Math.max(e.retryAfterMs || BUSY_DEFAULT_MS, 1), BUSY_MAX_MS)
        if (this.clock.now() + wait > deadline) throw e
        this.setWaiting(1)
        try {
          await this.sleep(wait)
        } finally {
          this.setWaiting(-1)
        }
      }
    }
  }

  private once(service: string, target: { case: "method" | "remote"; value: string }, args: Uint8Array, sent?: (id: Uint8Array) => void): Promise<Uint8Array> {
    this.alive()
    const env = this.out("call", this.addressOf(service), toBinary(CallSchema, create(CallSchema, { target, args })))
    sent?.(env.id)
    return new Promise((resolve, reject) => {
      const key = idHex(env.id)
      this.calls.set(key, { resolve, reject })
      try {
        this.o.send(env)
      } catch (e) {
        this.calls.delete(key)
        reject(e instanceof H7Error ? e : H7Error.sdk(Codes.SDK_CLOSED, (e as Error).message))
      }
    })
  }

  /** Records a send of a limited remote when its window has room and no invoke waits (or it has no limit). */
  private take(remote: string): boolean {
    const b = this.buckets.get(remote)
    if (!b) return true
    const now = this.clock.now()
    prune(b, now)
    if (b.queue.length > 0 || b.sent.length >= b.count) return false
    b.sent.push(now)
    return true
  }

  /**
   * Waits its turn in the remote's queue (first in, first out) until the window has room, and
   * records the slot. Returns `leave`, which the caller runs right after its send so the next
   * waiter goes on. Counts as waiting once.
   */
  private async pace(remote: string): Promise<() => void> {
    const b = this.buckets.get(remote)
    if (!b) return () => {}
    const me: Waiter = {}
    b.queue.push(me)
    const leave = () => {
      const i = b.queue.indexOf(me)
      if (i < 0) return
      b.queue.splice(i, 1)
      if (i === 0) b.queue[0]?.wake?.()
    }
    this.setWaiting(1)
    try {
      for (;;) {
        this.alive()
        // The limit was dropped: send now.
        if (this.buckets.get(remote) !== b) return leave
        if (b.queue[0] === me) {
          const now = this.clock.now()
          prune(b, now)
          if (b.sent.length < b.count) {
            b.sent.push(now)
            return leave
          }
          await this.sleep(Math.max(1, b.perMs - (now - (b.sent[0] ?? now))), me)
        } else {
          await this.sleep(undefined, me)
        }
      }
    } catch (e) {
      leave()
      throw e
    } finally {
      this.setWaiting(-1)
    }
  }

  /** A timer (none when `ms` is undefined) that close() and `w.wake` also end; the caller checks alive() after it. */
  private sleep(ms: number | undefined, w?: Waiter): Promise<void> {
    return new Promise((resolve) => {
      let timer: Timer | undefined
      const wake = () => {
        timer?.cancel()
        this.sleepers.delete(wake)
        if (w && w.wake === wake) w.wake = undefined
        resolve()
      }
      if (ms !== undefined) timer = this.clock.setTimer(wake, ms)
      this.sleepers.add(wake)
      if (w) w.wake = wake
    })
  }

  private setWaiting(d: number): void {
    this.waitingNow += d
    this.waiting.fire(this.waitingNow)
  }

  private sendEvent(name: string, body: Uint8Array): void {
    if (!this.attach) return
    this.o.send(this.out("stream_chunk", this.addressOf("gateway"), toBinary(EventSchema, create(EventSchema, { name: { case: "remote", value: name }, body })), this.attach))
  }

  private on(map: Map<string, Set<(b: Uint8Array) => void>>, key: string, fn: (b: Uint8Array) => void): () => void {
    let set = map.get(key)
    if (!set) {
      set = new Set()
      map.set(key, set)
    }
    set.add(fn)
    return () => void set.delete(fn)
  }

  private out(kind: Kind, to: Address, payload: Uint8Array, cause?: Uint8Array): Envelope {
    return envelope(kind, this.o.local, to, payload, this.o.gen, cause ? { cause } : {})
  }

  private alive(): void {
    if (this.closedWith) throw this.closedWith
  }
}

/** Drops the send times that left the window. */
function prune(b: Bucket, now: number): void {
  while (b.sent.length > 0 && now - (b.sent[0] ?? 0) >= b.perMs) b.sent.shift()
}
