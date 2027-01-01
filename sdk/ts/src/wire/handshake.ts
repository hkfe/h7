// The ProtoWire handshake (spec 5, Plan 3 decision 7 and Task 9): Hello,
// Welcome, Proof, Refusal in envelopes to h7://_/_/wire/handshake; each
// proof signs the transcript of both messages' exact bytes. The client
// dials; acceptHandshake is the node side, for the SDK's test server. The
// checks, their order and the Refusal fields match Plan 3's Rust side, so
// both report the same code for the same fault.

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"

import { Address } from "../address.js"
import { type Clock, realClock, type Timer } from "../clock.js"
import { type Envelope, envelope, type Kind, PROTOWIRE_VERSION } from "../envelope.js"
import { codeSpec, H7Error } from "../errors.js"
import { type MsgIdGen, randomBytes } from "../msgid.js"
import { Codes } from "../gen/errors.js"
import { type HandshakeMsg, HandshakeMsgSchema, PeerKind as PbPeerKind, type Refusal } from "../gen/pb/h7/wire/v1/link_pb.js"
import type { Conn } from "./conn.js"
import { type Signer, verify } from "./keys.js"

export const HANDSHAKE_ADDR = Address.parse("h7://_/_/wire/handshake")
export const MIN_VER = 1
export const MAX_VER = PROTOWIRE_VERSION
/** Plan 3's features minus grant_ref.v1: the SDK always sends grants in full. */
export const CLIENT_FEATURES: readonly string[] = ["lane.v1", "busy.v1", "dedupe.v1"]

const utf8 = (s: string) => new TextEncoder().encode(s)
const CONTEXT = utf8("h7 ProtoWire v1 handshake transcript")
const SAME_VERSION = "run a client and server of the same H7 version"
/** Plan 3's next step for a peer that breaks the handshake. */
const BROKE_NEXT = "the peer broke the handshake; update it"

/** A handshake fault by the peer, with Plan 3's next step (spec 10.2: every error has one). */
function broke(code: typeof Codes.WIRE_HANDSHAKE | typeof Codes.WIRE_BAD_KEY | typeof Codes.WIRE_BAD_PROOF, message: string): H7Error {
  return new H7Error(code, message, { next: BROKE_NEXT })
}

export type PeerKind = "node" | "client" | "agent"

export interface LocalHello {
  kind: PeerKind
  addr: Address
  node: Address
  signer: Signer
  features: string[]
  required: string[]
  /** A client's: the node it must reach (ExpectedServer). */
  server?: ExpectedServer
}

/**
 * The node a client must reach: its address and its public key (for a local
 * home, the `[[key]]` of kind "node" in identity/known.toml). The client
 * signs nothing for a server that does not name this node, carry this key
 * and prove it holds it.
 */
export interface ExpectedServer {
  node: Address
  key: Uint8Array
}

export interface Peer {
  kind: PeerKind
  addr: Address
  node: Address
  key: Uint8Array
  ver: number
  /** The features both sides offer: what the link may use. */
  features: Set<string>
  /** Every feature the peer listed, in its order: for a server, its capabilities (client parity, design section 4). */
  offered: readonly string[]
}

/**
 * A client's hello. The server must be the client address's node; with
 * `server`, it must also carry `server.key` and prove it holds it.
 */
export function clientHello(addr: Address, signer: Signer, server?: ExpectedServer): LocalHello {
  return { kind: "client", addr, node: addr.nodeAddress(), signer, features: [...CLIENT_FEATURES], required: [], ...(server ? { server } : {}) }
}

/**
 * The server is not the node this client expects. Thrown to the caller;
 * the server itself gets an h7/wire_peer_key refusal.
 */
function wrongServer(why: string): H7Error {
  return H7Error.sdk(Codes.SDK_WRONG_SERVER, why)
}

function sameBytes(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i])
}

/** What a client checks of the welcome's identity before it verifies the proof and signs. */
function checkServer(local: LocalHello, peer: Peer): void {
  if (local.kind !== "client") return
  const want = local.server?.node ?? local.node
  if (!peer.node.equals(want)) throw wrongServer(`it says it is ${peer.node}, not ${want}`)
  if (local.server && !sameBytes(peer.key, local.server.key)) throw wrongServer(`its key is not the key of ${want} in identity/known.toml`)
}

