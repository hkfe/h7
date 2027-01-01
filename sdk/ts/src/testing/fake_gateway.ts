// A small, honest gateway for tests: attach, tree (with resume by marks),
// summary, log, first-wins prompts, presence, other services' calls,
// server-to-client remotes and intents for each attached window, over
// TestPeer, for one client or several at once (each connection its own
// streams, as on the real gateway). Not exported from "@h7/client".
//
// Its refusals use the real gateway's codes, messages and next steps
// (server/gateway/src/error.rs), listed in GATEWAY_REFUSALS; a test checks
// them against that file so the fake cannot drift from the server.

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"

import { Address } from "../address.js"
import { type Clock, realClock } from "../clock.js"
import type { Envelope } from "../envelope.js"
import { idHex } from "../msgid.js"
import { CallSchema, EventSchema, ReplySchema, StreamCloseSchema } from "../gen/pb/h7/svc/common_pb.js"
import {
  AnswerPromptRemoteReplySchema,
  AnswerPromptRemoteSchema,
  type DeltaSchema,
  GrantReplySchema,
  LogRequestSchema,
  PresenceRemoteSchema,
  ServerEventSchema,
  SummaryRequestSchema,
  TreeRequestSchema,
} from "../gen/pb/h7/svc/gateway_pb.js"
import { ReportRemoteSchema } from "../gen/pb/h7/svc/diagnostics_pb.js"
import { ClosedRemoteSchema, DeclineRemoteSchema, type DeclineReason, type IntentSchema, type View } from "../gen/pb/h7/svc/intents_pb.js"
import { LogEntrySchema } from "../gen/pb/log_entry_pb.js"
import { generatedNodeTypes } from "../replica/types.js"
import { type Prop, toPbValue } from "../replica/value.js"
import type { DialFn } from "../wire/dialer.js"
import { Signal } from "../signal.js"
import { type Connection, TestPeer } from "./peer.js"

/** `id` is the call envelope's id: a handler that logs passes it to `append` as the cause, as the server does. */
export type CallHandler = (args: Uint8Array, from: Address, id: Uint8Array) => Uint8Array | Promise<Uint8Array>

type DeltaInit = MessageInitShape<typeof DeltaSchema>
interface Stream { kind: "attach" | "tree" | "summary" | "log"; open: Envelope; conn?: Connection; pattern?: string; thread?: string; held?: boolean }
interface Logged { seq: bigint; kind: string; actor: string; payload: Uint8Array; cause?: Uint8Array; timeMs?: number }

const types = generatedNodeTypes()
const ZERO = new Uint8Array(32)

/** The real gateway's refusals this fake sends: code, message (Rust's Display text) and next step, as server/gateway/src/error.rs has them. */
export const GATEWAY_REFUSALS = {
  answered: { code: "h7/prompt_answered", message: () => "someone answered this prompt first", next: "nothing to do: the prompt is closed for every client" },
  expired: { code: "h7/prompt_expired", message: () => "this prompt timed out", next: "nothing to do: the prompt is closed for every client" },
  unknownPrompt: { code: "h7/prompt_unknown", message: (p: string) => `no open prompt ${p}`, next: "nothing to do: the prompt is closed for every client" },
  unknownRemote: { code: "h7/gateway_unknown_remote", message: (r: string) => `no remote ${r}`, next: "check the remote's name in server/services/schema" },
  noHandler: { code: "h7/gateway_no_handler", message: (r: string) => `nothing on the server answers remote ${r}`, next: "the service that answers it is not running; check /plugin or server.log" },
  alreadyAttached: { code: "h7/gateway_already_attached", message: () => "this connection is already attached", next: "attach once per connection" },
  grant: { code: "h7/gateway_grant", message: (why: string) => `cannot make a grant: ${why}`, next: "the gateway could not mint the client grant; check server.log" },
} as const satisfies Record<string, { code: string; message: (arg: string) => string; next: string }>
type Refusal = (typeof GATEWAY_REFUSALS)[keyof typeof GATEWAY_REFUSALS]

