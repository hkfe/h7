// Cross-language contract: protobuf-es (this SDK) and prost (h7-kernel,
// h7-wire) encode the same values to the same bytes. The golden files are
// written by the Rust tests (server/kernel/tests/golden_sdk.rs and
// server/wire/tests/golden_sdk.rs, H7_BLESS=1); this test only reads them.
//
// Each file is a JSON array of {name, fields, hex} cases (kernel cases also
// carry canonical_json), sorted by name. Bytes are lowercase hex, 64-bit
// integers decimal strings. `{RR*N}` in a hex or JSON string stands for N
// copies of byte RR, so megabyte payloads stay small on disk.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import { Address } from "../src/address"
import { decodeEnvelope, encodeEnvelope, type Envelope, type Grant, type Kind } from "../src/envelope"
import { encodeFrame, FrameReader } from "../src/frame"
import { LogEntrySchema } from "../src/gen/pb/log_entry_pb"
import {
  BusySchema,
  type HandshakeMsg,
  HandshakeMsgSchema,
  type Hello,
  HelloSchema,
  PeerKindSchema,
  type Proof,
  ProofSchema,
  type Refusal,
  RefusalSchema,
  type Welcome,
  WelcomeSchema,
} from "../src/gen/pb/h7/wire/v1/link_pb"
import { DEFAULT_WIRE } from "../src/wire/config"

const ROOT = join(import.meta.dir, "../../..")
const KERNEL = "server/kernel/tests/golden/protowire"
const LINK = "server/wire/tests/golden/link"

interface Case<F> {
  name: string
  canonical_json?: string
  fields: F
  hex: string
}

function load<F>(rel: string): Case<F>[] {
  const cases = JSON.parse(readFileSync(join(ROOT, rel), "utf8")) as Case<F>[]
  // Shape checks run at load time (outside any test), so they throw.
  if (!Array.isArray(cases) || cases.length === 0) throw new Error(`${rel}: no cases`)
  for (const c of cases) {
    if (typeof c.name !== "string" || typeof c.hex !== "string" || c.fields === undefined) {
      throw new Error(`${rel}: a case needs name, fields and hex: ${JSON.stringify(c).slice(0, 200)}`)
    }
  }
  const names = cases.map((c) => c.name)
  const sorted = [...new Set(names)].sort()
  if (names.join("\n") !== sorted.join("\n")) throw new Error(`${rel}: case names must be unique and sorted`)
  return cases
}

// ---------------------------------------------------------------------------
// Hex with `{RR*N}` runs.

const RUN = /\{([0-9a-f]{2})\*([1-9][0-9]*)\}/g

/** Expands runs; the result is plain text (hex or JSON). */
function expand(s: string): string {
  return s.replace(RUN, (_, unit: string, n: string) => unit.repeat(Number(n)))
}

/** Golden hex (runs allowed) to bytes, without building the long string. */
function bytesOf(s: string): Uint8Array {
  const parts: (Uint8Array | { byte: number; count: number })[] = []
  let at = 0
  let total = 0
  for (const m of s.matchAll(RUN)) {
    const lit = plainHex(s.slice(at, m.index ?? 0))
    parts.push(lit)
    const run = { byte: parseInt(m[1] as string, 16), count: Number(m[2]) }
    parts.push(run)
    total += lit.length + run.count
    at = (m.index ?? 0) + m[0].length
  }
  const tail = plainHex(s.slice(at))
  parts.push(tail)
  total += tail.length
  const out = new Uint8Array(total)
  let o = 0
  for (const p of parts) {
    if (p instanceof Uint8Array) {
      out.set(p, o)
      o += p.length
    } else {
      out.fill(p.byte, o, o + p.count)
      o += p.count
    }
  }
  return out
}

function plainHex(s: string): Uint8Array {
  if (s.length % 2 !== 0 || !/^[0-9a-f]*$/.test(s)) throw new Error(`bad golden hex ${JSON.stringify(s.slice(0, 40))}`)
  return Uint8Array.from(Buffer.from(s, "hex"))
}

function hexOf(b: Uint8Array): string {
  return Buffer.from(b).toString("hex")
}