export function nodeHello(node: Address, signer: Signer, features: string[] = [...CLIENT_FEATURES]): LocalHello {
  return { kind: "node", addr: node, node, signer, features, required: [] }
}

/** Whether envelopes from `addr` may arrive over a link to `peer` (Plan 3 decisions 12 and 14). */
export function speaksFor(peer: Pick<Peer, "kind" | "addr">, addr: Address): boolean {
  return peer.kind === "node" ? addr.nodeAddress().equals(peer.addr) : addr.isWithin(peer.addr)
}

/**
 * What a Refusal for an error carries on the wire, when it is not the error's
 * message (Rust's `refuse`). `message` is the sentence for the refused side's
 * user (Refusal.message); empty means the refused side builds its own text.
 */
const WIRE_DETAIL = new WeakMap<H7Error, { detail: string; refuserLacks: boolean; message?: string }>()

/** A version Refusal's detail, as the Rust side sends it: the refuser's range, then the refused side's. */
export function versionDetail(ours: [number, number], theirs: [number, number]): string {
  return `ours=${ours[0]}-${ours[1]};theirs=${theirs[0]}-${theirs[1]}`
}

/** A version range as people read it: `2` for one version, `1-3` for more (Rust's `range`). */
function rangeText([lo, hi]: [number, number]): string {
  return lo === hi ? `${lo}` : `${lo}-${hi}`
}

/** Which side of a client link to upgrade: the one whose newest version is older (Rust's `upgrade`). */
export function upgradeStep(client: [number, number], server: [number, number]): string {
  return client[1] < server[1] ? "upgrade this client to the server's H7 version" : "upgrade the H7 server to this client's version"
}

/** The version mismatch on a client link, in the same words on both ends (Rust's `version_message`). */
function clientVersionMessage(client: [number, number], server: [number, number]): string {
  return `this H7 client speaks protocol ${rangeText(client)} but the server speaks ${rangeText(server)}: ${upgradeStep(client, server)}`
}

/** A version error on a client link: the server refuses (or the client gives up) with the same sentence. */
function clientVersionError(ours: [number, number], theirs: [number, number], client: [number, number], server: [number, number]): H7Error {
  const message = clientVersionMessage(client, server)
  const err = new H7Error(Codes.WIRE_VERSION, message, { next: upgradeStep(client, server) })
  WIRE_DETAIL.set(err, { detail: versionDetail(ours, theirs), refuserLacks: false, message })
  return err
}

/**
 * The version a client link runs, decided by the node (`ours`): a client must
 * speak exactly the node's newest version. Any other client is refused, never
 * downgraded. A range with min above max names no version: a bad hello.
 * Rust's `client_version`.
 */
export function clientVersion(ours: [number, number], theirs: [number, number]): number {
  if (theirs[0] > theirs[1]) throw broke(Codes.WIRE_HANDSHAKE, "expected a version range with min at most max")
  if (theirs[1] === ours[1] && ours[0] <= ours[1]) return ours[1]
  throw clientVersionError(ours, theirs, theirs, ours)
}

export function pickVersion(ours: [number, number], theirs: [number, number]): number {
  const lo = Math.max(ours[0], theirs[0])
  const hi = Math.min(ours[1], theirs[1])
  if (lo > hi) {
    const err = new H7Error(Codes.WIRE_VERSION, `no common ProtoWire version: ours ${ours[0]}..${ours[1]}, theirs ${theirs[0]}..${theirs[1]}`, { next: SAME_VERSION })
    WIRE_DETAIL.set(err, { detail: versionDetail(ours, theirs), refuserLacks: false })
    throw err
  }
  return hi
}

export function checkFeatures(ours: { offer: string[]; required: string[] }, theirs: { offer: string[]; required: string[] }): Set<string> {
  const theyLack = ours.required.find((f) => !theirs.offer.includes(f))
  const weLack = theyLack === undefined ? theirs.required.find((f) => !ours.offer.includes(f)) : undefined
  const lacking = theyLack ?? weLack
  if (lacking !== undefined) {
    const who = theyLack !== undefined ? "the peer does not offer it" : "this side does not offer it"
    const err = new H7Error(Codes.WIRE_FEATURE_MISSING, `the feature ${lacking} is required but ${who}`, { next: SAME_VERSION, cause: lacking })
    WIRE_DETAIL.set(err, { detail: lacking, refuserLacks: theyLack === undefined })
    throw err
  }
  return new Set(ours.offer.filter((f) => theirs.offer.includes(f)))
}