/** A pattern like "thread/**" or "h7://you/laptop/thread/1/**" against an address. */
function matches(node: Address, pattern: string, address: string): boolean {
  const full = pattern.startsWith("h7://") ? pattern : `${node}/${pattern}`
  if (full.endsWith("/**")) {
    const base = full.slice(0, -3)
    if (!base.includes("*")) return address === base || address.startsWith(`${base}/`)
    // A wildcard before the trailing **: the base matches segment by segment.
    const segs = address.split("/")
    const want = base.split("/")
    return segs.length >= want.length && want.every((w, i) => w === "*" || w === segs[i])
  }
  if (!full.includes("*")) return address === full
  // `*` stands for exactly one segment, as the gateway's tree patterns do.
  const segs = address.split("/")
  const want = full.split("/")
  return segs.length === want.length && want.every((w, i) => w === "*" || w === segs[i])
}

export class FakeGateway {
  readonly presences: { from: string; focus?: string; typing: boolean; name?: string }[] = []
  readonly answers: { prompt: string; answer: string; from: string }[] = []
  /** intents.decline events the windows sent, in order. */
  readonly declines: { intent: string; reason: DeclineReason; detail: string; from: string }[] = []
  /** intents.closed events the windows sent, in order. */
  readonly closes: { view: View | undefined; from: string }[] = []
  /** diagnostics.report events the windows sent, in order (a client sends them when `features` lists diagnostics.v1). */
  readonly reports: { kind: string; detail: string; address?: string; plugin?: string; from: string }[] = []
  attaches = 0
  rules = 1
  limits: { remote: string; count: number; perSecs: number }[] = []
  /** AttachInfo.features: the service capabilities the attach lists. */
  features: string[] = []
  /** Streams opened, by kind (refused and held ones count). */
  readonly opens = { attach: 0, tree: 0, summary: 0, log: 0 }
  /** Fires with the method of each stream open it receives, before it answers. */
  readonly opened = new Signal<string>()
  /** Codes the next attaches are refused with, one each, in order. */
  refuseAttach: string[] = []
  /** Keep AttachInfo back until releaseAttach(). */
  holdAttach = false
  /** Tree patterns refused with a code (the stream closes with it). */
  readonly refuseTrees = new Map<string, string>()
  /** Summary patterns refused with a code (the stream closes with it). */
  readonly refuseSummaries = new Map<string, string>()
  /** Log threads refused with a code (the stream closes with it). */
  readonly refuseLogs = new Map<string, string>()
  /** Send nothing on a newly opened log until the next append. */
  holdLogs = false
  /** The grant's life, from attach or a grant call. */
  grantTtlMs = 3_600_000
  /** How many of the next grant calls fail (h7/gateway_grant, or failGrantsWith). */
  failGrants = 0
  /** A code the failed grant calls answer with in place of h7/gateway_grant. */
  failGrantsWith = ""
  /** Grant calls answered, failed ones too. */
  grants = 0
  private readonly nodes = new Map<string, { type: string; props: Map<string, { value: Prop; src?: string }> }>()
  private readonly history: { thread: string; seq: bigint; delta: DeltaInit; address: string }[] = []
  private readonly seqs = new Map<string, bigint>()
  private readonly logs = new Map<string, Logged[]>()
  private readonly handlers = new Map<string, CallHandler>()
  private readonly streams = new Map<string, Stream>()
  private readonly closedPrompts = new Set<string>()
  private readonly expiredPrompts = new Set<string>()
  /** The next answer_prompt call fails with this error, once. */
  answerFailure: { code: string; message: string; next?: string } | undefined

  private constructor(
    readonly peer: TestPeer,
    private readonly clock: Clock,
  ) {
    peer.handler = { onEnvelope: (env) => void this.on(env) }
    // A connection's streams, its attach too, end with it; the others' go on.
    peer.onClose = (conn) => {
      for (const [key, s] of this.streams) if (s.conn === conn) this.streams.delete(key)
    }
  }

