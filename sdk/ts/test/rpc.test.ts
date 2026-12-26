import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { CallSchema, EventSchema, ReplySchema, ServiceErrorSchema, StreamCloseSchema } from "../src/gen/pb/h7/svc/common_pb"
// gateway.Busy { retry_after_ms = 1 } has the same bytes; switch to gateway_pb once Task 6 regenerates it.
import { BusySchema } from "../src/gen/pb/h7/wire/v1/link_pb"
import { type Envelope, envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { Signal } from "../src/signal"
import { fakeClock } from "../src/testing/clock"
import { TestPeer } from "../src/testing/peer"
import { Dialer } from "../src/wire/dialer"
import { newSeed, signerFromSeed } from "../src/wire/keys"
import { fromServiceError, Rpc, type RpcOptions, serviceAddress } from "../src/client/rpc"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const GW = NODE.child("gateway", "main")
const gen = new MsgIdGen()

const busyReply = (ms: bigint) =>
  toBinary(ReplySchema, create(ReplySchema, { result: { case: "error", value: { code: "h7/busy", message: "rate limited", next: "", cause: "",
    details: toBinary(BusySchema, create(BusySchema, { retryAfterMs: ms })) } } }))

/** An Rpc on a fake clock: busy waits and limit windows move only in clock.advance. `nextSent` resolves on the next send. */
function setup(over: Partial<RpcOptions> = {}) {
  const sent: Envelope[] = []
  const sends = new Signal<Envelope>()
  const clock = fakeClock()
  const send = (e: Envelope) => {
    sent.push(e)
    sends.fire(e)
  }
  const rpc = new Rpc({ send, local: ME, node: NODE, gen, clock, ...over })
  const nextSent = () => sends.next()
  const answer = (to: Envelope, kind: Envelope["kind"], payload: Uint8Array) => rpc.deliver(envelope(kind, to.to, ME, payload, gen, { cause: to.id }))
  const ok = (b: Uint8Array) => toBinary(ReplySchema, create(ReplySchema, { result: { case: "ok", value: b } }))
  const err = (code: string) => toBinary(ReplySchema, create(ReplySchema, { result: { case: "error", value: { code, message: "no", next: "try", cause: "", details: new Uint8Array() } } }))
  return { rpc, sent, answer, ok, err, clock, sends, nextSent }
}

test("service addresses", () => {
  expect(serviceAddress(NODE, "gateway").toString()).toBe("h7://you/laptop/gateway/main")
  expect(serviceAddress(NODE, "files").toString()).toBe("h7://you/laptop/svc/files")
})

test("a call resolves with its reply's ok and rejects with its error's code", async () => {
  const { rpc, sent, answer, ok, err } = setup()
  const p = rpc.call("files", "read", Uint8Array.of(1))
  const call = sent[0]!
  expect(call.kind).toBe("call")
  expect(call.to.toString()).toBe("h7://you/laptop/svc/files")
  const body = fromBinary(CallSchema, call.payload)
  expect(body.target).toEqual({ case: "method", value: "read" })
  expect(body.args).toEqual(Uint8Array.of(1))
  answer(call, "reply", ok(Uint8Array.of(2)))
  expect(await p).toEqual(Uint8Array.of(2))
  const q = rpc.call("files", "read", new Uint8Array())
  answer(sent[1]!, "reply", err("h7/files_missing"))
  try {
    await q
    throw new Error("resolved")
  } catch (e) {
    expect((e as H7Error).code).toBe("h7/files_missing")
    expect((e as H7Error).next).toBe("try")
  }
})

test("a stream yields its chunks, ends on close, and cancel sends a cancel", async () => {
  const { rpc, sent, answer, ok } = setup()
  const s = rpc.open("gateway", "tree", Uint8Array.of(9))
  const open = sent[0]!
  expect(open.kind).toBe("stream_open")
  answer(open, "stream_chunk", ok(Uint8Array.of(1)))
  answer(open, "stream_chunk", ok(Uint8Array.of(2)))
  answer(open, "stream_close", toBinary(StreamCloseSchema, create(StreamCloseSchema, {})))
  const got: number[] = []
  for await (const item of s.items) got.push(item[0]!)
  expect(got).toEqual([1, 2])
  expect(await s.ended).toBeUndefined()
  const t = rpc.open("gateway", "log", new Uint8Array())
  t.cancel()
  const cancel = sent.at(-1)!
  expect(cancel.kind).toBe("cancel")
  expect(cancel.cause).toEqual(sent[1]!.id)
  expect(await t.ended).toBeUndefined()
})

test("remote events wait for the attach stream; unreliable ones keep only the latest", () => {
  const { rpc, sent } = setup()
  rpc.fire("gateway", "presence", Uint8Array.of(1), true)
  rpc.fire("gateway", "presence", Uint8Array.of(2), true)
  rpc.fire("files", "touched", Uint8Array.of(3), false)
  expect(sent.length).toBe(0)
  const attach = rpc.open("gateway", "attach", new Uint8Array())
  rpc.setAttach(attach.id)
  const fired = sent.slice(1)
  expect(fired.map((e) => e.kind)).toEqual(["stream_chunk", "stream_chunk"])
  expect(fired.every((e) => e.to.toString() === GW.toString() && e.cause && e.cause.every((b, i) => b === attach.id[i]))).toBe(true)
  const names = fired.map((e) => fromBinary(EventSchema, e.payload))
  expect(names.map((n) => n.name.value)).toEqual(["files.touched", "gateway.presence"])
  expect(names[1]!.body).toEqual(Uint8Array.of(2))
})

test("invoke is a call with a qualified remote; listen and subscribe match events", async () => {
  const { rpc, sent, answer, ok } = setup()
  const p = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(5))
  expect(fromBinary(CallSchema, sent[0]!.payload).target).toEqual({ case: "remote", value: "gateway.answer_prompt" })
  answer(sent[0]!, "reply", ok(Uint8Array.of(1)))
  expect(await p).toEqual(Uint8Array.of(1))
  const heard: number[] = []
  rpc.listen("thread", "delta", (b) => heard.push(b[0]!))
  rpc.subscribe("files", "changed", (b) => heard.push(b[0]! + 100))
  const ev = (from: Address, name: { case: "remote" | "event"; value: string }, b: number) =>
    rpc.deliver(envelope("event", from, ME, toBinary(EventSchema, create(EventSchema, { name, body: Uint8Array.of(b) })), gen))
  ev(GW, { case: "remote", value: "thread.delta" }, 1)
  ev(NODE.child("svc", "files"), { case: "event", value: "changed" }, 2)
  ev(NODE.child("svc", "other"), { case: "event", value: "changed" }, 3)
  expect(heard).toEqual([1, 102])
})

