// The generated Transport over a link (Decisions 4 to 6). Calls and
// streams are matched by `cause`; stream items wait in a bounded mailbox.
// All of a client's streams share one lane (gateway/main to this client),
// so a full mailbox makes the Inbox answer busy for that whole lane:
// callers of open() must read or cancel what they open (H7Client does).

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import type { Address } from "../address.js"
import { type Envelope, envelope, type Kind } from "../envelope.js"
import { H7Error } from "../errors.js"
import { idHex, type MsgIdGen } from "../msgid.js"
import { AsyncQueue } from "../queue.js"
import { Signal } from "../signal.js"
import { CallSchema, EventSchema, ReplySchema, type ServiceError, StreamCloseSchema } from "../gen/pb/h7/svc/common_pb.js"
// gateway.Busy { retry_after_ms = 1 } has the same bytes; switch to gateway_pb once Task 6 regenerates it.
import { BusySchema } from "../gen/pb/h7/wire/v1/link_pb.js"
import type { Transport } from "../gen/transport.js"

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

export function fromServiceError(e: ServiceError | undefined): H7Error {
  if (!e) return H7Error.sdk("h7/sdk_decode", "an error with no body")
  let retryAfterMs: number | undefined
  if (e.code === "h7/busy" && e.details.length > 0) {
    try {
      retryAfterMs = Number(fromBinary(BusySchema, e.details).retryAfterMs)
    } catch {
      // Not a gateway.Busy: the default wait applies.
    }
  }
  return new H7Error(e.code, e.message, { next: e.next, cause: e.cause, details: e.details, ...(retryAfterMs === undefined ? {} : { retryAfterMs }) })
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
  private attach: Uint8Array | undefined
  private closedWith: H7Error | undefined
  private waitingNow = 0
  private readonly buckets = new Map<string, { count: number; perMs: number; sent: number[] }>()
  // Wakers of every sleep in progress, so close() ends them at once.
  private readonly sleepers = new Set<() => void>()
  readonly waiting = new Signal<number>()

  constructor(private readonly o: RpcOptions) {
    this.mailbox = o.mailbox ?? CLIENT_MAILBOX
  }

  addressOf(service: string): Address {
    return this.o.addressOf?.(service) ?? serviceAddress(this.o.node, service)
  }

  call(service: string, method: string, request: Uint8Array): Promise<Uint8Array> {
    return this.request(service, { case: "method", value: method }, request)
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
    const items: AsyncIterable<Uint8Array> = {
      [Symbol.asyncIterator]: () => ({
        async next() {
          const v = await queue.next()
          if (v === undefined) return { done: true, value: undefined }
          return { done: false, value: v }
        },
      }),
    }
    this.o.send(env)
    return {
      id: env.id,
      items,
      ended,
      cancel: () => {
        if (!this.streams.has(key)) return
        end(undefined)
        if (!this.closedWith) this.o.send(this.out("cancel", to, new Uint8Array(), env.id))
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
      else throw H7Error.sdk("h7/sdk_not_attached", `${ATTACH_QUEUE} remote events already wait`)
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

  setLimits(limits: readonly { remote: string; count: number; perSecs: number }[]): void {
    this.buckets.clear()
    for (const l of limits) if (l.count > 0 && l.perSecs > 0) this.buckets.set(l.remote, { count: l.count, perMs: l.perSecs * 1000, sent: [] })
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
          else pending.reject(fromServiceError(r.result.value))
        } catch (e) {
          pending.reject(H7Error.sdk("h7/sdk_decode", (e as Error).message))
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
            s.end(fromServiceError(r.result.value))
          }
        } catch (e) {
          s.end(H7Error.sdk("h7/sdk_decode", (e as Error).message))
        }
        return true
      }
      case "stream_close": {
        const s = key === undefined ? undefined : this.streams.get(key)
        if (!s) return true
        try {
          const c = fromBinary(StreamCloseSchema, env.payload)
          s.end(c.error ? fromServiceError(c.error) : undefined)
        } catch (e) {
          s.end(H7Error.sdk("h7/sdk_decode", (e as Error).message))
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
            queueMicrotask(() => {
              throw e
            })
          }
        }
        return true
      }
      default:
        return true
    }
  }

  reconnected(): void {
    this.attach = undefined
    for (const s of [...this.streams.values()]) s.end(H7Error.sdk("h7/sdk_reconnected"))
  }

  close(error: H7Error = H7Error.sdk("h7/sdk_closed")): void {
    this.closedWith = error
    for (const [k, c] of this.calls) {
      this.calls.delete(k)
      c.reject(error)
    }
    for (const s of [...this.streams.values()]) s.end(error)
    for (const wake of [...this.sleepers]) wake()
  }

  /** Unread items of the streams still open (ended streams no longer count). */
  private buffered(): number {
    let n = 0
    for (const s of this.streams.values()) n += s.queue.size
    return n
  }

  private async request(service: string, target: { case: "method" | "remote"; value: string }, args: Uint8Array): Promise<Uint8Array> {
    // Send at once when there is room: only a paced invoke yields first.
    if (target.case === "remote" && !this.take(target.value)) await this.pace(target.value)
    const deadline = Date.now() + (this.o.busyWaitMs ?? BUSY_WAIT_MS)
    for (;;) {
      try {
        return await this.once(service, target, args)
      } catch (e) {
        if (!(e instanceof H7Error) || e.code !== "h7/busy") throw e
        const wait = Math.min(Math.max(e.retryAfterMs ?? BUSY_DEFAULT_MS, 1), BUSY_MAX_MS)
        if (Date.now() + wait > deadline) throw e
        this.setWaiting(1)
        try {
          await this.sleep(wait)
        } finally {
          this.setWaiting(-1)
        }
      }
    }
  }

  private once(service: string, target: { case: "method" | "remote"; value: string }, args: Uint8Array): Promise<Uint8Array> {
    this.alive()
    const env = this.out("call", this.addressOf(service), toBinary(CallSchema, create(CallSchema, { target, args })))
    return new Promise((resolve, reject) => {
      this.calls.set(idHex(env.id), { resolve, reject })
      this.o.send(env)
    })
  }

  /** Records a send of a limited remote when its window has room (or it has no limit). */
  private take(remote: string): boolean {
    const b = this.buckets.get(remote)
    if (!b) return true
    const now = Date.now()
    while (b.sent.length > 0 && now - (b.sent[0] ?? 0) >= b.perMs) b.sent.shift()
    if (b.sent.length >= b.count) return false
    b.sent.push(now)
    return true
  }

  /** Waits until a limited remote has room in its window (AttachInfo.limits); counts as waiting once. */
  private async pace(remote: string): Promise<void> {
    this.setWaiting(1)
    try {
      for (;;) {
        this.alive()
        if (this.take(remote)) return
        const b = this.buckets.get(remote)
        if (!b) return
        const now = Date.now()
        await this.sleep(Math.max(1, b.perMs - (now - (b.sent[0] ?? now))))
      }
    } finally {
      this.setWaiting(-1)
    }
  }

  /** A timer that close() also ends; the caller checks alive() after it. */
  private sleep(ms: number): Promise<void> {
    return new Promise((resolve) => {
      const wake = () => {
        clearTimeout(timer)
        this.sleepers.delete(wake)
        resolve()
      }
      const timer = setTimeout(wake, ms)
      this.sleepers.add(wake)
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