  /** `clock` dates the grants' expiry and the log entries; pass the client's fakeClock(). */
  static async create(node: Address = Address.parse("h7://you/laptop"), clock: Clock = realClock): Promise<FakeGateway> {
    return new FakeGateway(await TestPeer.create(node), clock)
  }

  get dial(): DialFn {
    return this.peer.dial
  }

  set(node: string, type: string, prop: string, value: Prop | undefined, srcThread?: string): void {
    let n = this.nodes.get(node)
    if (value === undefined) n?.props.delete(prop)
    else {
      if (!n) {
        n = { type, props: new Map() }
        this.nodes.set(node, n)
      }
      n.props.set(prop, { value, ...(srcThread ? { src: srcThread } : {}) })
    }
    if (n && n.props.size === 0) this.nodes.delete(node)
    const delta: DeltaInit = { set: this.propDelta(node, type, prop, value, srcThread) }
    this.publish(node, srcThread, delta)
  }

  /** Sets a property of a node type this client's schema does not have (a newer server's), by property number. */
  setUnknown(node: string, type: string, prop: number, value: Prop, srcThread?: string): void {
    this.publish(node, srcThread, { set: { node, nodeType: type, prop, srcSeq: 0n, value: toPbValue(value), ...(srcThread ? { srcThread } : {}) } })
  }

  /** The prompt times out: answers to it get h7/prompt_expired. */
  expirePrompt(prompt: string): void {
    this.expiredPrompts.add(prompt)
  }

  remove(node: string, type: string, srcThread?: string): void {
    this.nodes.delete(node)
    this.publish(node, srcThread, { removed: { node, nodeType: type } })
  }

  /** Logs an entry; `cause` is the id of the call that caused it, `timeMs` its time (default the clock's now). */
  append(thread: string, kind: string, payload: Uint8Array, actor = `${thread}/agent/main`, more: { cause?: Uint8Array; timeMs?: number } = {}): void {
    const log = this.logs.get(thread) ?? []
    this.logs.set(thread, log)
    const entry: Logged = { seq: BigInt(log.length + 1), kind, actor, payload, ...more }
    log.push(entry)
    for (const s of this.streams.values()) if (s.kind === "log" && s.thread === thread) this.sendLog(s, [entry])
  }

  handle(service: string, method: string, fn: CallHandler): void {
    this.handlers.set(`${service}.${method}`, fn)
  }

  remote(service: string, remote: string, body: Uint8Array): void {
    const payload = toBinary(EventSchema, create(EventSchema, { name: { case: "remote", value: `${service}.${remote}` }, body }))
    for (const s of this.streams.values()) if (s.kind === "attach") this.peer.reply(s.open, "event", payload, this.gw)
  }

  /** Sends an intent on every attach stream, as gateway.deliver does for the windows its target names. */
  intent(intent: MessageInitShape<typeof IntentSchema>): void {
    for (const s of this.streams.values()) if (s.kind === "attach") this.chunk(s, { intent })
  }

  failure(code: string, message: string): void {
    for (const s of this.streams.values()) if (s.kind === "attach") this.chunk(s, { failure: { code, message, next: "", retryAfterMs: 0n } })
  }

  /** Sends the AttachInfo of every attach held by holdAttach. */
  releaseAttach(): void {
    this.holdAttach = false
    for (const s of this.streams.values()) if (s.kind === "attach" && s.held) this.sendAttach(s)
  }

  /** Ends every attach stream cleanly while the connections stay up. */
  endAttach(): void {
    for (const [key, s] of this.streams) {
      if (s.kind !== "attach") continue
      this.streams.delete(key)
      this.peer.reply(s.open, "stream_close", toBinary(StreamCloseSchema, create(StreamCloseSchema, {})), s.open.to)
    }
  }