test("a full mailbox refuses stream chunks until the reader drains it", async () => {
  const { rpc, sent, answer, ok } = setup({ mailbox: 2 })
  const s = rpc.open("gateway", "log", new Uint8Array())
  expect(answer(sent[0]!, "stream_chunk", ok(Uint8Array.of(1)))).toBe(true)
  expect(answer(sent[0]!, "stream_chunk", ok(Uint8Array.of(2)))).toBe(true)
  expect(answer(sent[0]!, "stream_chunk", ok(Uint8Array.of(3)))).toBe(false)
  const it = s.items[Symbol.asyncIterator]()
  expect((await it.next()).value).toEqual(Uint8Array.of(1))
  expect(answer(sent[0]!, "stream_chunk", ok(Uint8Array.of(3)))).toBe(true)
})

test("an ended stream's unread items stay readable but stop counting against the mailbox", async () => {
  const { rpc, sent, answer, ok } = setup({ mailbox: 2 })
  const a = rpc.open("gateway", "log", new Uint8Array())
  answer(sent[0]!, "stream_chunk", ok(Uint8Array.of(1)))
  answer(sent[0]!, "stream_close", toBinary(StreamCloseSchema, create(StreamCloseSchema, {})))
  rpc.open("gateway", "log", new Uint8Array())
  expect(answer(sent[1]!, "stream_chunk", ok(Uint8Array.of(2)))).toBe(true)
  expect(answer(sent[1]!, "stream_chunk", ok(Uint8Array.of(3)))).toBe(true)
  const got: number[] = []
  for await (const item of a.items) got.push(item[0]!)
  expect(got).toEqual([1])
})

