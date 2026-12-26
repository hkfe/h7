// A small, honest gateway for tests: attach, tree (with resume by marks),
// summary, log, first-wins prompts, presence, other services' calls, and
// server-to-client remotes, over TestPeer. Not exported from "@h7/sdk".

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"

import { Address } from "../address.js"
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
import { LogEntrySchema } from "../gen/pb/log_entry_pb.js"
import { generatedNodeTypes } from "../replica/types.js"
import { type Prop, toPbValue } from "../replica/value.js"
import type { DialFn } from "../wire/dialer.js"
import { TestPeer } from "./peer.js"

export type CallHandler = (args: Uint8Array, from: Address) => Uint8Array | Promise<Uint8Array>

type DeltaInit = MessageInitShape<typeof DeltaSchema>
interface Stream { kind: "attach" | "tree" | "summary" | "log"; open: Envelope; pattern?: string; thread?: string }
interface Logged { seq: bigint; kind: string; actor: string; payload: Uint8Array }

const types = generatedNodeTypes()
const ZERO = new Uint8Array(32)

/** A pattern like "thread/**" or "h7://you/laptop/thread/1/**" against an address. */
function matches(node: Address, pattern: string, address: string): boolean {
  const full = pattern.startsWith("h7://") ? pattern : `${node}/${pattern}`
  if (full.endsWith("/**")) {
    const base = full.slice(0, -3)
    return address === base || address.startsWith(`${base}/`)
  }
  return address === full
}

export class FakeGateway {
  readonly presences: { from: string; focus?: string; typing: boolean; name?: string }[] = []
  readonly answers: { prompt: string; answer: string; from: string }[] = []
  attaches = 0
  rules = 1
  limits: { remote: string; count: number; perSecs: number }[] = []
  private readonly nodes = new Map<string, { type: string; props: Map<string, { value: Prop; src?: string }> }>()
  private readonly history: { thread: string; seq: bigint; delta: DeltaInit; address: string }[] = []
  private readonly seqs = new Map<string, bigint>()
  private readonly logs = new Map<string, Logged[]>()
  private readonly handlers = new Map<string, CallHandler>()
  private readonly streams = new Map<string, Stream>()
  private readonly closedPrompts = new Set<string>()

  private constructor(readonly peer: TestPeer) {
    peer.handler = { onEnvelope: (env) => void this.on(env) }
  }

  static async create(node: Address = Address.parse("h7://you/laptop")): Promise<FakeGateway> {
    return new FakeGateway(await TestPeer.create(node))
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

  remove(node: string, type: string): void {
    this.nodes.delete(node)
    this.publish(node, undefined, { removed: { node, nodeType: type } })
  }

  append(thread: string, kind: string, payload: Uint8Array, actor = `${thread}/agent/main`): void {
    const log = this.logs.get(thread) ?? []
    this.logs.set(thread, log)
    const entry: Logged = { seq: BigInt(log.length + 1), kind, actor, payload }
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

  failure(code: string, message: string): void {
    for (const s of this.streams.values()) if (s.kind === "attach") this.chunk(s, { failure: { code, message, next: "", retryAfterMs: 0n } })
  }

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
      return this.ok(env, toBinary(GrantReplySchema, create(GrantReplySchema, { grant: Uint8Array.of(1, 2, 3), expiresMs: BigInt(Date.now() + 3_600_000) })))
    }
    const h = this.handlers.get(`${service}.${method}`)
    if (!h) return this.fail(env, "h7/gateway_no_handler", `no handler for ${service}.${method}`)
    try {
      this.ok(env, await h(call.args, env.from))
    } catch (e) {
      this.fail(env, (e as { code?: string }).code ?? "h7/fake_failed", (e as Error).message)
    }
  }