  /**
   * Ends every connection. Streams, the attach too, belong to a connection,
   * so they go: one attach per connection, as the real session actor
   * (a second attach on the same connection is refused with
   * h7/gateway_already_attached). Several clients may be connected at once,
   * each with its own streams; all see the same nodes and logs.
   */
  async drop(): Promise<void> {
    this.streams.clear()
    await this.peer.drop()
  }

  private get gw(): Address {
    return this.peer.node.child("gateway", "main")
  }

  private propDelta(node: string, type: string, prop: string, value: Prop | undefined, src?: string) {
    const n = types.propNumber(type, prop)
    if (n === undefined) throw new Error(`FakeGateway: ${type} has no property ${prop}`)
    return { node, nodeType: type, prop: n, srcSeq: 0n, ...(value === undefined ? {} : { value: toPbValue(value) }), ...(src ? { srcThread: src } : {}) }
  }

  private publish(address: string, thread: string | undefined, delta: DeltaInit): void {
    const t = thread ?? ""
    const seq = (this.seqs.get(t) ?? 0n) + 1n
    this.seqs.set(t, seq)
    this.history.push({ thread: t, seq, delta, address })
    for (const s of this.streams.values()) {
      if (s.kind === "tree" && matches(this.peer.node, s.pattern ?? "", address)) {
        this.chunk(s, { tree: { deltas: [delta], marks: thread ? [{ thread, seq, hash: ZERO }] : [], live: true } })
      }
      if (s.kind === "summary" && matches(this.peer.node, s.pattern ?? "", address)) this.sendSummary(s)
    }
  }

  private async on(env: Envelope): Promise<void> {
    if (env.kind === "cancel" && env.cause) {
      this.streams.delete(idHex(env.cause))
      return
    }
    if (env.kind === "stream_chunk") return this.onRemoteEvent(env)
    if (env.kind !== "call" && env.kind !== "stream_open") return
    const call = fromBinary(CallSchema, env.payload)
    if (call.target.case === "remote") return this.onFunctionRemote(env, call.target.value, call.args)
    const method = call.target.value ?? ""
    const service = env.to.toString() === this.gw.toString() ? "gateway" : (env.to.toString().split("/").at(-1) ?? "")
    if (service === "gateway" && env.kind === "stream_open") return this.openStream(env, method, call.args)
    if (service === "gateway" && method === "grant") {
      this.grants++
      if (this.failGrants > 0) {
        this.failGrants--
        if (this.failGrantsWith) return this.fail(env, this.failGrantsWith, "the grant call failed")
        return this.refuse(env, GATEWAY_REFUSALS.grant, "the keyring is locked")
      }
      return this.ok(env, toBinary(GrantReplySchema, create(GrantReplySchema, { grant: Uint8Array.of(9, this.grants), expiresMs: BigInt(this.clock.now() + this.grantTtlMs) })))
    }
    const h = this.handlers.get(`${service}.${method}`)
    if (!h) return this.refuse(env, GATEWAY_REFUSALS.noHandler, `${service}.${method}`)
    try {
      this.ok(env, await h(call.args, env.from, env.id))
    } catch (e) {
      this.fail(env, (e as { code?: string }).code ?? "h7/fake_failed", (e as Error).message)
    }
  }