test("a busy call waits retry_after_ms and is sent again; waiting replaces refusing", async () => {
  const { rpc, sent, answer, ok, clock, nextSent } = setup()
  const waits: number[] = []
  rpc.waiting.connect((n) => waits.push(n))
  const p = rpc.invoke("thread", "slow", Uint8Array.of(1))
  const armed = clock.armed.next()
  answer(sent[0]!, "reply", busyReply(5n))
  expect((await armed) - clock.now()).toBe(5)
  const resent = nextSent()
  clock.advance(5)
  await resent
  expect(sent[1]!.id).not.toEqual(sent[0]!.id)
  expect(fromBinary(CallSchema, sent[1]!.payload).target).toEqual({ case: "remote", value: "thread.slow" })
  answer(sent[1]!, "reply", ok(Uint8Array.of(7)))
  expect(await p).toEqual(Uint8Array.of(7))
  expect(waits).toEqual([1, 0])
  const decoded = fromServiceError(create(ServiceErrorSchema, { code: "h7/busy", details: toBinary(BusySchema, create(BusySchema, { retryAfterMs: 40n })) }))
  expect(decoded.retryAfterMs).toBe(40)
})

test("invokes past a limit from AttachInfo wait their turn instead of being refused", async () => {
  const { rpc, sent, answer, ok, clock, nextSent } = setup()
  rpc.setLimits([{ remote: "gateway.answer_prompt", count: 2, perSecs: 1 }])
  const waits: number[] = []
  rpc.waiting.connect((n) => waits.push(n))
  const calls = [1, 2, 3].map((b) => rpc.invoke("gateway", "answer_prompt", Uint8Array.of(b)))
  expect(sent.length).toBe(2)
  expect(waits).toEqual([1])
  for (const e of sent.slice(0, 2)) answer(e, "reply", ok(new Uint8Array()))
  // The third waits for the window to end, a second after the first two.
  clock.advance(999)
  expect(clock.pending).toBe(1)
  expect(sent.length).toBe(2)
  const third = nextSent()
  clock.advance(1)
  await third
  expect(fromBinary(CallSchema, sent[2]!.payload).args).toEqual(Uint8Array.of(3))
  answer(sent[2]!, "reply", ok(new Uint8Array()))
  await Promise.all(calls)
  expect(waits).toEqual([1, 0])
})

test("a call still busy after busyWaitMs fails with h7/busy and its retry hint", async () => {
  const { rpc, sent, answer, clock, nextSent } = setup({ busyWaitMs: 20 })
  const p = rpc.call("files", "read", new Uint8Array())
  const waiting = rpc.waiting.next((n) => n === 1)
  answer(sent[0]!, "reply", busyReply(15n))
  await waiting
  const resent = nextSent()
  clock.advance(15)
  await resent
  // 15 ms more would end past the 20 ms budget: no third send.
  answer(sent[1]!, "reply", busyReply(15n))
  const e = await p.catch((x: H7Error) => x)
  expect(e).toBeInstanceOf(H7Error)
  expect((e as H7Error).code).toBe("h7/busy")
  expect((e as H7Error).retryAfterMs).toBe(15)
  expect(sent.length).toBe(2)
})