/** -1 when equal, else the first differing offset (or the shorter length). */
function firstDiff(a: Uint8Array, b: Uint8Array): number {
  const n = Math.min(a.length, b.length)
  for (let i = 0; i < n; i++) if (a[i] !== b[i]) return i
  return a.length === b.length ? -1 : n
}

/** Equal bytes, reported as a name and offset instead of megabytes. */
function expectBytes(c: { name: string }, what: string, got: Uint8Array, want: Uint8Array): void {
  const at = firstDiff(got, want)
  const where = at < 0 ? "same" : `${c.name}: ${what} differs at byte ${at} (got ${got.length} bytes, want ${want.length})`
  expect(where).toBe("same")
}

// ---------------------------------------------------------------------------
// Envelope.

type GrantFields = { kind: "none" } | { kind: "token"; token: string } | { kind: "ref"; ref: string }

interface EnvelopeFields {
  ver: number
  kind: string
  id: string
  from: string
  to: string
  grant: GrantFields
  cause: string | null
  payload: string
}

function grantOf(g: GrantFields): Grant {
  if (g.kind === "token") return { kind: "token", token: bytesOf(g.token) }
  if (g.kind === "ref") return { kind: "ref", ref: BigInt(g.ref) }
  return { kind: "none" }
}

function envelopeOf(f: EnvelopeFields): Envelope {
  const env: Envelope = {
    ver: f.ver,
    kind: f.kind as Kind,
    id: bytesOf(f.id),
    from: Address.parse(f.from),
    to: Address.parse(f.to),
    grant: grantOf(f.grant),
    payload: bytesOf(f.payload),
  }
  if (f.cause !== null) env.cause = bytesOf(f.cause)
  return env
}

/** The decoded envelope as fields, every hex string written out in full. */
function envelopeFields(e: Envelope): EnvelopeFields {
  const grant: GrantFields =
    e.grant.kind === "token"
      ? { kind: "token", token: hexOf(e.grant.token) }
      : e.grant.kind === "ref"
        ? { kind: "ref", ref: e.grant.ref.toString() }
        : { kind: "none" }
  return {
    ver: e.ver,
    kind: e.kind,
    id: hexOf(e.id),
    from: e.from.toString(),
    to: e.to.toString(),
    grant,
    cause: e.cause ? hexOf(e.cause) : null,
    payload: hexOf(e.payload),
  }
}

function expandedEnvelopeFields(f: EnvelopeFields): EnvelopeFields {
  const grant: GrantFields = f.grant.kind === "token" ? { kind: "token", token: expand(f.grant.token) } : f.grant
  return { ...f, grant, payload: expand(f.payload) }
}

const envelopes = load<EnvelopeFields>(`${KERNEL}/envelope.json`)

test("golden envelopes cover every kind, grant form, cause form and payload size", () => {
  const kinds = new Set(envelopes.map((c) => c.fields.kind))
  expect([...kinds].sort()).toEqual(["ack", "busy", "call", "cancel", "event", "reply", "stream_chunk", "stream_close", "stream_open"])
  const grants = new Set(envelopes.map((c) => c.fields.grant.kind))
  expect([...grants].sort()).toEqual(["none", "ref", "token"])
  expect(envelopes.some((c) => c.fields.grant.kind === "ref" && c.fields.grant.ref === "18446744073709551615")).toBe(true)
  expect(envelopes.some((c) => c.fields.cause === null)).toBe(true)
  expect(envelopes.some((c) => c.fields.cause !== null)).toBe(true)
  expect(envelopes.some((c) => c.fields.payload === "")).toBe(true)
  expect(envelopes.some((c) => bytesOf(c.fields.payload).length >= 1 << 20)).toBe(true)
})

