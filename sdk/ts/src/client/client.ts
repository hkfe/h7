// The SDK's front door (spec 9.3): connect, attach, subscribe to address
// patterns into read-only replicas, follow logs and summaries, answer
// prompts, send presence, and resume all of it after a reconnect.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import type { Address } from "../address.js"
import { type Clock, realClock, type Timer } from "../clock.js"
import { asH7, H7Error } from "../errors.js"
import {
  AnswerPromptRemoteReplySchema,
  AnswerPromptRemoteSchema,
  type AttachInfo,
  AttachRequestSchema,
  type Failure,
  FailureSchema,
  GrantReplySchema,
  GrantRequestSchema,
  LogRequestSchema,
  PresenceRemoteSchema,
  type ServerEvent,
  ServerEventSchema,
  SummaryRequestSchema,
  TreeRequestSchema,
} from "../gen/pb/h7/svc/gateway_pb.js"
import { ReportRemoteSchema } from "../gen/pb/h7/svc/diagnostics_pb.js"
import type { Intent } from "../gen/pb/h7/svc/intents_pb.js"
import { LogEntrySchema } from "../gen/pb/log_entry_pb.js"
import { type Mark, markFromPb, markToPb, Replica } from "../replica/replica.js"
import { generatedNodeTypes, type NodeTypes } from "../replica/types.js"
import { Signal } from "../signal.js"
import { type WireConfig, wireConfig } from "../wire/config.js"
import { Dialer, type DialFn, type LinkStatus } from "../wire/dialer.js"
import type { ExpectedServer } from "../wire/handshake.js"
import type { Signer } from "../wire/keys.js"
import { dialWs } from "../wire/ws.js"
import { Capabilities } from "./caps.js"
import { ATTACH_FATAL } from "./problems.js"
import { Rpc, type StreamHandle } from "./rpc.js"
import { LogSub, SummarySub, TreeSub } from "./streams.js"
import { type ClientWarning, Warnings } from "./warnings.js"
import { Codes } from "../gen/errors.js"

export const SDK_VERSION = "0.6.0-dev"
/** setTimeout fires at once for a longer delay (Bun and Node). */
export const MAX_TIMEOUT_MS = 2 ** 31 - 1
/** realClock, but its timers do not keep the process alive (the grant renewal's). */
const UNREF_CLOCK: Clock = {
  now: () => Date.now(),
  setTimer(fn, ms) {
    const t = setTimeout(fn, ms)
    t.unref?.()
    return { cancel: () => clearTimeout(t) }
  },
}
/** The capability of a server that takes diagnostics.report. */
const DIAGNOSTICS = "diagnostics.v1"
/** At most this many diagnostics.report a minute: one bad tree can raise a warning per node. */
const REPORTS_PER_MINUTE = 30
/** The (plugin, kind, detail) reports kept to send each once. Past it, they start again. */
const REPORTS_KEPT = 1000

/** @internal The client's timers; tests shorten them. */
export interface ClientTiming {
  /** Renew the grant this long before it expires. */
  renewBeforeMs: number
  /** Renewals at least this far apart, so a server clock behind ours cannot make them spin. */
  renewMinMs: number
  /** First wait after a failed renewal the server says may succeed later, when it names none; doubling up to retryMaxMs. */
  renewRetryMs: number
  /** First wait before a refused or ended attach is tried again, doubling up to retryMaxMs. */
  attachRetryMs: number
  /** First wait before a sub whose stream failed with retry yes is opened again, when the failure names none; doubling up to retryMaxMs. */
  subRetryMs: number
  retryMaxMs: number
}

const TIMING: ClientTiming = { renewBeforeMs: 60_000, renewMinMs: 30_000, renewRetryMs: 1_000, attachRetryMs: 1_000, subRetryMs: 1_000, retryMaxMs: 60_000 }
/** A failed renewal is tried again at most this many times (error codes spec 6.5). */
const RENEW_RETRIES = 3
/** A sub's failed stream is opened again at most this many times in a row (error codes spec 6.5). */
const SUB_RETRIES = 3

