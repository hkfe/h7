import { readdirSync, readFileSync } from "node:fs"

import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { decodeEnvelope, encodeEnvelope, type Envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { envelopeFromJson, envelopeToJson, parseSession, toHex, writeSession } from "./support/session_file"

// Copied from server/kernel/tests/json.rs (the wire-dump goldens): keep in step.
const ENVELOPE_JSON =
  '{"ver":1,"kind":"call","id":"00000000000100000000000000000002","from":"h7://you/laptop/client/tui-1","to":"h7://you/laptop/svc/files","grant":{"ref":"3"},"cause":"00000000000100000000000000000001","payload_hex":"dead"}'
// envelope_grant_and_cause_forms: no grant, no cause, empty payload, stream_open.
const BARE_JSON =
  '{"ver":1,"kind":"stream_open","id":"00000000000100000000000000000002","from":"h7://you/laptop/client/tui-1","to":"h7://you/laptop/svc/files","grant":null,"cause":null,"payload_hex":""}'
// envelope_grant_and_cause_forms: a token grant.
const TOKEN_JSON = ENVELOPE_JSON.replace('{"ref":"3"}', '{"token":"0b1c"}')
// u64_values_are_strings: u64::MAX stays a string.
const MAX_REF_JSON = ENVELOPE_JSON.replace('{"ref":"3"}', '{"ref":"18446744073709551615"}')

const SESSIONS = new URL("./sessions/", import.meta.url)
const sessionFiles = readdirSync(SESSIONS).filter((f) => f.endsWith(".jsonl")).sort()

function golden(): Envelope {
  const id = new Uint8Array(16)
  id[5] = 1
  id[15] = 2
  const cause = new Uint8Array(16)
  cause[5] = 1
  cause[15] = 1
  return {
    ver: 1,
    kind: "call",
    id,
    from: Address.parse("h7://you/laptop/client/tui-1"),
    to: Address.parse("h7://you/laptop/svc/files"),
    grant: { kind: "ref", ref: 3n },
    cause,
    payload: Uint8Array.of(0xde, 0xad),
  }
}

/** Structural view for toEqual: Address objects compare by text. */
function view(e: Envelope) {
  return { ...e, from: e.from.toString(), to: e.to.toString() }
}

test("the kernel golden writes byte for byte and reads back", () => {
  expect(envelopeToJson(golden())).toBe(ENVELOPE_JSON)
  expect(view(envelopeFromJson(ENVELOPE_JSON))).toEqual(view(golden()))
})

test("grant and cause forms match the kernel's goldens", () => {
  const { cause: _, ...noCause } = golden()
  const bare: Envelope = { ...noCause, kind: "stream_open", grant: { kind: "none" }, payload: new Uint8Array() }
  expect(envelopeToJson(bare)).toBe(BARE_JSON)
  expect(envelopeFromJson(BARE_JSON).cause).toBeUndefined()
  expect(envelopeFromJson(BARE_JSON).grant).toEqual({ kind: "none" })
  const token: Envelope = { ...golden(), grant: { kind: "token", token: Uint8Array.of(0x0b, 0x1c) } }
  expect(envelopeToJson(token)).toBe(TOKEN_JSON)
  expect(envelopeFromJson(TOKEN_JSON).grant).toEqual(token.grant)
})

test("u64 grant refs stay exact above 2^53", () => {
  const max = envelopeFromJson(MAX_REF_JSON)
  expect(max.grant).toEqual({ kind: "ref", ref: (1n << 64n) - 1n })
  expect(envelopeToJson(max)).toBe(MAX_REF_JSON)
  const odd = ENVELOPE_JSON.replace('"3"', '"9007199254740993"')
  expect(envelopeFromJson(odd).grant).toEqual({ kind: "ref", ref: 9007199254740993n })
  expect(envelopeToJson(envelopeFromJson(odd))).toBe(odd)
})

test("reading is as strict as the kernel's", () => {
  const bad = [
    ENVELOPE_JSON.replace('"call"', '"shout"'),
    ENVELOPE_JSON.replace('"dead"', '"DEAD"'),
    ENVELOPE_JSON.replace('"dead"', '"dea"'),
    ENVELOPE_JSON.replace("00000000000100000000000000000002", "xyz"),
    ENVELOPE_JSON.replace("00000000000100000000000000000002", "0000000000010000000000000000000A"),
    ENVELOPE_JSON.replace("00000000000100000000000000000001", "0000000000010000000000000000000B"),
    ...["DEAD", "abc", "zz"].map((t) => ENVELOPE_JSON.replace('{"ref":"3"}', `{"token":"${t}"}`)),
    ...["03", "+3", "", "1e3", "-1", "18446744073709551616"].map((r) => ENVELOPE_JSON.replace('{"ref":"3"}', `{"ref":"${r}"}`)),
    ENVELOPE_JSON.replace('{"ref":"3"}', '{"ref":3}'),
    ENVELOPE_JSON.replace('{"ref":"3"}', '{"ref":"3","token":"00"}'),
    ENVELOPE_JSON.replace('{"ref":"3"}', '{"lease":"3"}'),
    ENVELOPE_JSON.replace('{"ref":"3"}', '"ref"'),
    ENVELOPE_JSON.replace('{"ver":1', '{"extra":0,"ver":1'),
    ENVELOPE_JSON.replace('"grant":{"ref":"3"},', ""),
    ENVELOPE_JSON.replace('"cause":"00000000000100000000000000000001",', ""),
    ENVELOPE_JSON.replace("payload_hex", "payload"),
    ENVELOPE_JSON.replace('"ver":1', '"ver":-1'),
    ENVELOPE_JSON.replace('"ver":1', '"ver":1.5'),
    ENVELOPE_JSON.replace('"ver":1', '"ver":"1"'),
    ENVELOPE_JSON.replace('"ver":1', '"ver":4294967296'),
    ENVELOPE_JSON.replace("h7://you/laptop/svc/files", "h7://you"),
    ENVELOPE_JSON.replace("h7://you/laptop/svc/files", "h7://you/laptop/node/x"),
    ENVELOPE_JSON.replace("h7://you/laptop/svc/files", "http://you/laptop"),
    "[]",
    "null",
    "{",
  ]
  for (const line of bad) {
    expect(() => envelopeFromJson(line), line).toThrow(H7Error)
  }
})

test("a session file reads with undump's layout rules: CRLF, blank lines, a byte order mark", () => {
  const text = `\u{feff}${ENVELOPE_JSON}\r\n\r\n   \n${BARE_JSON}\n`
  const envs = parseSession(text)
  expect(envs.length).toBe(2)
  expect(writeSession(envs)).toBe(`${ENVELOPE_JSON}\n${BARE_JSON}\n`)
  expect(parseSession("")).toEqual([])
  expect(() => parseSession(`${ENVELOPE_JSON}\n{"expect":{}}\n`)).toThrow(/line 2/)
})

test("every recorded session is canonical: it re-writes byte for byte", () => {
  expect(sessionFiles.length).toBeGreaterThan(0)
  for (const f of sessionFiles) {
    const text = readFileSync(new URL(f, SESSIONS), "utf8")
    expect(text.includes("\r"), `${f} has CR line endings`).toBe(false)
    expect(writeSession(parseSession(text)), f).toBe(text)
  }
})

test("every recorded envelope survives the SDK's protobuf codec", () => {
  for (const f of sessionFiles) {
    for (const env of parseSession(readFileSync(new URL(f, SESSIONS), "utf8"))) {
      const line = envelopeToJson(env)
      expect(envelopeToJson(decodeEnvelope(encodeEnvelope(env))), `${f}: ${line}`).toBe(line)
    }
  }
})

test("recorded sessions are coherent: causes name earlier envelopes, a repeated id is a redelivery", () => {
  for (const f of sessionFiles) {
    if (f === "kernel_golden.jsonl" || f === "envelope_edges.jsonl") continue // single envelopes, no session
    const seen = new Map<string, string>()
    for (const env of parseSession(readFileSync(new URL(f, SESSIONS), "utf8"))) {
      const id = toHex(env.id)
      const line = envelopeToJson(env)
      if (env.cause) expect(seen.has(toHex(env.cause)), `${f}: cause of ${id}`).toBe(true)
      const before = seen.get(id)
      if (before !== undefined) expect(line, `${f}: ${id} resent with changes`).toBe(before)
      seen.set(id, line)
    }
  }
})

test("the attach skeleton holds the link-level shapes it records", () => {
  const envs = parseSession(readFileSync(new URL("attach_skeleton.jsonl", SESSIONS), "utf8"))
  const kinds = new Set(envs.map((e) => e.kind))
  for (const k of ["call", "reply", "event", "stream_open", "stream_chunk", "stream_close", "ack", "busy", "cancel"] as const) {
    expect(kinds.has(k), k).toBe(true)
  }
  const busy = envs.find((e) => e.kind === "busy")
  expect(busy && toHex(busy.payload)).toBe("08fa01") // h7.wire.v1.Busy{retry_after_ms: 250}
})
