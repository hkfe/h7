// Recorded ProtoWire sessions: one canonical JSON envelope per line, the
// `h7 wire dump` format (h7-kernel's Envelope::to_canonical_json, Plan 1A).
// Writing is byte-exact with the kernel: keys in field order, no spaces, ids
// and bytes as lowercase hex, u64 as decimal strings, null for an absent
// grant or cause. Reading is as strict as the kernel's on shape (unknown or
// missing keys, uppercase hex, non-canonical u64 strings are errors) and as
// lenient as `h7_wire::json::undump` on layout (LF or CRLF, blank lines
// skipped, a leading byte order mark dropped). JSON.parse keeps the last of
// two duplicate keys and reads `1.0` as 1, where serde refuses both: the
// Rust round-trip test (server/wire/tests/sdk_sessions.rs) is the backstop.
//
// No imports from other test support files: this one stands alone.

import { readFileSync } from "node:fs"

import { Address } from "../../src/address"
import type { Envelope, Grant, Kind } from "../../src/envelope"
import { H7Error } from "../../src/errors"

const KINDS: ReadonlySet<string> = new Set<Kind>([
  "call",
  "reply",
  "event",
  "stream_open",
  "stream_chunk",
  "stream_close",
  "ack",
  "busy",
  "cancel",
])
const KEYS = ["ver", "kind", "id", "from", "to", "grant", "cause", "payload_hex"] as const
const U64_MAX = (1n << 64n) - 1n
const U32_MAX = 2 ** 32 - 1

function bad(what: string): never {
  throw H7Error.sdk("h7/sdk_decode", `session line: ${what}`)
}

export function toHex(b: Uint8Array): string {
  return Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("")
}

/** Lowercase, even-length hex only (the kernel's hexstr::decode). */
export function fromHex(s: string, field: string): Uint8Array {
  if (s.length % 2 !== 0 || !/^[0-9a-f]*$/.test(s)) bad(`${field} is not lowercase hex`)
  return Uint8Array.from({ length: s.length / 2 }, (_, i) => Number.parseInt(s.slice(i * 2, i * 2 + 2), 16))
}

function idFrom(s: unknown, field: string): Uint8Array {
  if (typeof s !== "string" || !/^[0-9a-f]{32}$/.test(s)) bad(`${field} is not a 32-digit lowercase hex id`)
  return fromHex(s, field)
}

/** Digits only, no sign, no leading zero (except "0"), at most u64::MAX. */
function u64From(s: unknown, field: string): bigint {
  if (typeof s !== "string" || !/^(0|[1-9][0-9]*)$/.test(s)) bad(`${field} is not a canonical decimal u64 string`)
  const v = BigInt(s)
  if (v > U64_MAX) bad(`${field} is above u64::MAX`)
  return v
}

function grantFrom(g: unknown): Grant {
  if (g === null) return { kind: "none" }
  if (typeof g !== "object" || Array.isArray(g)) bad("grant is not null or an object")
  const keys = Object.keys(g)
  if (keys.length !== 1) bad(`grant has keys ${JSON.stringify(keys)}`)
  const o = g as Record<string, unknown>
  if (keys[0] === "token") {
    if (typeof o.token !== "string") bad("grant.token is not a string")
    return { kind: "token", token: fromHex(o.token, "grant.token") }
  }
  if (keys[0] === "ref") return { kind: "ref", ref: u64From(o.ref, "grant.ref") }
  return bad(`grant variant ${JSON.stringify(keys[0])}`)
}

/** One canonical JSON line, exactly as h7-kernel writes it. */
export function envelopeToJson(env: Envelope): string {
  const grant =
    env.grant.kind === "none"
      ? null
      : env.grant.kind === "token"
        ? { token: toHex(env.grant.token) }
        : { ref: env.grant.ref.toString() }
  return JSON.stringify({
    ver: env.ver,
    kind: env.kind,
    id: toHex(env.id),
    from: env.from.toString(),
    to: env.to.toString(),
    grant,
    cause: env.cause ? toHex(env.cause) : null,
    payload_hex: toHex(env.payload),
  })
}

/** One canonical JSON line into the SDK's Envelope; strict like the kernel. */
export function envelopeFromJson(line: string): Envelope {
  let j: unknown
  try {
    j = JSON.parse(line)
  } catch (e) {
    return bad(`not JSON: ${(e as Error).message}`)
  }
  if (typeof j !== "object" || j === null || Array.isArray(j)) bad("not a JSON object")
  const o = j as Record<string, unknown>
  for (const k of Object.keys(o)) if (!(KEYS as readonly string[]).includes(k)) bad(`unknown key ${JSON.stringify(k)}`)
  for (const k of KEYS) if (!(k in o)) bad(`missing key ${JSON.stringify(k)}`)
  const ver = o.ver
  if (typeof ver !== "number" || !Number.isInteger(ver) || ver < 0 || ver > U32_MAX) bad("ver is not a u32")
  if (typeof o.kind !== "string" || !KINDS.has(o.kind)) bad(`unknown envelope kind ${JSON.stringify(o.kind)}`)
  if (typeof o.from !== "string" || typeof o.to !== "string") bad("from and to must be strings")
  const from = Address.tryParse(o.from) ?? bad(`bad address ${JSON.stringify(o.from)}`)
  const to = Address.tryParse(o.to) ?? bad(`bad address ${JSON.stringify(o.to)}`)
  if (typeof o.payload_hex !== "string") bad("payload_hex is not a string")
  const env: Envelope = {
    ver,
    kind: o.kind as Kind,
    id: idFrom(o.id, "id"),
    from,
    to,
    grant: grantFrom(o.grant),
    payload: fromHex(o.payload_hex, "payload_hex"),
  }
  if (o.cause !== null) env.cause = idFrom(o.cause, "cause")
  return env
}

/** A session's text into envelopes, with undump's layout rules. */
export function parseSession(text: string): Envelope[] {
  const out: Envelope[] = []
  const lines = text.split("\n")
  for (let i = 0; i < lines.length; i++) {
    let line = lines[i] as string
    if (i === 0 && line.startsWith("\u{feff}")) line = line.slice(1)
    line = line.trim()
    if (line === "") continue
    try {
      out.push(envelopeFromJson(line))
    } catch (e) {
      throw new H7Error("h7/sdk_decode", `line ${i + 1}: ${(e as Error).message}`)
    }
  }
  return out
}

/** Envelopes into a session's text, as `h7 wire dump` writes it (LF, one per line). */
export function writeSession(envs: readonly Envelope[]): string {
  return envs.map((e) => `${envelopeToJson(e)}\n`).join("")
}

export function readSession(path: string | URL): Envelope[] {
  return parseSession(readFileSync(path, "utf8"))
}