for (const c of envelopes) {
  test(`envelope ${c.name}: protobuf-es bytes match prost`, () => {
    const want = bytesOf(c.hex)
    expectBytes(c, "encodeEnvelope", encodeEnvelope(envelopeOf(c.fields)), want)
    const back = decodeEnvelope(want)
    expect(envelopeFields(back)).toEqual(expandedEnvelopeFields(c.fields))
    // The canonical JSON the Rust side wrote names the same value, in its
    // fixed key order.
    const json = JSON.parse(expand(c.canonical_json as string)) as Record<string, unknown>
    expect(Object.keys(json)).toEqual(["ver", "kind", "id", "from", "to", "grant", "cause", "payload_hex"])
    const g = c.fields.grant
    expect(json).toEqual({
      ver: c.fields.ver,
      kind: c.fields.kind,
      id: c.fields.id,
      from: c.fields.from,
      to: c.fields.to,
      grant: g.kind === "none" ? null : g.kind === "token" ? { token: expand(g.token) } : { ref: g.ref },
      cause: c.fields.cause,
      payload_hex: expand(c.fields.payload),
    })
  })
}

// ---------------------------------------------------------------------------
// Log entry (no SDK wrapper yet: the generated schema directly).

interface LogEntryFields {
  seq: string
  prev_hash: string
  time_ms: string
  cause: string | null
  actor: string
  kind: string
  taint: number
  payload: string
}

const entries = load<LogEntryFields>(`${KERNEL}/log_entry.json`)

test("golden log entries reach seq, time_ms and taint limits", () => {
  const seqs = entries.map((c) => c.fields.seq)
  expect(seqs).toContain("0")
  expect(seqs).toContain("18446744073709551615")
  expect(entries.map((c) => c.fields.time_ms)).toContain("18446744073709551615")
  expect(entries.map((c) => c.fields.time_ms)).toContain("0")
  expect(entries.map((c) => c.fields.taint)).toContain(4294967295)
  expect(entries.map((c) => c.fields.taint)).toContain(0)
})

for (const c of entries) {
  test(`log entry ${c.name}: protobuf-es bytes match prost`, () => {
    const f = c.fields
    const want = bytesOf(c.hex)
    const msg = create(LogEntrySchema, {
      seq: BigInt(f.seq),
      prevHash: bytesOf(f.prev_hash),
      timeMs: BigInt(f.time_ms),
      cause: f.cause === null ? new Uint8Array() : bytesOf(f.cause),
      actor: Address.parse(f.actor).toString(),
      kind: f.kind,
      taint: f.taint,
      payload: bytesOf(f.payload),
    })
    expectBytes(c, "toBinary(LogEntrySchema)", toBinary(LogEntrySchema, msg), want)
    const back = fromBinary(LogEntrySchema, want)
    expect(back.prevHash.length).toBe(32)
    expect({
      seq: back.seq.toString(),
      prev_hash: hexOf(back.prevHash),
      time_ms: back.timeMs.toString(),
      cause: back.cause.length === 0 ? null : hexOf(back.cause),
      actor: Address.parse(back.actor).toString(),
      kind: back.kind,
      taint: back.taint,
      payload: hexOf(back.payload),
    }).toEqual({ ...f, payload: expand(f.payload) })
    const json = JSON.parse(expand(c.canonical_json as string)) as Record<string, unknown>
    expect(Object.keys(json)).toEqual(["seq", "prev_hash", "time_ms", "cause", "actor", "kind", "taint", "payload_hex"])
    expect(json).toEqual({ seq: f.seq, prev_hash: f.prev_hash, time_ms: f.time_ms, cause: f.cause, actor: f.actor, kind: f.kind, taint: f.taint, payload_hex: expand(f.payload) })
  })
}

// ---------------------------------------------------------------------------
// link.proto.

function peerKind(name: string): number {
  const v = PeerKindSchema.values.find((x) => x.name === name)
  if (!v) throw new Error(`unknown PeerKind ${name}`)
  return v.number
}

function peerKindName(n: number): string {
  const v = PeerKindSchema.values.find((x) => x.number === n)
  if (!v) throw new Error(`unknown PeerKind ${n}`)
  return v.name
}

interface HelloFields {
  min_ver: number
  max_ver: number
  node_key: string
  features: string[]
  required: string[]
  nonce: string
  node: string
  kind: string
  addr: string
}

interface WelcomeFields {
  ver: number
  node_key: string
  features: string[]
  required: string[]
  nonce: string
  node: string
  kind: string
  addr: string
}