  private openStream(env: Envelope, method: string, args: Uint8Array): void {
    const key = idHex(env.id)
    if (method === "attach") {
      this.attaches++
      const s: Stream = { kind: "attach", open: env }
      this.streams.set(key, s)
      this.chunk(s, { attach: { client: env.from.toString(), grant: Uint8Array.of(1, 2, 3), grantExpiresMs: BigInt(Date.now() + 3_600_000), rules: this.rules, mailbox: 1024, serverVersion: "0.6.0-fake", limits: this.limits } })
    } else if (method === "tree") {
      const req = fromBinary(TreeRequestSchema, args)
      const s: Stream = { kind: "tree", open: env, pattern: req.pattern }
      this.streams.set(key, s)
      this.sendTree(s, req.resume && req.rules === this.rules ? req.marks : undefined)
    } else if (method === "summary") {
      const req = fromBinary(SummaryRequestSchema, args)
      const s: Stream = { kind: "summary", open: env, pattern: req.pattern }
      this.streams.set(key, s)
      this.sendSummary(s)
    } else if (method === "log") {
      const req = fromBinary(LogRequestSchema, args)
      const s: Stream = { kind: "log", open: env, thread: req.thread }
      this.streams.set(key, s)
      const after = req.from?.seq ?? 0n
      this.sendLog(s, (this.logs.get(req.thread) ?? []).filter((e) => e.seq > after))
    } else {
      this.peer.reply(env, "stream_close", toBinary(StreamCloseSchema, create(StreamCloseSchema, { error: { code: "h7/gateway_no_handler", message: method, next: "", cause: "", details: new Uint8Array() } })))
    }
  }

  private sendTree(s: Stream, marks: { thread: string; seq: bigint }[] | undefined): void {
    const pattern = s.pattern ?? ""
    const heads = [...this.seqs].filter(([t]) => t !== "").map(([thread, seq]) => ({ thread, seq, hash: ZERO }))
    if (marks) {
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
    const bytes = entries.map((e) => toBinary(LogEntrySchema, create(LogEntrySchema, { seq: e.seq, kind: e.kind, actor: e.actor, payload: e.payload, timeMs: BigInt(Date.now()) })))
    this.chunk(s, { log: { thread: s.thread ?? "", entries: bytes, reset: false, live: true, ...(last ? { head: { thread: s.thread ?? "", seq: last.seq, hash: ZERO } } : {}) } })
  }

  private onFunctionRemote(env: Envelope, name: string, args: Uint8Array): void {
    if (name !== "gateway.answer_prompt") return this.fail(env, "h7/gateway_unknown_remote", name)
    const req = fromBinary(AnswerPromptRemoteSchema, args)
    if (!this.nodes.has(req.prompt) || this.closedPrompts.has(req.prompt)) return this.fail(env, "h7/prompt_answered", "someone answered this prompt first")
    this.closedPrompts.add(req.prompt)
    this.answers.push({ prompt: req.prompt, answer: req.answer, from: env.from.toString() })
    this.ok(env, toBinary(AnswerPromptRemoteReplySchema, create(AnswerPromptRemoteReplySchema, { won: true })))
  }

  private onRemoteEvent(env: Envelope): void {
    const ev = fromBinary(EventSchema, env.payload)
    if (ev.name.case === "remote" && ev.name.value === "gateway.presence") {
      const p = fromBinary(PresenceRemoteSchema, ev.body)
      this.presences.push({ from: env.from.toString(), typing: p.typing, ...(p.focus ? { focus: p.focus } : {}), ...(p.name ? { name: p.name } : {}) })
    }
  }

  private chunk(s: Stream, ev: MessageInitShape<typeof ServerEventSchema>): void {
    const item = toBinary(ServerEventSchema, create(ServerEventSchema, ev))
    this.peer.reply(s.open, "stream_chunk", toBinary(ReplySchema, create(ReplySchema, { result: { case: "ok", value: item } })), s.open.to)
  }

  private ok(env: Envelope, body: Uint8Array): void {
    this.peer.reply(env, "reply", toBinary(ReplySchema, create(ReplySchema, { result: { case: "ok", value: body } })))
  }

  private fail(env: Envelope, code: string, message: string): void {
    this.peer.reply(env, "reply", toBinary(ReplySchema, create(ReplySchema, { result: { case: "error", value: { code, message, next: "", cause: "", details: new Uint8Array() } } })))
  }
}