export interface ConnectOptions {
  endpoint: string
  client: Address
  signer: Signer
  /**
   * The node this client must reach: its address and its key (for a local
   * home, `loadNodeKey` from "@h7/client/node" reads it from
   * identity/known.toml). Before the client signs, the server must name this
   * node, carry this key and prove it holds it; anything else fails the
   * connection with h7/sdk_wrong_server. Without it, only the node's name is
   * checked (it must be the client address's node).
   */
  server?: ExpectedServer
  name?: string
  clientVersion?: string
  dial?: DialFn
  wire?: Partial<WireConfig>
  addressOf?: (service: string) => Address
  maxRedials?: number
  /** @internal Tests shorten the client's timers. */
  timing?: Partial<ClientTiming>
  /** The time of every timer: the dialer's, the link's, the rpc's, the attach retries' and the grant renewal's (default realClock; tests pass fakeClock()). */
  clock?: Clock
}

/** An error as a gateway Failure, for the failures signal. The server's code, message and next step pass through unchanged. */
function failureOf(e: H7Error): Failure {
  return create(FailureSchema, { code: e.code, message: e.message, next: e.next, retryAfterMs: BigInt(e.retryAfterMs ?? 0) })
}

/** Gateway codes for a prompt that is closed for every client: the answer lost, it is not an error. */
const PROMPT_CLOSED: ReadonlySet<string> = new Set([Codes.PROMPT_ANSWERED, Codes.PROMPT_EXPIRED, Codes.PROMPT_UNKNOWN])

/**
 * The outcome of answerPrompt. `won: false` carries the gateway's own code,
 * message and next step (another client answered first, the prompt timed
 * out, or it is no longer open), so a client shows the server's words.
 */
export type PromptAnswer = { won: true } | { won: false; code: string; message: string; next: string }

type Sub = { kind: "tree"; sub: TreeSub } | { kind: "summary"; sub: SummarySub } | { kind: "log"; sub: LogSub }

export class H7Client {
  readonly status: Signal<LinkStatus>
  readonly attached = new Signal<AttachInfo>()
  readonly failures = new Signal<Failure>()
  /** Intents for this window from the attach stream, in order (spec contract 5.5). An IntentHandler acts on them. */
  readonly intents = new Signal<Intent>()
  /** The client gave up (the dialer did, or the gateway refused the attach for good); it is closed. */
  readonly gone = new Signal<H7Error>()
  readonly transport: Rpc
  readonly types: NodeTypes = generatedNodeTypes()
  /** Fires with the server's capabilities on each connection and attach (a redial may reach a newer server). */
  readonly capabilitiesChanged = new Signal<Capabilities>()
  /**
   * The one sink for what this client could not read (contract spec 8.4):
   * each tree sub's warnings, a frame or log entry that does not decode,
   * and whatever a model or handler built on this client raises. Each
   * distinct warning fires once per client and goes to the server with
   * diagnostics.report, when the server has it.
   */
  readonly warnings = new Warnings()
  private caps: Capabilities = Capabilities.from([])
  // diagnostics.report: what was sent, and when this minute's count began.
  private readonly reported = new Set<string>()
  private reportMinute = { start: 0, sent: 0 }
  // The hello reply's list and the attach's (AttachInfo.features); caps is both.
  private offered: readonly string[] = []
  private features: readonly string[] = []
  private readonly dialer: Dialer
  private readonly subs = new Set<Sub>()
  private readonly handles = new Map<Sub, StreamHandle>()
  // A sub's retries since its stream last sent data, and the timer of the next one.
  private readonly subRetries = new Map<Sub, { tries: number; wait: number; timer?: Timer }>()
  private attachInfo: AttachInfo | undefined
  private grantBytes: Uint8Array = new Uint8Array()
  private renewTimer: Timer | undefined
  private grantExpiresAt = 0
  private renewRetry: number
  private renewRetries = 0
  private readonly timing: ClientTiming
  private readonly clock: Clock
  // The renewal's and the sub retries' timers: unref'd on the real clock, so a forgotten client cannot park the process.
  private readonly renewClock: Clock
  private closing = false
  // Counts connections, so an attach loop of an old one stops.
  private epoch = 0
  // Ends the attach loop's wait early (a drop or close()).
  private wakeAttach: (() => void) | undefined
  // True between this connection's AttachInfo and the next drop: subs open only then.
  private attachedNow = false
  // Settles connect(): the first AttachInfo, or the reason the first attach failed.
  private firstAttach: { resolve: () => void; reject: (e: H7Error) => void } | undefined