test("reconnected ends streams with h7/sdk_reconnected; close fails calls", async () => {
  const { rpc } = setup()
  const s = rpc.open("gateway", "tree", new Uint8Array())
  const c = rpc.call("files", "read", new Uint8Array())
  rpc.reconnected()
  expect((await s.ended)?.code).toBe("h7/sdk_reconnected")
  rpc.close()
  await expect(c).rejects.toThrow(H7Error)
  expect(() => rpc.open("gateway", "tree", new Uint8Array())).toThrow(H7Error)
})

test("close wakes a call waiting out a busy answer", async () => {
  const { rpc, sent, answer } = setup()
  const waits: number[] = []
  rpc.waiting.connect((n) => waits.push(n))
  const p = rpc.call("files", "read", new Uint8Array())
  const waiting = rpc.waiting.next((n) => n === 1)
  answer(sent[0]!, "reply", busyReply(10_000n))
  await waiting
  // The fake clock never moves, so only close can end the wait.
  rpc.close()
  const e = await p.catch((x: H7Error) => x)
  expect((e as H7Error).code).toBe("h7/sdk_closed")
  expect(waits).toEqual([1, 0])
  expect(sent.length).toBe(1)
})

test("the test peer answers a call over a real link", async () => {
  const peer = await TestPeer.create(NODE)
  peer.handler = {
    onEnvelope: (env, p) => {
      if (env.kind === "call") p.reply(env, "reply", toBinary(ReplySchema, create(ReplySchema, { result: { case: "ok", value: Uint8Array.of(42) } })))
    },
  }
  let rpc: Rpc | undefined
  const dialer = new Dialer({ endpoint: "mem:", addr: ME, signer: await signerFromSeed(newSeed()), dial: peer.dial, deliver: (e) => rpc?.deliver(e) ?? true })
  rpc = new Rpc({ send: (e) => dialer.send(e), local: ME, node: NODE, gen: dialer.gen })
  await dialer.start()
  expect(await rpc.call("files", "read", Uint8Array.of(1))).toEqual(Uint8Array.of(42))
  // The node answered, so its side of the link is counted.
  expect(peer.connections).toBe(1)
  expect(peer.received[0]!.kind).toBe("call")
  expect(peer.received[0]!.to.toString()).toBe("h7://you/laptop/svc/files")
  rpc.close()
  await dialer.close()
  await peer.drop()
})

const argOf = (e: Envelope) => fromBinary(CallSchema, e.payload).args[0]

test("paced invokes keep their order: a later invoke waits behind one already waiting", async () => {
  const { rpc, sent, clock, nextSent } = setup()
  rpc.setLimits([{ remote: "gateway.answer_prompt", count: 1, perSecs: 60 }])
  const calls: Promise<unknown>[] = []
  const go = (b: number) => calls.push(rpc.invoke("gateway", "answer_prompt", Uint8Array.of(b)).catch(() => undefined))
  go(1)
  go(2)
  expect(sent.map(argOf)).toEqual([1])
  // The window ends while 2 still sleeps (its timer is late): a new invoke must not take the free slot first.
  clock.skew(61_000)
  go(3)
  expect(sent.map(argOf)).toEqual([1])
  // Same limits again: the head re-reads its window at once. Then 3, the
  // new head, finds the window full again and sets a timer.
  const second = nextSent()
  const rearmed = clock.armed.next()
  rpc.setLimits([{ remote: "gateway.answer_prompt", count: 1, perSecs: 60 }])
  await second
  await rearmed
  expect(sent.map(argOf)).toEqual([1, 2])
  rpc.close()
  await Promise.all(calls)
})

test("a busy resend of a limited invoke waits for room in the window", async () => {
  const { rpc, sent, answer, ok, clock, nextSent } = setup()
  rpc.setLimits([{ remote: "gateway.answer_prompt", count: 1, perSecs: 0.3 }])
  const started = clock.now()
  const p = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(1))
  let armed = clock.armed.next()
  answer(sent[0]!, "reply", busyReply(1n))
  expect(await armed).toBe(started + 1)
  // After the 1 ms hint the resend waits for the window, which ends 300 ms after the first send.
  armed = clock.armed.next()
  clock.advance(1)
  expect(await armed).toBe(started + 300)
  expect(sent.length).toBe(1)
  const resent = nextSent()
  clock.advance(299)
  await resent
  answer(sent[1]!, "reply", ok(Uint8Array.of(2)))
  expect(await p).toEqual(Uint8Array.of(2))
})

