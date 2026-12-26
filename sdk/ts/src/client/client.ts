// The SDK's front door (spec 9.3): connect, attach, subscribe to address
// patterns into read-only replicas, follow logs and summaries, answer
// prompts, send presence, and resume all of it after a reconnect.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import type { Address } from "../address.js"
import { H7Error } from "../errors.js"
import {
  AnswerPromptRemoteReplySchema,
  AnswerPromptRemoteSchema,
  type AttachInfo,
  AttachRequestSchema,
  type Failure,
  GrantReplySchema,
  GrantRequestSchema,
  LogRequestSchema,
  PresenceRemoteSchema,
  type ServerEvent,
  ServerEventSchema,
  SummaryRequestSchema,
  TreeRequestSchema,
} from "../gen/pb/h7/svc/gateway_pb.js"
import { LogEntrySchema } from "../gen/pb/log_entry_pb.js"
import { type Mark, markFromPb, markToPb, Replica } from "../replica/replica.js"
import { generatedNodeTypes, type NodeTypes } from "../replica/types.js"
import { Signal } from "../signal.js"
import { type WireConfig, wireConfig } from "../wire/config.js"
import { Dialer, type DialFn, type LinkStatus } from "../wire/dialer.js"
import type { Signer } from "../wire/keys.js"
import { dialWs } from "../wire/ws.js"
import { Rpc, type StreamHandle } from "./rpc.js"
import { LogSub, SummarySub, TreeSub } from "./streams.js"

export const SDK_VERSION = "0.6.0"
const RENEW_BEFORE_MS = 60_000
const RENEW_MIN_MS = 30_000

export interface ConnectOptions {
  endpoint: string
  client: Address
  signer: Signer
  name?: string
  clientVersion?: string
  dial?: DialFn
  wire?: Partial<WireConfig>
  addressOf?: (service: string) => Address
  maxRedials?: number
}

type Sub = { kind: "tree"; sub: TreeSub } | { kind: "summary"; sub: SummarySub } | { kind: "log"; sub: LogSub }

export class H7Client {
  readonly status: Signal<LinkStatus>
  readonly attached = new Signal<AttachInfo>()
  readonly failures = new Signal<Failure>()
  readonly gone: Signal<H7Error>
  readonly transport: Rpc
  readonly types: NodeTypes = generatedNodeTypes()
  private readonly dialer: Dialer
  private readonly subs = new Set<Sub>()
  private readonly handles = new Map<Sub, StreamHandle>()
  private attachInfo: AttachInfo | undefined
  private grantBytes = new Uint8Array()
  private renewTimer: ReturnType<typeof setTimeout> | undefined
  private closing = false
  // True between this connection's AttachInfo and the next drop: subs open only then.
  private attachedNow = false
  // Settles connect(): the first AttachInfo, or the reason the first attach failed.
  private firstAttach: { resolve: () => void; reject: (e: H7Error) => void } | undefined

  private constructor(private readonly opts: ConnectOptions) {
    const cfg = wireConfig(opts.wire)
    let rpc!: Rpc
    this.dialer = new Dialer({
      endpoint: opts.endpoint,
      addr: opts.client,
      signer: opts.signer,
      dial: opts.dial ?? ((endpoint, c) => dialWs(endpoint, c)),
      deliver: (env) => rpc.deliver(env),
      cfg,
      ...(opts.maxRedials === undefined ? {} : { maxRedials: opts.maxRedials }),
    })
    rpc = new Rpc({ send: (env) => this.dialer.send(env), local: opts.client, node: opts.client.nodeAddress(), gen: this.dialer.gen, ...(opts.addressOf ? { addressOf: opts.addressOf } : {}) })
    this.transport = rpc
    this.status = this.dialer.status
    this.gone = this.dialer.gone
    this.dialer.status.connect((s) => {
      if (s !== "up") this.attachedNow = false
      if (s === "down") this.transport.reconnected()
    })
    this.dialer.gone.connect((e) => this.transport.close(e))
  }