function u64be(n: number): Uint8Array {
  const b = new Uint8Array(8)
  new DataView(b.buffer).setBigUint64(0, BigInt(n))
  return b
}

export function transcript(role: "/dialer" | "/acceptor", hello: Uint8Array, welcome: Uint8Array, binding: Uint8Array = new Uint8Array(32)): Uint8Array {
  const parts = [CONTEXT, utf8(role), u64be(hello.length), hello, u64be(welcome.length), welcome, binding]
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0))
  let at = 0
  for (const p of parts) {
    out.set(p, at)
    at += p.length
  }
  return out
}

const KIND_TO_PB: Record<PeerKind, PbPeerKind> = { node: PbPeerKind.NODE, client: PbPeerKind.CLIENT, agent: PbPeerKind.AGENT }

function kindFromPb(k: PbPeerKind): PeerKind {
  if (k === PbPeerKind.UNSPECIFIED || k === PbPeerKind.NODE) return "node"
  if (k === PbPeerKind.CLIENT) return "client"
  if (k === PbPeerKind.AGENT) return "agent"
  throw broke(Codes.WIRE_HANDSHAKE, `unknown peer kind ${k}`)
}

/** The kind, node and address a hello or welcome claims, checked for shape. */
function claimed(kind: PbPeerKind, node: string, addr: string): [PeerKind, Address, Address] {
  const k = kindFromPb(kind)
  const n = Address.tryParse(node)
  if (!n?.isNode()) throw broke(Codes.WIRE_HANDSHAKE, `${JSON.stringify(node)} is not a node address`)
  const a = addr === "" ? n : Address.tryParse(addr)
  if (!a) throw broke(Codes.WIRE_HANDSHAKE, `${JSON.stringify(addr)} is not an address`)
  const fits = k === "node" ? a.equals(n) : !a.isNode() && a.nodeAddress().equals(n)
  if (!fits) throw broke(Codes.WIRE_HANDSHAKE, `${a} does not fit a ${k} of ${n}`)
  return [k, n, a]
}

function checkKey(key: Uint8Array): void {
  if (key.length !== 32) throw broke(Codes.WIRE_BAD_KEY, `a key is 32 bytes, got ${key.length}`)
}

function checkNonce(nonce: Uint8Array): void {
  if (nonce.length !== 32) throw broke(Codes.WIRE_HANDSHAKE, `a nonce is 32 bytes, got ${nonce.length}`)
}

type HsInit = NonNullable<MessageInitShape<typeof HandshakeMsgSchema>["msg"]>

/** Sends one handshake message; returns its exact payload bytes for the transcript. */
async function sendMsg(conn: Conn, from: Address, kind: Kind, msg: HsInit, gen: MsgIdGen, cause?: Uint8Array): Promise<Uint8Array> {
  const body = toBinary(HandshakeMsgSchema, create(HandshakeMsgSchema, { msg }))
  await conn.send(envelope(kind, from, HANDSHAKE_ADDR, body, gen, cause ? { cause } : {}))
  return body
}

/** Receives one handshake message and its envelope (whose payload is the exact bytes). */
async function recvMsg(conn: Conn): Promise<[HandshakeMsg["msg"], Envelope]> {
  const env = await conn.recv()
  if (!env) throw H7Error.sdk(Codes.SDK_HANDSHAKE, "the connection closed during the handshake")
  if (!env.to.equals(HANDSHAKE_ADDR)) throw broke(Codes.WIRE_HANDSHAKE, "an envelope outside the handshake address")
  let msg: HandshakeMsg
  try {
    msg = fromBinary(HandshakeMsgSchema, env.payload)
  } catch (e) {
    throw H7Error.sdk(Codes.SDK_DECODE, (e as Error).message)
  }
  if (msg.msg.case === undefined) throw broke(Codes.WIRE_HANDSHAKE, "an empty handshake message")
  return [msg.msg, env]
}

function asH7(e: unknown): H7Error {
  return e instanceof H7Error ? e : H7Error.sdk(Codes.SDK_HANDSHAKE, e instanceof Error ? e.message : String(e))
}