  private openStream(env: Envelope, method: string, args: Uint8Array): void {
    const key = idHex(env.id)
    if (method in this.opens) this.opens[method as keyof typeof this.opens]++
    this.opened.fire(method)
    if (method === "attach") {
      const conn = this.peer.connectionOf(env)
      const refused = this.refuseAttach.shift() ?? ([...this.streams.values()].some((s) => s.kind === "attach" && s.conn === conn) ? GATEWAY_REFUSALS.alreadyAttached.code : undefined)
      if (refused) return this.close(env, refused, "attach refused")
      this.attaches++
      const s: Stream = { kind: "attach", open: env, ...(conn ? { conn } : {}) }
      this.streams.set(key, s)
      if (this.holdAttach) s.held = true
      else this.sendAttach(s)
    } else if (method === "tree") {
      const req = fromBinary(TreeRequestSchema, args)
      const refused = this.refuseTrees.get(req.pattern)
      if (refused) return this.close(env, refused, `pattern ${req.pattern} refused`)
      const s: Stream = { kind: "tree", open: env, pattern: req.pattern, ...this.connOf(env) }
      this.streams.set(key, s)
      this.sendTree(s, req.resume && req.rules === this.rules ? req.marks : undefined)
    } else if (method === "summary") {
      const req = fromBinary(SummaryRequestSchema, args)
      const refused = this.refuseSummaries.get(req.pattern)
      if (refused) return this.close(env, refused, `pattern ${req.pattern} refused`)
      const s: Stream = { kind: "summary", open: env, pattern: req.pattern, ...this.connOf(env) }
      this.streams.set(key, s)
      this.sendSummary(s)
    } else if (method === "log") {
      const req = fromBinary(LogRequestSchema, args)
      const refused = this.refuseLogs.get(req.thread)
      if (refused) return this.close(env, refused, `log ${req.thread} refused`)
      const s: Stream = { kind: "log", open: env, thread: req.thread, ...this.connOf(env) }
      this.streams.set(key, s)
      const after = req.from?.seq ?? 0n
      if (!this.holdLogs) this.sendLog(s, (this.logs.get(req.thread) ?? []).filter((e) => e.seq > after))
    } else {
      this.close(env, "h7/gateway_no_handler", method)
    }
  }

  private connOf(env: Envelope): { conn?: Connection } {
    const conn = this.peer.connectionOf(env)
    return conn ? { conn } : {}
  }

  private sendAttach(s: Stream): void {
    s.held = false
    this.chunk(s, { attach: { client: s.open.from.toString(), grant: Uint8Array.of(1, 2, 3), grantExpiresMs: BigInt(this.clock.now() + this.grantTtlMs), rules: this.rules, mailbox: 1024, serverVersion: "0.6.0-fake", limits: this.limits, features: this.features } })
  }

  private close(env: Envelope, code: string, message: string): void {
    this.peer.reply(env, "stream_close", toBinary(StreamCloseSchema, create(StreamCloseSchema, { error: { code, message, next: "", cause: "", details: new Uint8Array() } })), env.to)
  }

  private sendTree(s: Stream, marks: { thread: string; seq: bigint }[] | undefined): void {
    const pattern = s.pattern ?? ""
    const heads = [...this.seqs].filter(([t]) => t !== "").map(([thread, seq]) => ({ thread, seq, hash: ZERO }))
    // A change with no thread has no mark to resume from: if one matches, send it all again.
    const threadless = this.history.some((h) => h.thread === "" && matches(this.peer.node, pattern, h.address))
    if (marks && !threadless) {
      const since = new Map(marks.map((m) => [m.thread, m.seq]))
      const deltas = this.history.filter((h) => h.thread !== "" && h.seq > (since.get(h.thread) ?? 0n) && matches(this.peer.node, pattern, h.address)).map((h) => h.delta)
      this.chunk(s, { tree: { full: false, deltas, marks: heads, live: true } })
      return
    }
    const deltas: DeltaInit[] = []
    for (const [address, n] of this.nodes) {
      if (!matches(this.peer.node, pattern, address)) continue
      for (const [prop, v] of n.props) deltas.push({ set: this.propDelta(address, n.type, prop, v.value, v.src) })
    }
    this.chunk(s, { tree: { full: true, deltas, marks: heads, live: true } })
  }

  private sendSummary(s: Stream): void {
    const hits = [...this.nodes].filter(([a]) => matches(this.peer.node, s.pattern ?? "", a))
    this.chunk(s, { summary: { nodes: BigInt(hits.length), statuses: [], types: [], tokens: 0n, phasesDone: 0n, phasesTotal: 0n } })
  }