  static async connect(opts: ConnectOptions): Promise<H7Client> {
    const c = new H7Client(opts)
    const first = new Promise<void>((resolve, reject) => {
      c.firstAttach = { resolve, reject }
    })
    const failed = new Promise<never>((_, reject) => c.dialer.gone.connect(reject))
    first.catch(() => {})
    failed.catch(() => {})
    c.dialer.connected.connect(() => void c.onConnected())
    try {
      await c.dialer.start()
      await Promise.race([first, failed])
    } catch (e) {
      c.firstAttach = undefined
      await c.close()
      throw e
    }
    return c
  }

  get info(): AttachInfo {
    if (!this.attachInfo) throw H7Error.sdk("h7/sdk_not_attached")
    return this.attachInfo
  }

  get waiting(): Signal<number> {
    return this.transport.waiting
  }

  get grant(): Uint8Array {
    return this.grantBytes
  }

  get address(): Address {
    return this.opts.client
  }

  get node(): Address {
    return this.opts.client.nodeAddress()
  }

  tree(pattern: string): TreeSub {
    const entry: Sub = { kind: "tree", sub: new TreeSub(pattern, new Replica(this.types), () => this.drop(entry)) }
    this.add(entry)
    return entry.sub
  }

  summary(pattern: string, everyMs = 250): SummarySub {
    const entry: Sub = { kind: "summary", sub: new SummarySub(pattern, everyMs, () => this.drop(entry)) }
    this.add(entry)
    return entry.sub
  }

  log(thread: string, from?: Mark): LogSub {
    const entry: Sub = { kind: "log", sub: new LogSub(thread, from, () => this.drop(entry)) }
    this.add(entry)
    return entry.sub
  }

  async answerPrompt(prompt: string, answer: string): Promise<boolean> {
    const body = toBinary(AnswerPromptRemoteSchema, create(AnswerPromptRemoteSchema, { prompt, answer }))
    try {
      const reply = await this.transport.invoke("gateway", "answer_prompt", body)
      return fromBinary(AnswerPromptRemoteReplySchema, reply).won
    } catch (e) {
      if (e instanceof H7Error && (e.code === "h7/prompt_answered" || e.code === "h7/prompt_expired")) return false
      throw e
    }
  }

  presence(p: { focus?: string; typing: boolean; name?: string }): void {
    const body = toBinary(PresenceRemoteSchema, create(PresenceRemoteSchema, { typing: p.typing, ...(p.focus ? { focus: p.focus } : {}), ...(p.name ? { name: p.name } : {}) }))
    this.transport.fire("gateway", "presence", body, true)
  }

  async renewGrant(): Promise<Uint8Array> {
    const reply = fromBinary(GrantReplySchema, await this.transport.call("gateway", "grant", toBinary(GrantRequestSchema, create(GrantRequestSchema, {}))))
    this.grantBytes = reply.grant
    this.scheduleRenew(reply.expiresMs)
    return reply.grant
  }

  async close(): Promise<void> {
    this.closing = true
    clearTimeout(this.renewTimer)
    for (const s of [...this.subs]) s.sub.close()
    this.transport.close()
    await this.dialer.close()
  }

  private async onConnected(): Promise<void> {
    if (this.closing) return
    const name = this.opts.name ?? this.opts.client.id ?? "client"
    let attach: StreamHandle
    try {
      attach = this.transport.open("gateway", "attach", toBinary(AttachRequestSchema, create(AttachRequestSchema, { name, clientVersion: this.opts.clientVersion ?? SDK_VERSION })))
    } catch {
      // The client is closing (sdk_closed) or the link went away: the next connection retries.
      return
    }
    this.transport.setAttach(attach.id)
    let got = false
    for await (const item of attach.items) {
      const ev = this.event(item)
      if (ev?.attach) {
        if (this.closing) continue
        got = true
        this.attachInfo = ev.attach
        this.grantBytes = ev.attach.grant
        this.attachedNow = true
        this.transport.setLimits(ev.attach.limits.map((l) => ({ remote: l.remote, count: Number(l.count), perSecs: Number(l.perSecs) })))
        this.scheduleRenew(ev.attach.grantExpiresMs)
        this.attached.fire(ev.attach)
        this.firstAttach?.resolve()
        this.firstAttach = undefined
        for (const s of this.subs) this.openSub(s)
      } else if (ev?.failure) {
        this.failures.fire(ev.failure)
      }
    }
    if (got || this.closing) return
    // The attach stream ended before any AttachInfo: the gateway refused it.
    const err = await attach.ended
    // A drop (the next connection attaches again) or our own close: nothing to do here.
    if (err?.code === "h7/sdk_reconnected" || err?.code === "h7/sdk_closed") return
    const why = err ?? H7Error.sdk("h7/sdk_not_attached")
    if (this.firstAttach) {
      // connect() rejects with it and closes the client.
      this.firstAttach.reject(why)
      this.firstAttach = undefined
      return
    }
    this.dialer.gone.fire(why)
    await this.close()
  }

