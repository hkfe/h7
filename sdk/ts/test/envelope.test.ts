import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { ackFor, busyFor, busyRetryAfter, decodeEnvelope, encodeEnvelope, envelope, type Envelope, laneOf } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"

const gen = new MsgIdGen()
const me = Address.parse("h7://o/n")
const svc = Address.parse("h7://o/n/svc/x")
const hex = (b: Uint8Array) => Buffer.from(b).toString("hex")

test("the bytes match prost's encoding of the same envelope (field order, defaults skipped)", () => {
  const env: Envelope = { ver: 1, kind: "call", id: Uint8Array.from({ length: 16 }, (_, i) => i), from: me, to: svc,
    grant: { kind: "none" }, payload: new TextEncoder().encode("hi") }
  expect(hex(encodeEnvelope(env))).toBe(
    "0801" + "1001" + "1a10000102030405060708090a0b0c0d0e0f" + "2208" + "68373a2f2f6f2f6e" + "2a0e" + "68373a2f2f6f2f6e2f7376632f78" + "4a026869",
  )
})

test("every kind, grants and causes round-trip", () => {
  for (const kind of ["call", "reply", "event", "stream_open", "stream_chunk", "stream_close", "ack", "busy", "cancel"] as const) {
    const cause = gen.next()
    const env = envelope(kind, me, svc, Uint8Array.of(1, 2, 3), gen, { cause, grant: { kind: "token", token: Uint8Array.of(9) } })
    const back = decodeEnvelope(encodeEnvelope(env))
    expect(back.kind).toBe(kind)
    expect(back.id).toEqual(env.id)
    expect(back.cause).toEqual(cause)
    expect(back.from.toString()).toBe("h7://o/n")
    expect(back.to.toString()).toBe("h7://o/n/svc/x")
    expect(back.grant).toEqual({ kind: "token", token: Uint8Array.of(9) })
    expect(back.payload).toEqual(Uint8Array.of(1, 2, 3))
  }
  const ref = decodeEnvelope(encodeEnvelope(envelope("call", me, svc, new Uint8Array(), gen, { grant: { kind: "ref", ref: 3n } })))
  expect(ref.grant).toEqual({ kind: "ref", ref: 3n })
  expect(decodeEnvelope(encodeEnvelope(envelope("event", me, svc, new Uint8Array(), gen))).cause).toBeUndefined()
})

test("bad envelopes are coded errors", () => {
  const good = envelope("call", me, svc, new Uint8Array(), gen)
  const shortId = encodeEnvelope({ ...good, id: Uint8Array.of(1) })
  const noKind = encodeEnvelope(good).slice(0)
  noKind[3] = 0 // kind field value -> KIND_UNSPECIFIED
  for (const bad of [shortId, Uint8Array.of(0xff, 0xff, 0xff), noKind]) {
    expect(() => decodeEnvelope(bad)).toThrow(H7Error)
  }
})

test("ack and busy answer the envelope they refer to", () => {
  const env = envelope("call", me, svc, new Uint8Array(), gen)
  const ack = ackFor(env, gen)
  expect(ack.kind).toBe("ack")
  expect(ack.cause).toEqual(env.id)
  expect(ack.from.toString()).toBe(svc.toString())
  expect(ack.to.toString()).toBe(me.toString())
  expect(ack.payload.length).toBe(0)
  const busy = busyFor(env, 250, gen)
  expect(busy.kind).toBe("busy")
  expect(busyRetryAfter(decodeEnvelope(encodeEnvelope(busy)))).toBe(250)
  expect(laneOf(env)).toBe("h7://o/n h7://o/n/svc/x")
})

test("busy clamps a negative, NaN or infinite retry to 0 and rounds up", () => {
  const env = envelope("call", me, svc, new Uint8Array(), gen)
  for (const bad of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY, -5]) {
    expect(busyRetryAfter(busyFor(env, bad, gen))).toBe(0)
  }
  expect(busyRetryAfter(busyFor(env, 1.2, gen))).toBe(2)
})