  private constructor(private readonly opts: ConnectOptions) {
    this.timing = { ...TIMING, ...opts.timing }
    this.renewRetry = this.timing.renewRetryMs
    this.clock = opts.clock ?? realClock
    this.renewClock = opts.clock ?? UNREF_CLOCK
    const cfg = wireConfig(opts.wire)
    let rpc!: Rpc
    this.dialer = new Dialer({
      endpoint: opts.endpoint,
      addr: opts.client,
      signer: opts.signer,
      ...(opts.server ? { server: opts.server } : {}),
      dial: opts.dial ?? ((endpoint, c) => dialWs(endpoint, c)),
      deliver: (env) => rpc.deliver(env),
      cfg,
      clock: this.clock,
      ...(opts.maxRedials === undefined ? {} : { maxRedials: opts.maxRedials }),
    })
    rpc = new Rpc({
      send: (env) => this.dialer.send(env),
      withdraw: (ids) => this.dialer.withdraw(ids),
      local: opts.client,
      node: opts.client.nodeAddress(),
      gen: this.dialer.gen,
      clock: this.clock,
      warnings: this.warnings,
      ...(opts.addressOf ? { addressOf: opts.addressOf } : {}),
    })
    this.transport = rpc
    this.status = this.dialer.status
    this.dialer.status.connect((s) => {
      if (s === "up") return
      this.attachedNow = false
      this.wakeAttach?.()
      // Not live until the reopened stream says so.
      for (const sub of this.subs) if (sub.kind === "log") sub.sub.isLive = false
      if (s === "down") this.transport.reconnected()
    })
    // Before onConnected, so the attach and the subs see this server's list.
    this.dialer.connected.connect(({ peer }) => {
      this.offered = [...peer.offered]
      // A redial may reach another server: its attach lists its own features.
      this.features = []
      this.setCaps(true)
    })
    // The dialer gave up (redials used up, or a refusal no redial fixes, such as a newer server's wire version).
    this.dialer.gone.connect((e) => void this.shutdown(e))
    this.warnings.emitted.connect((w) => this.report(w))
  }