test("a busy answer with retry_after_ms 0 waits the default, not 1 ms", async () => {
  const { rpc, sent, answer, ok, clock, nextSent } = setup()
  const p = rpc.call("files", "read", new Uint8Array())
  const armed = clock.armed.next()
  // An explicit field 1 = 0 (protobuf drops a default 0, so busyReply(0n) would carry no details).
  answer(sent[0]!, "reply", toBinary(ReplySchema, create(ReplySchema, { result: { case: "error", value: { code: "h7/busy", message: "", next: "", cause: "", details: Uint8Array.of(0x08, 0x00) } } })))
  expect((await armed) - clock.now()).toBe(50)
  const resent = nextSent()
  clock.advance(50)
  await resent
  answer(sent[1]!, "reply", ok(Uint8Array.of(3)))
  expect(await p).toEqual(Uint8Array.of(3))
})

test("a send that throws leaves no pending call or stream behind", async () => {
  let fail = false
  const sent: Envelope[] = []
  const rpc = new Rpc({ send: (e) => { if (fail) throw H7Error.sdk("h7/sdk_closed"); sent.push(e) }, local: ME, node: NODE, gen })
  const s = rpc.open("gateway", "log", new Uint8Array())
  fail = true
  expect(() => s.cancel()).not.toThrow()
  const e = await rpc.call("files", "read", new Uint8Array()).catch((x: H7Error) => x)
  expect((e as H7Error).code).toBe("h7/sdk_closed")
  expect(() => rpc.open("gateway", "log", new Uint8Array())).toThrow(H7Error)
  const inner = rpc as unknown as { calls: Map<string, unknown>; streams: Map<string, unknown> }
  expect(inner.calls.size).toBe(0)
  expect(inner.streams.size).toBe(0)
})

test("a listener that throws goes to onError and the others still run", () => {
  const errors: unknown[] = []
  const { rpc } = setup({ onError: (e) => errors.push(e) })
  const heard: number[] = []
  rpc.listen("thread", "delta", () => {
    throw new Error("bad handler")
  })
  rpc.listen("thread", "delta", (b) => heard.push(b[0]!))
  rpc.deliver(envelope("event", GW, ME, toBinary(EventSchema, create(EventSchema, { name: { case: "remote", value: "thread.delta" }, body: Uint8Array.of(4) })), gen))
  expect(heard).toEqual([4])
  expect((errors[0] as Error).message).toBe("bad handler")
})

test("close drops remote events that wait for the attach stream", () => {
  const { rpc } = setup()
  rpc.fire("gateway", "presence", Uint8Array.of(1), true)
  rpc.fire("files", "touched", Uint8Array.of(2), false)
  rpc.close()
  const inner = rpc as unknown as { reliable: unknown[]; latest: Map<string, unknown> }
  expect(inner.reliable.length).toBe(0)
  expect(inner.latest.size).toBe(0)
})

test("dropping a limit lets its waiters send in order", async () => {
  const { rpc, sent, sends } = setup()
  rpc.setLimits([{ remote: "gateway.answer_prompt", count: 1, perSecs: 60 }])
  const calls = [1, 2, 3].map((b) => rpc.invoke("gateway", "answer_prompt", Uint8Array.of(b)).catch(() => undefined))
  expect(sent.length).toBe(1)
  const all = sends.next(() => sent.length === 3)
  rpc.setLimits([])
  await all
  expect(sent.map(argOf)).toEqual([1, 2, 3])
  rpc.close()
  await Promise.all(calls)
})
