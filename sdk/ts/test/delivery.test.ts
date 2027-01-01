import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { ackFor, busyFor, busyRetryAfter, envelope, type Envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { idHex, MsgIdGen } from "../src/msgid"
import { wireConfig } from "../src/wire/config"
import { DedupeWindow } from "../src/wire/dedupe"
import { Inbox } from "../src/wire/inbox"
import { Outbox } from "../src/wire/outbox"

const gen = new MsgIdGen()
const me = Address.parse("h7://o/n/client/c")
const gw = Address.parse("h7://o/n/gateway/main")
const svc = Address.parse("h7://o/n/svc/x")
const env = (to = gw, n = 0) => envelope("call", me, to, Uint8Array.of(n), gen)
const nums = (es: Envelope[]) => es.map((e) => e.payload[0])

test("credit: at most laneWindow unacked per lane, other lanes unaffected", () => {
  const out = new Outbox(wireConfig({ laneWindow: 3 }))
  const sent = Array.from({ length: 5 }, (_, i) => env(gw, i))
  for (const e of sent) out.push(e)
  out.push(env(svc, 9))
  expect(nums(out.ready(0))).toEqual([0, 1, 2, 9])
  expect(out.ready(0)).toEqual([])
  expect(out.ack(idHex(sent[0]!.id))).toBe(true)
  expect(out.ack(idHex(sent[0]!.id))).toBe(false)
  expect(nums(out.ready(1))).toEqual([3])
  expect(out.pending).toBe(5)
  expect(out.oldestUnackedAt()).toBe(0)
})

test("busy pauses the lane and resends from the refused envelope, in order", () => {
  const out = new Outbox(wireConfig({ maxRetryAfterMs: 1000 }))
  const sent = Array.from({ length: 4 }, (_, i) => env(gw, i))
  for (const e of sent) out.push(e)
  expect(nums(out.ready(0))).toEqual([0, 1, 2, 3])
  out.ack(idHex(sent[0]!.id))
  out.busy(idHex(sent[1]!.id), 5000, 10)
  expect(out.ready(500)).toEqual([])
  expect(out.nextWakeAt(500)).toBe(1010)
  expect(nums(out.ready(1010))).toEqual([1, 2, 3])
})

test("a reset resends everything unacked, in order", () => {
  const out = new Outbox(wireConfig())
  const sent = Array.from({ length: 3 }, (_, i) => env(gw, i))
  for (const e of sent) out.push(e)
  out.ready(0)
  out.ack(idHex(sent[1]!.id))
  out.reset()
  expect(out.oldestUnackedAt()).toBeUndefined()
  expect(nums(out.ready(5))).toEqual([0, 2])
})

test("withdraw drops queued and in-flight envelopes by id or cause; the rest still go after a reset", () => {
  const out = new Outbox(wireConfig({ laneWindow: 2 }))
  const open = envelope("stream_open", me, gw, Uint8Array.of(0), gen)
  const chunk = envelope("stream_chunk", me, gw, Uint8Array.of(1), gen, { cause: open.id })
  const call = env(gw, 2)
  const later = envelope("stream_open", me, gw, Uint8Array.of(3), gen)
  for (const e of [open, chunk, call, later]) out.push(e)
  expect(nums(out.ready(0))).toEqual([0, 1])
  out.withdraw(new Set([idHex(open.id), idHex(later.id)]))
  expect(out.pending).toBe(1)
  expect(out.ack(idHex(open.id))).toBe(false)
  out.reset()
  expect(nums(out.ready(1))).toEqual([2])
  expect(out.ack(idHex(call.id))).toBe(true)
  expect(out.pending).toBe(0)
  // A withdrawn id may be pushed again.
  out.push(open)
  expect(nums(out.ready(2))).toEqual([0])
})

test("the inbox acks, drops duplicates, and keeps a lane's order after a busy", () => {
  const inbox = new Inbox(wireConfig({ laneBlockTtlMs: 100 }), gen)
  let full = true
  const got: number[] = []
  const deliver = (e: Envelope) => {
    if (full) return false
    got.push(e.payload[0]!)
    return true
  }
  const [a, b] = [env(gw, 1), env(gw, 2)]
  const other = env(svc, 7)
  const r1 = inbox.receive(a, deliver, 0)
  expect(r1.kind).toBe("busy")
  expect(r1.reply.cause).toEqual(a.id)
  full = false
  expect(inbox.receive(b, deliver, 1).kind).toBe("busy")
  expect(inbox.receive(other, deliver, 1).kind).toBe("delivered")
  expect(inbox.receive(a, deliver, 2).kind).toBe("delivered")
  expect(inbox.receive(b, deliver, 3).kind).toBe("delivered")
  const dup = inbox.receive(a, deliver, 4)
  expect(dup.kind).toBe("duplicate")
  expect(dup.reply.kind).toBe("ack")
  expect(got).toEqual([7, 1, 2])
})

test("a blocked lane unblocks after the ttl if the refused id never comes back", () => {
  const inbox = new Inbox(wireConfig({ laneBlockTtlMs: 100 }), gen)
  let full = true
  const deliver = () => !full
  inbox.receive(env(gw, 1), deliver, 0)
  full = false
  expect(inbox.receive(env(gw, 2), deliver, 50).kind).toBe("busy")
  expect(inbox.receive(env(gw, 3), deliver, 101).kind).toBe("delivered")
})

test("the dedupe window forgets the oldest ids and the least recent senders", () => {
  const d = new DedupeWindow(2, 2)
  d.record("a", "1")
  d.record("a", "2")
  d.record("a", "3")
  expect(d.seen("a", "1")).toBe(false)
  expect(d.seen("a", "3")).toBe(true)
  d.record("b", "1")
  d.seen("a", "3")
  d.record("c", "1")
  expect(d.seen("b", "1")).toBe(false)
  expect(d.seen("a", "2")).toBe(true)
})

// Parity with h7-wire's tests (server/wire/tests/outbox.rs and inbox.rs).

test("an unknown ack or busy is ignored", () => {
  const out = new Outbox(wireConfig())
  const e = env(gw, 1)
  out.push(e)
  expect(nums(out.ready(0))).toEqual([1])
  expect(out.ack("00".repeat(16))).toBe(false)
  out.busy("00".repeat(16), 1000, 0)
  expect(out.nextWakeAt(0)).toBeUndefined()
  expect(out.pending).toBe(1)
  expect(out.oldestUnackedAt()).toBe(0)
  out.reset()
  expect(nums(out.ready(1))).toEqual([1])
})

test("control kinds are never queued", () => {
  const out = new Outbox(wireConfig())
  const e = env(gw, 1)
  out.push(ackFor(e, gen))
  out.push(busyFor(e, 10, gen))
  expect(out.pending).toBe(0)
  expect(out.ready(0)).toEqual([])
})

test("an id already queued is dropped, so one ack clears it", () => {
  const out = new Outbox(wireConfig())
  const e = env(gw, 1)
  out.push(e)
  out.push(e)
  expect(out.pending).toBe(1)
  expect(nums(out.ready(0))).toEqual([1])
  expect(out.ack(idHex(e.id))).toBe(true)
  expect(out.pending).toBe(0)
  expect(out.ready(1)).toEqual([])
})

test("an ack for an envelope not yet sent is ignored and it is still sent", () => {
  const out = new Outbox(wireConfig({ laneWindow: 1 }))
  const [a, b] = [env(gw, 1), env(gw, 2)]
  out.push(a)
  out.push(b)
  expect(nums(out.ready(0))).toEqual([1])
  expect(out.ack(idHex(b.id))).toBe(false)
  expect(out.pending).toBe(2)
  expect(out.ack(idHex(a.id))).toBe(true)
  expect(nums(out.ready(1))).toEqual([2])
})

test("a busy behind an unacked envelope resends only from the refused one", () => {
  const out = new Outbox(wireConfig())
  const sent = Array.from({ length: 3 }, (_, i) => env(gw, i))
  for (const e of sent) out.push(e)
  out.ready(0)
  out.busy(idHex(sent[1]!.id), 20, 5)
  expect(out.oldestUnackedAt()).toBe(0)
  expect(out.ready(10)).toEqual([])
  expect(out.nextWakeAt(10)).toBe(25)
  expect(nums(out.ready(25))).toEqual([1, 2])
  expect(out.nextWakeAt(25)).toBeUndefined()
})

test("a busy pause holds an envelope pushed later on the same lane", () => {
  const out = new Outbox(wireConfig())
  const a = env(gw, 1)
  out.push(a)
  out.ready(0)
  out.busy(idHex(a.id), 100, 0)
  out.push(env(gw, 2))
  out.push(env(svc, 3))
  expect(nums(out.ready(50))).toEqual([3])
  expect(out.nextWakeAt(50)).toBe(100)
  expect(nums(out.ready(100))).toEqual([1, 2])
})

test("a paused lane survives its last ack, so a later push still waits", () => {
  const out = new Outbox(wireConfig())
  const a = env(gw, 1)
  out.push(a)
  out.ready(0)
  out.busy(idHex(a.id), 100, 0)
  expect(out.ack(idHex(a.id))).toBe(true)
  out.push(env(gw, 2))
  expect(out.ready(50)).toEqual([])
  expect(out.nextWakeAt(50)).toBe(100)
  expect(nums(out.ready(100))).toEqual([2])
})

test("a NaN or infinite maxRetryAfterMs falls back to the default cap", () => {
  for (const bad of [Number.NaN, Number.POSITIVE_INFINITY]) {
    const out = new Outbox(wireConfig({ maxRetryAfterMs: bad }))
    const a = env(gw, 1)
    out.push(a)
    out.ready(0)
    out.busy(idHex(a.id), 1e9, 10)
    expect(out.nextWakeAt(10)).toBe(10 + 60_000)
    expect(out.ready(60_009)).toEqual([])
    expect(nums(out.ready(60_010))).toEqual([1])
  }
})

test("blocked lanes are capped: the oldest block goes when a new lane blocks", () => {
  const inbox = new Inbox(wireConfig({ laneBlockTtlMs: 1000, dedupeSenders: 2 }), gen)
  const third = Address.parse("h7://o/n/svc/y")
  const full = () => false
  const open = () => true
  for (const [i, to] of [gw, svc, third].entries()) {
    expect(inbox.receive(env(to, i), full, i).kind).toBe("busy")
  }
  expect(inbox.receive(env(gw, 10), open, 3).kind).toBe("delivered")
  expect(inbox.receive(env(svc, 11), open, 3).kind).toBe("busy")
  expect(inbox.receive(env(third, 12), open, 3).kind).toBe("busy")
})

test("at the blocked-lane cap, expired blocks go before live ones", () => {
  const inbox = new Inbox(wireConfig({ laneBlockTtlMs: 100, dedupeSenders: 2 }), gen)
  const third = Address.parse("h7://o/n/svc/y")
  const full = () => false
  const open = () => true
  const a = env(gw, 1)
  expect(inbox.receive(a, full, 0).kind).toBe("busy")
  expect(inbox.receive(env(svc, 2), full, 10).kind).toBe("busy")
  // Refusing gw's id again refreshes its block to 150; svc's ends at 110.
  expect(inbox.receive(a, full, 50).kind).toBe("busy")
  expect(inbox.receive(env(third, 3), full, 120).kind).toBe("busy")
  expect(inbox.receive(env(gw, 4), open, 130).kind).toBe("busy")
  expect(inbox.receive(env(svc, 5), open, 130).kind).toBe("delivered")
})

test("a long busy pause does not count toward the ack timeout", () => {
  const out = new Outbox(wireConfig())
  const a = env(gw, 1)
  out.push(a)
  out.ready(0)
  out.busy(idHex(a.id), 60_000, 0)
  expect(out.oldestUnackedAt()).toBeUndefined()
  out.ready(60_000)
  expect(out.oldestUnackedAt()).toBe(60_000)
})

test("a negative or NaN retry_after resumes at once", () => {
  const out = new Outbox(wireConfig())
  const a = env(gw, 1)
  out.push(a)
  out.ready(0)
  out.busy(idHex(a.id), -5, 7)
  expect(nums(out.ready(7))).toEqual([1])
  out.busy(idHex(a.id), Number.NaN, 8)
  expect(nums(out.ready(8))).toEqual([1])
})

test("a long lane drains in order across many acks", () => {
  const out = new Outbox(wireConfig({ laneWindow: 4 }))
  const sent = Array.from({ length: 3000 }, (_, i) => env(gw, i % 256))
  for (const e of sent) out.push(e)
  const seen: number[] = []
  let t = 0
  while (out.pending > 0) {
    const batch = out.ready(t++)
    expect(batch.length).toBeLessThanOrEqual(4)
    for (const e of batch) {
      seen.push(e.payload[0]!)
      expect(out.ack(idHex(e.id))).toBe(true)
    }
  }
  expect(seen).toEqual(sent.map((e) => e.payload[0]!))
})

test("a duplicate is acked, not delivered, even while its lane is blocked", () => {
  const inbox = new Inbox(wireConfig(), gen)
  let full = false
  const got: number[] = []
  const deliver = (e: Envelope) => {
    if (full) return false
    got.push(e.payload[0]!)
    return true
  }
  const [a, b] = [env(gw, 1), env(gw, 2)]
  expect(inbox.receive(a, deliver, 0).kind).toBe("delivered")
  full = true
  expect(inbox.receive(b, deliver, 1).kind).toBe("busy")
  const dup = inbox.receive(a, deliver, 2)
  expect(dup.kind).toBe("duplicate")
  expect(dup.reply.kind).toBe("ack")
  expect(dup.reply.cause).toEqual(a.id)
  expect(got).toEqual([1])
})

test("the inbox's busy carries the busy hint and names the refused envelope", () => {
  const inbox = new Inbox(wireConfig({ busyHintMs: 75 }), gen)
  const a = env(gw, 1)
  const r = inbox.receive(a, () => false, 0)
  expect(r.reply.kind).toBe("busy")
  expect(busyRetryAfter(r.reply)).toBe(75)
  expect(r.reply.to.toString()).toBe(me.toString())
  expect(r.reply.from.toString()).toBe(gw.toString())
  expect(r.reply.cause).toEqual(a.id)
})

test("the inbox refuses a control envelope (the link routes those to the outbox)", () => {
  const inbox = new Inbox(wireConfig(), gen)
  const ack = ackFor(env(gw, 1), gen)
  let err: unknown
  try {
    inbox.receive(ack, () => true, 0)
  } catch (e) {
    err = e
  }
  expect(err).toBeInstanceOf(H7Error)
  expect((err as H7Error).code).toBe("h7/sdk_protocol")
})

test("the dedupe window clamps zero sizes to one", () => {
  const d = new DedupeWindow(0, 0)
  d.record("a", "1")
  expect(d.seen("a", "1")).toBe(true)
  d.record("a", "2")
  expect(d.seen("a", "1")).toBe(false)
  expect(d.seen("a", "2")).toBe(true)
  d.record("b", "1")
  expect(d.seen("a", "2")).toBe(false)
  expect(d.seen("b", "1")).toBe(true)
})

test("recording an id twice does not push another id out", () => {
  const d = new DedupeWindow(2, 1)
  d.record("a", "1")
  d.record("a", "2")
  d.record("a", "2")
  expect(d.seen("a", "1")).toBe(true)
  expect(d.seen("a", "2")).toBe(true)
})