  static async connect(opts: ConnectOptions): Promise<H7Client> {
    const c = new H7Client(opts)
    const first = new Promise<void>((resolve, reject) => {
      c.firstAttach = { resolve, reject }
    })
    const failed = new Promise<never>((_, reject) => c.gone.connect(reject))
    first.catch(() => {})
    failed.catch(() => {})
    c.dialer.connected.connect(() => void c.onConnected(++c.epoch))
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
    if (!this.attachInfo) throw H7Error.sdk(Codes.SDK_NOT_ATTACHED)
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

  /**
   * The features the server listed in its hello reply and in AttachInfo.features
   * (client parity, design section 4; contract spec 6.4): show only listed
   * features. Empty before the first connection. LiveCapabilities adds the
   * running plugins'.
   */
  get capabilities(): Capabilities {
    return this.caps
  }

  /** The merged list; fires capabilitiesChanged when it changed, or always with `always`. */
  private setCaps(always: boolean): void {
    const next = Capabilities.union(this.offered, this.features)
    if (!always && next.equals(this.caps)) return
    this.caps = next
    this.capabilitiesChanged.fire(next)
  }

  tree(pattern: string): TreeSub {
    // Each sub has its own Warnings: a full resync of one replica resets only its own.
    // Each passes its warnings on to the client's sink.
    const warnings = new Warnings(this.warnings)
    const entry: Sub = { kind: "tree", sub: new TreeSub(pattern, new Replica(this.types, warnings), warnings, () => this.drop(entry)) }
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

  /** First answer wins (spec 9.3). A closed prompt is `won: false` with the server's reason; other errors throw. */
  async answerPrompt(prompt: string, answer: string): Promise<PromptAnswer> {
    const body = toBinary(AnswerPromptRemoteSchema, create(AnswerPromptRemoteSchema, { prompt, answer }))
    try {
      const reply = await this.transport.invoke("gateway", "answer_prompt", body)
      if (fromBinary(AnswerPromptRemoteReplySchema, reply).won) return { won: true }
      // A reply that says lost without a reason: the server sent no words to show.
      return { won: false, code: Codes.PROMPT_ANSWERED, message: "", next: "" }
    } catch (e) {
      if (e instanceof H7Error && PROMPT_CLOSED.has(e.code)) return { won: false, code: e.code, message: e.message, next: e.next }
      throw e
    }
  }

  /**
   * Tells the server what this client could not read (diagnostics.report):
   * a warning about a plugin's output goes to that plugin's log. A server
   * without the service is told nothing. Each (plugin, kind, detail) goes
   * once, and at most REPORTS_PER_MINUTE a minute: the rest stay in the sink.
   */
  private report(w: ClientWarning): void {
    if (this.closing || !this.caps.has(DIAGNOSTICS)) return
    const key = JSON.stringify([w.plugin ?? null, w.kind, w.detail])
    if (this.reported.has(key)) return
    const now = this.clock.now()
    if (now - this.reportMinute.start >= 60_000) this.reportMinute = { start: now, sent: 0 }
    if (this.reportMinute.sent >= REPORTS_PER_MINUTE) return
    this.reportMinute.sent++
    if (this.reported.size >= REPORTS_KEPT) this.reported.clear()
    this.reported.add(key)
    const args = { kind: w.kind, detail: w.detail, ...(w.address ? { address: w.address } : {}), ...(w.plugin ? { plugin: w.plugin } : {}) }
    try {
      this.transport.fire("diagnostics", "report", toBinary(ReportRemoteSchema, create(ReportRemoteSchema, args)), false)
    } catch {
      // Closed, or too many events wait for an attach: the warning stays in the sink.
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
    await this.stop(H7Error.sdk(Codes.SDK_CLOSED))
  }

  /** Stops everything: no more renewals, attaches or streams; subs close and a pending TreeSub.ready rejects with `why`. */
  private async stop(why: H7Error): Promise<void> {
    this.closing = true
    this.renewTimer?.cancel()
    this.renewTimer = undefined
    this.wakeAttach?.()
    for (const s of [...this.subs]) {
      this.endSubRetry(s)
      if (s.kind === "tree") s.sub.markFailed(why)
      s.sub.close()
    }
    this.transport.close(why.code === Codes.SDK_CLOSED ? undefined : why)
    await this.dialer.close()
  }

  /** The client gave up for good: close as close() does, then fire gone once. */
  private async shutdown(why: H7Error): Promise<void> {
    if (this.closing) return
    await this.stop(why)
    this.gone.fire(why)
  }

  /**
   * Attaches on this connection, and again when the gateway refuses or ends
   * the attach while the link stays up (after a wait, with a failures event).
   * Only the first attach of connect() and the ATTACH_FATAL codes are final.
   */
  private async onConnected(epoch: number): Promise<void> {
    let delay = this.timing.attachRetryMs
    while (!this.closing && epoch === this.epoch) {
      const end = await this.attachOnce()
      if (!end || this.closing || epoch !== this.epoch) return
      const why = end.error ?? H7Error.sdk(Codes.SDK_NOT_ATTACHED, "the gateway ended the attach stream")
      if (this.firstAttach) {
        // connect() rejects with it and closes the client.
        this.firstAttach.reject(why)
        this.firstAttach = undefined
        return
      }
      if (ATTACH_FATAL.has(why.code)) {
        await this.shutdown(why)
        return
      }
      this.failures.fire(failureOf(why))
      if (end.got) delay = this.timing.attachRetryMs
      await this.pause(why.retryAfterMs || delay)
      delay = Math.min(delay * 2, this.timing.retryMaxMs)
    }
  }

  /** One attach stream, read to its end. undefined: the link dropped or the client closed. */
  private async attachOnce(): Promise<{ got: boolean; error: H7Error | undefined } | undefined> {
    const name = this.opts.name ?? this.opts.client.id ?? "client"
    let attach: StreamHandle
    try {
      attach = this.transport.open("gateway", "attach", toBinary(AttachRequestSchema, create(AttachRequestSchema, { name, clientVersion: this.opts.clientVersion ?? SDK_VERSION })))
    } catch {
      // The client is closing (sdk_closed) or the link went away: the next connection retries.
      return undefined
    }
    this.transport.setAttach(attach.id)
    let got = false
    for await (const item of attach.items) {
      const ev = this.event(item)
      if (ev?.attach) {
        if (this.closing) continue
        got = true
        this.attachInfo = ev.attach
        this.features = [...ev.attach.features]
        this.setCaps(false)
        this.grantBytes = ev.attach.grant
        this.attachedNow = true
        this.transport.setLimits(ev.attach.limits.map((l) => ({ remote: l.remote, count: Number(l.count), perSecs: Number(l.perSecs) })))
        this.scheduleRenew(ev.attach.grantExpiresMs)
        this.attached.fire(ev.attach)
        this.firstAttach?.resolve()
        this.firstAttach = undefined
        for (const s of this.subs) {
          // A new attach starts each sub's retries again.
          this.endSubRetry(s)
          this.openSub(s)
        }
      } else if (ev?.failure) {
        this.failures.fire(ev.failure)
      } else if (ev?.intent) {
        this.intents.fire(ev.intent)
      }
    }
    const err = await attach.ended
    // A drop (the next connection attaches again) or our own close.
    if (err?.code === Codes.SDK_RECONNECTED || err?.code === Codes.SDK_CLOSED) return undefined
    // The link is up but this attach is over: no remotes on it, no new subs until the next one.
    this.attachedNow = false
    this.transport.setAttach(undefined)
    return { got, error: err }
  }

  /** Waits `ms`, or less if the link drops or the client closes. */
  private pause(ms: number): Promise<void> {
    return new Promise((resolve) => {
      const t = this.clock.setTimer(done, Math.min(ms, MAX_TIMEOUT_MS))
      function done() {
        t.cancel()
        resolve()
      }
      this.wakeAttach = () => {
        this.wakeAttach = undefined
        done()
      }
    })
  }

  private event(item: Uint8Array): ServerEvent | undefined {
    try {
      return fromBinary(ServerEventSchema, item)
    } catch {
      this.warnings.warn({ kind: "bad_value", detail: "ServerEvent" })
      return undefined
    }
  }

  private add(s: Sub): void {
    this.subs.add(s)
    if (this.attachedNow) this.openSub(s)
  }

  private drop(s: Sub): void {
    this.subs.delete(s)
    this.endSubRetry(s)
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
      // Data on the stream starts the sub's retries again.
      if (ev.tree || ev.summary || ev.log) this.endSubRetry(s)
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
            this.warnings.warn({ kind: "bad_value", address: s.sub.thread, detail: "LogEntry" })
            return []
          }
        })
        if (ev.log.head) s.sub.headMark = markFromPb(ev.log.head)
        if (ev.log.live) s.sub.isLive = true
        s.sub.batches.fire({ reset: ev.log.reset, live: ev.log.live, entries, ...(s.sub.headMark ? { head: s.sub.headMark } : {}) })
      } else if (ev.failure) {
        const f = ev.failure
        this.subFailed(s, new H7Error(f.code, f.message, { next: f.next, retryAfterMs: Number(f.retryAfterMs), problem: f.problem, from: "server", warnings: this.warnings }))
      }
    }
    const err = await h.ended
    // Not current: this client replaced or dropped the stream itself.
    const current = this.handles.get(s) === h
    if (current) this.handles.delete(s)
    if (s.sub.closed || err?.code === Codes.SDK_RECONNECTED || err?.code === Codes.SDK_CLOSED) return
    if (!err && !current) return
    this.subFailed(s, err ?? H7Error.sdk(Codes.SDK_CLOSED, `the gateway ended the ${s.kind} stream; the next attach opens it again`))
  }

  /**
   * A refusal or end of a sub's stream, with the server's code and message,
   * on the sub's failed signal. A tree's ready rejects only when no retry
   * follows.
   */
  private subFailed(s: Sub, e: H7Error): void {
    s.sub.failed.fire(e)
    if (this.retrySub(s, e)) return
    if (s.kind === "tree") s.sub.markFailed(e)
  }

  /**
   * Opens a sub's stream again after a failure with retry yes (error codes
   * spec 6.5): at most 3 times in a row, waits doubling from its
   * retry_after_ms or subRetryMs. False when no retry follows.
   */
  private retrySub(s: Sub, e: H7Error): boolean {
    if (e.retry !== "yes" || this.closing || s.sub.closed) return false
    const r = this.subRetries.get(s) ?? { tries: 0, wait: this.timing.subRetryMs }
    // One failure can come as a Failure event and then as the stream's end: one retry for both.
    if (r.timer) return true
    if (r.tries >= SUB_RETRIES) return false
    r.tries++
    const wait = r.tries === 1 && e.retryAfterMs ? e.retryAfterMs : r.wait
    r.wait = Math.min(wait * 2, this.timing.retryMaxMs)
    r.timer = this.renewClock.setTimer(() => {
      r.timer = undefined
      // Off the attach, the next attach opens it.
      if (this.attachedNow && this.subs.has(s) && !s.sub.closed) this.openSub(s)
    }, Math.min(wait, MAX_TIMEOUT_MS))
    this.subRetries.set(s, r)
    return true
  }

  /** Cancels a sub's pending retry and forgets its count. */
  private endSubRetry(s: Sub): void {
    this.subRetries.get(s)?.timer?.cancel()
    this.subRetries.delete(s)
  }

  private scheduleRenew(expiresMs: bigint): void {
    this.renewTimer?.cancel()
    if (expiresMs === 0n || this.closing) return
    this.grantExpiresAt = Number(expiresMs)
    this.renewRetry = this.timing.renewRetryMs
    this.renewRetries = 0
    // At least renewMinMs apart, so a server clock behind ours cannot make it spin.
    this.armRenew(Math.max(this.timing.renewMinMs, this.grantExpiresAt - this.clock.now() - this.timing.renewBeforeMs))
  }

  private armRenew(wait: number): void {
    this.renewTimer?.cancel()
    if (this.closing) return
    this.renewTimer = this.renewClock.setTimer(() => void this.renewNow(), Math.min(wait, MAX_TIMEOUT_MS))
  }

  /**
   * A scheduled renewal; a failure fires failures. Only a failure with retry
   * yes is tried again (error codes spec 6.5): at most 3 times, waits
   * doubling from its retry_after_ms or renewRetryMs, kept before the expiry.
   * A dropped link (h7/sdk_closed) is not tried again here: the next attach
   * brings a new grant.
   */
  private async renewNow(): Promise<void> {
    if (this.closing) return
    try {
      await this.renewGrant()
    } catch (e) {
      if (this.closing) return
      const err = asH7(e)
      this.failures.fire(failureOf(err))
      if (err.retry !== "yes" || err.code === Codes.SDK_CLOSED || this.renewRetries >= RENEW_RETRIES) return
      this.renewRetries++
      let wait = this.renewRetries === 1 && err.retryAfterMs ? err.retryAfterMs : this.renewRetry
      this.renewRetry = Math.min(wait * 2, this.timing.retryMaxMs)
      const left = this.grantExpiresAt - this.clock.now()
      if (left > 0) wait = Math.max(1, Math.min(wait, Math.floor(left / 2)))
      this.armRenew(wait)
    }
  }
}