/** Sends a Refusal for `sent` and closes; throws `thrown` (by default the same error). */
async function refuse(conn: Conn, from: Address, sent: H7Error, gen: MsgIdGen, thrown: H7Error = sent): Promise<never> {
  const wire = WIRE_DETAIL.get(sent) ?? { detail: sent.message, refuserLacks: false }
  const value = { code: sent.code, detail: wire.detail, refuserLacks: wire.refuserLacks, message: wire.message ?? "" }
  await sendMsg(conn, from, "event", { case: "refusal", value }, gen).catch(() => {})
  await conn.close()
  throw thrown
}

/** The refusal a client sends a server that is not the node it expects (Rust's PeerKeyMismatch). */
function notOurs(err: H7Error): H7Error {
  return new H7Error(Codes.WIRE_PEER_KEY, err.message, { next: "the peer is not who it claims to be; check its node key" })
}

function nextFor(code: string): string {
  if (code === Codes.WIRE_NOT_ADMITTED || code === "") return "pair this client with the server (h7 pair) and try again"
  if (code === Codes.WIRE_FEATURE_MISSING || code === Codes.WIRE_VERSION) return SAME_VERSION
  return "check that the server runs and that this client is paired"
}

const VERSION_DETAIL = /^ours=(\d+)-(\d+);theirs=(\d+)-(\d+)$/
export const REFUSAL_CODE_MAX = 64
export const REFUSAL_TEXT_MAX = 512

/** Peer text made safe to show: control characters become spaces, and long text is cut (Rust's `peer_text`). */
export function peerText(s: string, max: number): string {
  const chars = [...s]
  const out = chars.slice(0, max).join("").replace(/[\u0000-\u001f\u007f-\u009f]/g, " ")
  return chars.length > max ? `${out}...` : out
}

/**
 * A version refusal whose detail gives both ranges names the side to upgrade:
 * the one with the older newest version (client parity, design section 4).
 * The detail stays data; it is never shown as the message. `said` is the
 * refuser's own sentence (Refusal.message), shown as it came when set.
 */
function versionRefused(r: Refusal, by: string, me: string, client: boolean, said: string): H7Error | undefined {
  const m = VERSION_DETAIL.exec(r.detail)
  if (!m) return undefined
  const [lo, hi, theirLo, theirHi] = [m[1], m[2], m[3], m[4]].map(Number) as [number, number, number, number]
  if (client) {
    const step = upgradeStep([theirLo, theirHi], [lo, hi])
    return new H7Error(r.code, said || clientVersionMessage([theirLo, theirHi], [lo, hi]), { next: step, cause: r.detail, from: "server" })
  }
  if (hi === theirHi) return undefined
  const older = theirHi < hi ? me : by
  const message = said || `${by} speaks ProtoWire ${lo}..${hi} and ${me} speaks ${theirLo}..${theirHi}`
  return new H7Error(r.code, message, { next: `upgrade ${older}`, cause: r.detail, from: "client" })
}

/**
 * The error a peer's Refusal stands for. Only a code of the wire area is kept: any
 * other (an h7/sdk_* code that retry logic treats as transient, say) becomes
 * h7/sdk_refused with the peer's code as the cause, like Rust's from_refusal.
 * `by` names the refuser and `me` this side; `client` is true when this side
 * is a client, for a version refusal's next step. A Refusal.message, when
 * set, is the user's text as the refuser wrote it and replaces the built one.
 */
function refused(raw: Refusal, by: string, me: string, client: boolean): H7Error {
  const r = { ...raw, code: peerText(raw.code, REFUSAL_CODE_MAX), detail: peerText(raw.detail, REFUSAL_TEXT_MAX) }
  const said = peerText(raw.message, REFUSAL_TEXT_MAX)
  const version = r.code === Codes.WIRE_VERSION ? versionRefused(r, by, me, client, said) : undefined
  if (version) return version
  const message = said || `${by} refused the link: ${r.detail || r.code || "no reason given"}`
  // The peer refused: from names its side.
  const from = client ? "server" : "client"
  if (codeSpec(r.code)?.area === "wire") return new H7Error(r.code, message, { next: nextFor(r.code), cause: r.detail, from })
  return new H7Error(Codes.SDK_REFUSED, message, { next: nextFor(""), cause: r.code || r.detail, from })
}