  private sendLog(s: Stream, entries: Logged[]): void {
    const all = this.logs.get(s.thread ?? "") ?? []
    const last = all.at(-1)
    const bytes = entries.map((e) => toBinary(LogEntrySchema, create(LogEntrySchema, { seq: e.seq, kind: e.kind, actor: e.actor, payload: e.payload, timeMs: BigInt(e.timeMs ?? this.clock.now()), ...(e.cause ? { cause: e.cause } : {}) })))
    this.chunk(s, { log: { thread: s.thread ?? "", entries: bytes, reset: false, live: true, ...(last ? { head: { thread: s.thread ?? "", seq: last.seq, hash: ZERO } } : {}) } })
  }

  private onFunctionRemote(env: Envelope, name: string, args: Uint8Array): void {
    if (name !== "gateway.answer_prompt") return this.refuse(env, GATEWAY_REFUSALS.unknownRemote, name)
    const req = fromBinary(AnswerPromptRemoteSchema, args)
    const failure = this.answerFailure
    if (failure) {
      this.answerFailure = undefined
      return this.fail(env, failure.code, failure.message, failure.next ?? "")
    }
    if (this.closedPrompts.has(req.prompt)) return this.refuse(env, GATEWAY_REFUSALS.answered, req.prompt)
    if (this.expiredPrompts.has(req.prompt)) return this.refuse(env, GATEWAY_REFUSALS.expired, req.prompt)
    if (!this.nodes.has(req.prompt)) return this.refuse(env, GATEWAY_REFUSALS.unknownPrompt, req.prompt)
    this.closedPrompts.add(req.prompt)
    this.answers.push({ prompt: req.prompt, answer: req.answer, from: env.from.toString() })
    this.ok(env, toBinary(AnswerPromptRemoteReplySchema, create(AnswerPromptRemoteReplySchema, { won: true })))
  }

  private onRemoteEvent(env: Envelope): void {
    const ev = fromBinary(EventSchema, env.payload)
    if (ev.name.case !== "remote") return
    const from = env.from.toString()
    if (ev.name.value === "gateway.presence") {
      const p = fromBinary(PresenceRemoteSchema, ev.body)
      this.presences.push({ from, typing: p.typing, ...(p.focus ? { focus: p.focus } : {}), ...(p.name ? { name: p.name } : {}) })
    } else if (ev.name.value === "intents.decline") {
      const d = fromBinary(DeclineRemoteSchema, ev.body)
      this.declines.push({ intent: d.intent, reason: d.reason, detail: d.detail, from })
    } else if (ev.name.value === "intents.closed") {
      this.closes.push({ view: fromBinary(ClosedRemoteSchema, ev.body).view, from })
    } else if (ev.name.value === "diagnostics.report") {
      const r = fromBinary(ReportRemoteSchema, ev.body)
      this.reports.push({ kind: r.kind, detail: r.detail, ...(r.address ? { address: r.address } : {}), ...(r.plugin ? { plugin: r.plugin } : {}), from })
    }
  }

  private chunk(s: Stream, ev: MessageInitShape<typeof ServerEventSchema>): void {
    const item = toBinary(ServerEventSchema, create(ServerEventSchema, ev))
    this.peer.reply(s.open, "stream_chunk", toBinary(ReplySchema, create(ReplySchema, { result: { case: "ok", value: item } })), s.open.to)
  }

  private ok(env: Envelope, body: Uint8Array): void {
    this.peer.reply(env, "reply", toBinary(ReplySchema, create(ReplySchema, { result: { case: "ok", value: body } })))
  }

  private refuse(env: Envelope, r: Refusal, arg: string): void {
    this.fail(env, r.code, r.message(arg), r.next)
  }

  private fail(env: Envelope, code: string, message: string, next = ""): void {
    this.peer.reply(env, "reply", toBinary(ReplySchema, create(ReplySchema, { result: { case: "error", value: { code, message, next, cause: "", details: new Uint8Array() } } })))
  }
}