interface ProofFields {
  proof: string
}

interface RefusalFields {
  code: string
  detail: string
  refuser_lacks: boolean
}

type MsgFields = { hello: HelloFields } | { welcome: WelcomeFields } | { proof: ProofFields } | { refusal: RefusalFields }

interface HandshakeMsgFields {
  msg: MsgFields | null
}

interface BusyFields {
  retry_after_ms: string
}

const hello = {
  make: (f: HelloFields) =>
    create(HelloSchema, {
      minVer: f.min_ver,
      maxVer: f.max_ver,
      nodeKey: bytesOf(f.node_key),
      features: f.features,
      required: f.required,
      nonce: bytesOf(f.nonce),
      node: f.node,
      kind: peerKind(f.kind),
      addr: f.addr,
    }),
  fields: (m: Hello): HelloFields => ({
    min_ver: m.minVer,
    max_ver: m.maxVer,
    node_key: hexOf(m.nodeKey),
    features: m.features,
    required: m.required,
    nonce: hexOf(m.nonce),
    node: m.node,
    kind: peerKindName(m.kind),
    addr: m.addr,
  }),
}

const welcome = {
  make: (f: WelcomeFields) =>
    create(WelcomeSchema, {
      ver: f.ver,
      nodeKey: bytesOf(f.node_key),
      features: f.features,
      required: f.required,
      nonce: bytesOf(f.nonce),
      node: f.node,
      kind: peerKind(f.kind),
      addr: f.addr,
    }),
  fields: (m: Welcome): WelcomeFields => ({
    ver: m.ver,
    node_key: hexOf(m.nodeKey),
    features: m.features,
    required: m.required,
    nonce: hexOf(m.nonce),
    node: m.node,
    kind: peerKindName(m.kind),
    addr: m.addr,
  }),
}

const proof = {
  make: (f: ProofFields) => create(ProofSchema, { proof: bytesOf(f.proof) }),
  fields: (m: Proof): ProofFields => ({ proof: hexOf(m.proof) }),
  expand: (f: ProofFields): ProofFields => ({ proof: expand(f.proof) }),
}

const refusal = {
  make: (f: RefusalFields) => create(RefusalSchema, { code: f.code, detail: f.detail, refuserLacks: f.refuser_lacks }),
  fields: (m: Refusal): RefusalFields => ({ code: m.code, detail: m.detail, refuser_lacks: m.refuserLacks }),
}

function handshakeMake(f: HandshakeMsgFields): HandshakeMsg {
  const m = f.msg
  if (m === null) return create(HandshakeMsgSchema, {})
  if ("hello" in m) return create(HandshakeMsgSchema, { msg: { case: "hello", value: hello.make(m.hello) } })
  if ("welcome" in m) return create(HandshakeMsgSchema, { msg: { case: "welcome", value: welcome.make(m.welcome) } })
  if ("proof" in m) return create(HandshakeMsgSchema, { msg: { case: "proof", value: proof.make(m.proof) } })
  return create(HandshakeMsgSchema, { msg: { case: "refusal", value: refusal.make(m.refusal) } })
}

function handshakeFields(m: HandshakeMsg): HandshakeMsgFields {
  switch (m.msg.case) {
    case "hello":
      return { msg: { hello: hello.fields(m.msg.value) } }
    case "welcome":
      return { msg: { welcome: welcome.fields(m.msg.value) } }
    case "proof":
      return { msg: { proof: proof.fields(m.msg.value) } }
    case "refusal":
      return { msg: { refusal: refusal.fields(m.msg.value) } }
    default:
      return { msg: null }
  }
}

function handshakeExpand(f: HandshakeMsgFields): HandshakeMsgFields {
  return f.msg !== null && "proof" in f.msg ? { msg: { proof: proof.expand(f.msg.proof) } } : f
}

interface LinkSuite<F> {
  file: string
  encode: (f: F) => Uint8Array
  decode: (b: Uint8Array) => F
  expand?: (f: F) => F
}