/** Races the handshake against the timeout; a timeout closes the connection so nothing stays parked on it. */
function within<T>(ms: number, conn: Conn, p: Promise<T>, clock: Clock = realClock): Promise<T> {
  // The loser of the race must not surface as an unhandled rejection.
  p.catch(() => {})
  let timer: Timer | undefined
  const late = new Promise<never>((_, reject) => {
    timer = clock.setTimer(() => {
      reject(H7Error.sdk(Codes.SDK_TIMEOUT, "during the handshake"))
      conn.close().catch(() => {})
    }, ms)
  })
  return Promise.race([p, late]).finally(() => timer?.cancel())
}

/** Any failure closes the connection: a refused or broken handshake leaves no link behind. */
async function closingOnError<T>(conn: Conn, p: Promise<T>): Promise<T> {
  try {
    return await p
  } catch (e) {
    await conn.close().catch(() => {})
    throw e
  }
}

export function dialHandshake(conn: Conn, local: LocalHello, timeoutMs: number, gen: MsgIdGen, clock: Clock = realClock): Promise<Peer> {
  return within(timeoutMs, conn, closingOnError(conn, dial(conn, local, gen)), clock)
}

function checkWelcome(local: LocalHello, w: Extract<HandshakeMsg["msg"], { case: "welcome" }>["value"]): Peer {
  checkKey(w.nodeKey)
  // A client runs only on its newest version: a server that picked a lower
  // one (an older server, or one that still negotiates) is refused. Nodes
  // take any version they speak.
  const ours: [number, number] = [MIN_VER, MAX_VER]
  const theirs: [number, number] = [w.ver, w.ver]
  if (local.kind === "client" && w.ver !== MAX_VER) throw clientVersionError(ours, theirs, ours, theirs)
  if (w.ver < MIN_VER || w.ver > MAX_VER) {
    const err = new H7Error(Codes.WIRE_VERSION, `the server chose ProtoWire ${w.ver}, this ${local.kind} speaks ${MIN_VER}..${MAX_VER}`, { next: SAME_VERSION })
    WIRE_DETAIL.set(err, { detail: versionDetail(ours, theirs), refuserLacks: false })
    throw err
  }
  checkNonce(w.nonce)
  const features = checkFeatures({ offer: local.features, required: local.required }, { offer: w.features, required: w.required })
  const [kind, node, addr] = claimed(w.kind, w.node, w.addr)
  if (kind !== "node") throw broke(Codes.WIRE_HANDSHAKE, "only a node accepts a link")
  const peer: Peer = { kind, node, addr, key: w.nodeKey, ver: w.ver, features, offered: Object.freeze([...w.features]) }
  checkServer(local, peer)
  return peer
}

async function dial(conn: Conn, local: LocalHello, gen: MsgIdGen): Promise<Peer> {
  const hello = await sendMsg(
    conn,
    local.addr,
    "call",
    {
      case: "hello",
      value: {
        minVer: MIN_VER,
        maxVer: MAX_VER,
        nodeKey: local.signer.publicKey,
        features: local.features,
        required: local.required,
        nonce: randomBytes(32),
        node: local.node.toString(),
        kind: KIND_TO_PB[local.kind],
        addr: local.addr.toString(),
      },
    },
    gen,
  )
  const [first, welcomeEnv] = await recvMsg(conn)
  if (first.case === "refusal") throw refused(first.value, "the server", `this ${local.kind}`, local.kind === "client")
  if (first.case !== "welcome") throw broke(Codes.WIRE_HANDSHAKE, `expected a welcome, got a ${first.case}`)
  let peer: Peer
  try {
    peer = checkWelcome(local, first.value)
  } catch (e) {
    const err = asH7(e)
    if (err.code === Codes.SDK_WRONG_SERVER) return refuse(conn, local.addr, notOurs(err), gen, err)
    return refuse(conn, local.addr, err, gen)
  }
  const welcome = welcomeEnv.payload
  const [proofMsg] = await recvMsg(conn)
  if (proofMsg.case === "refusal") throw refused(proofMsg.value, "the server", `this ${local.kind}`, local.kind === "client")
  if (proofMsg.case !== "proof") throw broke(Codes.WIRE_HANDSHAKE, `expected a proof, got a ${proofMsg.case}`)
  if (!(await verify(peer.key, transcript("/acceptor", hello, welcome), proofMsg.value.proof))) {
    const sent = broke(Codes.WIRE_BAD_PROOF, "the acceptor's proof does not verify")
    // With an expected key the welcome carried it, so the server does not hold it.
    const thrown = local.server ? wrongServer(`its proof does not verify with the key of ${local.server.node}`) : H7Error.sdk(Codes.SDK_HANDSHAKE, "the server's proof does not verify")
    return refuse(conn, local.addr, sent, gen, thrown)
  }
  const sig = await local.signer.sign(transcript("/dialer", hello, welcome))
  await sendMsg(conn, local.addr, "event", { case: "proof", value: { proof: sig } }, gen)
  return peer
}