  private event(item: Uint8Array): ServerEvent | undefined {
    try {
      return fromBinary(ServerEventSchema, item)
    } catch {
      return undefined
    }
  }

  private add(s: Sub): void {
    this.subs.add(s)
    if (this.attachedNow) this.openSub(s)
  }

  private drop(s: Sub): void {
    this.subs.delete(s)
    this.handles.get(s)?.cancel()
    this.handles.delete(s)
  }

  private openSub(s: Sub): void {
    if (this.closing) return
    // Never two server streams for one sub: end the one this sub had.
    this.handles.get(s)?.cancel()
    this.handles.delete(s)
    let h: StreamHandle
    if (s.kind === "tree") {
      const r = s.sub.replica
      h = this.transport.open("gateway", "tree", toBinary(TreeRequestSchema, create(TreeRequestSchema, { pattern: s.sub.pattern, rules: this.attachInfo?.rules ?? 0, marks: r.marks().map(markToPb), resume: r.hasData })))
    } else if (s.kind === "summary") {
      h = this.transport.open("gateway", "summary", toBinary(SummaryRequestSchema, create(SummaryRequestSchema, { pattern: s.sub.pattern, everyMs: s.sub.everyMs })))
    } else {
      // Not live again until the reopened stream says so.
      s.sub.isLive = false
      const head = s.sub.head
      h = this.transport.open("gateway", "log", toBinary(LogRequestSchema, create(LogRequestSchema, { thread: s.sub.thread, ...(head ? { from: markToPb(head) } : {}) })))
    }
    this.handles.set(s, h)
    void this.pump(s, h)
  }

  private async pump(s: Sub, h: StreamHandle): Promise<void> {
    for await (const item of h.items) {
      const ev = this.event(item)
      if (!ev) continue
      if (s.kind === "tree" && ev.tree) {
        s.sub.replica.apply(ev.tree)
        if (ev.tree.live) s.sub.markReady()
      } else if (s.kind === "summary" && ev.summary) {
        s.sub.last = ev.summary
        s.sub.changed.fire(ev.summary)
      } else if (s.kind === "log" && ev.log) {
        const entries = ev.log.entries.flatMap((b) => {
          try {
            return [fromBinary(LogEntrySchema, b)]
          } catch {
            return []
          }
        })
        if (ev.log.head) s.sub.headMark = markFromPb(ev.log.head)
        if (ev.log.live) s.sub.isLive = true
        s.sub.batches.fire({ reset: ev.log.reset, live: ev.log.live, entries, ...(s.sub.headMark ? { head: s.sub.headMark } : {}) })
      } else if (ev.failure && s.kind === "tree") {
        s.sub.failed.fire(new H7Error(ev.failure.code, ev.failure.message, { next: ev.failure.next }))
      }
    }
    const err = await h.ended
    if (this.handles.get(s) === h) this.handles.delete(s)
    if (err && err.code !== "h7/sdk_reconnected" && err.code !== "h7/sdk_closed" && s.kind === "tree") s.sub.failed.fire(err)
  }

  private scheduleRenew(expiresMs: bigint): void {
    clearTimeout(this.renewTimer)
    if (expiresMs === 0n || this.closing) return
    // At least RENEW_MIN_MS apart, so a server clock behind ours cannot make it spin.
    const wait = Math.max(RENEW_MIN_MS, Number(expiresMs) - Date.now() - RENEW_BEFORE_MS)
    this.renewTimer = setTimeout(() => void this.renewGrant().catch(() => {}), wait)
    // A forgotten client must not keep the process alive until the next renewal.
    this.renewTimer.unref?.()
  }
}