function linkSuite<F>(s: LinkSuite<F>): Case<F>[] {
  const cases = load<F>(`${LINK}/${s.file}`)
  for (const c of cases) {
    test(`${s.file} ${c.name}: protobuf-es bytes match prost`, () => {
      const want = bytesOf(c.hex)
      expectBytes(c, "toBinary", s.encode(c.fields), want)
      expect(s.decode(want)).toEqual(s.expand ? s.expand(c.fields) : c.fields)
    })
  }
  return cases
}

const hellos = linkSuite<HelloFields>({
  file: "hello.json",
  encode: (f) => toBinary(HelloSchema, hello.make(f)),
  decode: (b) => hello.fields(fromBinary(HelloSchema, b)),
})
const welcomes = linkSuite<WelcomeFields>({
  file: "welcome.json",
  encode: (f) => toBinary(WelcomeSchema, welcome.make(f)),
  decode: (b) => welcome.fields(fromBinary(WelcomeSchema, b)),
})
linkSuite<ProofFields>({
  file: "proof.json",
  encode: (f) => toBinary(ProofSchema, proof.make(f)),
  decode: (b) => proof.fields(fromBinary(ProofSchema, b)),
  expand: proof.expand,
})
linkSuite<RefusalFields>({
  file: "refusal.json",
  encode: (f) => toBinary(RefusalSchema, refusal.make(f)),
  decode: (b) => refusal.fields(fromBinary(RefusalSchema, b)),
})
const handshakes = linkSuite<HandshakeMsgFields>({
  file: "handshake_msg.json",
  encode: (f) => toBinary(HandshakeMsgSchema, handshakeMake(f)),
  decode: (b) => handshakeFields(fromBinary(HandshakeMsgSchema, b)),
  expand: handshakeExpand,
})
const busies = linkSuite<BusyFields>({
  file: "busy.json",
  encode: (f) => toBinary(BusySchema, create(BusySchema, { retryAfterMs: BigInt(f.retry_after_ms) })),
  decode: (b) => ({ retry_after_ms: fromBinary(BusySchema, b).retryAfterMs.toString() }),
})

test("golden link vectors cover every oneof case, feature list sizes and busy limits", () => {
  const cases = new Set(handshakes.map((c) => (c.fields.msg === null ? "none" : Object.keys(c.fields.msg)[0])))
  expect([...cases].sort()).toEqual(["hello", "none", "proof", "refusal", "welcome"])
  for (const list of [hellos, welcomes]) {
    expect(list.some((c) => c.fields.features.length === 0)).toBe(true)
    expect(list.some((c) => c.fields.features.length >= 100)).toBe(true)
  }
  const retries = busies.map((c) => c.fields.retry_after_ms)
  expect(retries).toContain("0")
  expect(retries).toContain("18446744073709551615")
})

// ---------------------------------------------------------------------------
// Frames: LEB128 length, then the body.

interface FrameFields {
  len: number
  fill: string
  prefix: string
}

const frames = load<FrameFields>(`${LINK}/frames.json`)

test("golden frames span 1 to 4 byte prefixes up to the 16 MiB limit", () => {
  const lens = frames.map((c) => c.fields.len)
  for (const n of [0, 127, 128, 16383, 16384, 16 * 1024 * 1024]) expect(lens).toContain(n)
  expect(Math.max(...lens)).toBe(DEFAULT_WIRE.maxFrame)
})

for (const c of frames) {
  test(`frame ${c.name}: encodeFrame and FrameReader match the Rust codec`, () => {
    const f = c.fields
    const want = bytesOf(c.hex)
    const body = new Uint8Array(f.len).fill(parseInt(f.fill, 16))
    const framed = encodeFrame(body)
    expectBytes(c, "encodeFrame", framed, want)
    expect(hexOf(want.subarray(0, want.length - f.len))).toBe(f.prefix)
    for (const cut of [0, 1, Math.floor(want.length / 2), want.length]) {
      const r = new FrameReader(DEFAULT_WIRE.maxFrame)
      const got = [...r.push(want.slice(0, cut)), ...r.push(want.slice(cut))]
      expect(got.length).toBe(1)
      expectBytes(c, `FrameReader body (cut at ${cut})`, got[0] as Uint8Array, body)
    }
  })
}