/** The node side, for the SDK's test server; `proofSigner` exists only so a test can forge a proof. */
export function acceptHandshake(conn: Conn, local: LocalHello, timeoutMs: number, admit: (peer: Peer) => boolean, gen: MsgIdGen, proofSigner: Signer = local.signer): Promise<Peer> {
  return within(timeoutMs, conn, closingOnError(conn, accept(conn, local, admit, gen, proofSigner)))
}

function checkHello(local: LocalHello, h: Extract<HandshakeMsg["msg"], { case: "hello" }>["value"], admit: (peer: Peer) => boolean): Peer {
  checkKey(h.nodeKey)
  checkNonce(h.nonce)
  // A client is held to the node's newest version, never downgraded; nodes
  // and agents negotiate (Rust's accept side).
  const ver = h.kind === PbPeerKind.CLIENT ? clientVersion([MIN_VER, MAX_VER], [h.minVer, h.maxVer]) : pickVersion([MIN_VER, MAX_VER], [h.minVer, h.maxVer])
  const features = checkFeatures({ offer: local.features, required: local.required }, { offer: h.features, required: h.required })
  const [kind, node, addr] = claimed(h.kind, h.node, h.addr)
  if (kind !== "node" && !node.equals(local.node)) throw broke(Codes.WIRE_HANDSHAKE, `${addr} is not a client or agent of ${local.node}`)
  const peer: Peer = { kind, node, addr, key: h.nodeKey, ver, features, offered: Object.freeze([...h.features]) }
  if (!admit(peer)) {
    const err = new H7Error(Codes.WIRE_NOT_ADMITTED, `${addr} is not admitted`, { next: nextFor(Codes.WIRE_NOT_ADMITTED) })
    WIRE_DETAIL.set(err, { detail: addr.toString(), refuserLacks: false })
    throw err
  }
  return peer
}

async function accept(conn: Conn, local: LocalHello, admit: (peer: Peer) => boolean, gen: MsgIdGen, proofSigner: Signer): Promise<Peer> {
  const [first, helloEnv] = await recvMsg(conn)
  if (first.case !== "hello") throw broke(Codes.WIRE_HANDSHAKE, `expected a hello, got a ${first.case}`)
  let peer: Peer
  try {
    peer = checkHello(local, first.value, admit)
  } catch (e) {
    return refuse(conn, local.addr, asH7(e), gen)
  }
  const hello = helloEnv.payload
  const welcome = await sendMsg(
    conn,
    local.addr,
    "reply",
    {
      case: "welcome",
      value: {
        ver: peer.ver,
        nodeKey: local.signer.publicKey,
        features: local.features,
        required: local.required,
        nonce: randomBytes(32),
        node: local.node.toString(),
        kind: KIND_TO_PB[local.kind],
        addr: local.addr.toString(),
      },
    },
    gen,
    helloEnv.id,
  )
  const proof = await proofSigner.sign(transcript("/acceptor", hello, welcome))
  await sendMsg(conn, local.addr, "event", { case: "proof", value: { proof } }, gen)
  const [last] = await recvMsg(conn)
  if (last.case === "refusal") throw refused(last.value, "the dialer", `this ${local.kind}`, false)
  if (last.case !== "proof") throw broke(Codes.WIRE_HANDSHAKE, `expected a proof, got a ${last.case}`)
  if (!(await verify(peer.key, transcript("/dialer", hello, welcome), last.value.proof))) {
    return refuse(conn, local.addr, broke(Codes.WIRE_BAD_PROOF, "the dialer's proof does not verify"), gen)
  }
  return peer
}
