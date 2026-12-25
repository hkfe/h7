// RemoteFunction timing and delivery under pressure (spec 10.1, Plan 8
// decisions 7 and 10, Plan 12 Tasks 8 and 9): h7/busy waits out its
// retry_after until busyWaitMs, AttachInfo.limits pace invokes in order,
// a reconnect resends an invoke without running it twice, close() fails
// what is pending, and remote events wait for the attach stream.
//
// Helpers stay in this file; it uses only public exports and src/testing.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { afterEach, expect, test } from "bun:test"

import { CallSchema, EventSchema, ReplySchema } from "../src/gen/pb/h7/svc/common_pb"
import { BusySchema } from "../src/gen/pb/h7/svc/gateway_pb"
import {
  Address,
  BUSY_WAIT_MS,
  type Conn,
  type DialFn,
  type Envelope,
  envelope,
  H7Client,
  H7Error,
  idHex,
  MsgIdGen,
  newSeed,
  Rpc,
  type RpcOptions,
  signerFromSeed,
} from "../src/index"
import { FakeGateway, type TestPeer } from "../src/testing"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const GW = NODE.child("gateway", "main")
// Plan 12 Task 8: reliable remote events waiting for the attach stream.
const ATTACH_QUEUE = 256
const gen = new MsgIdGen()

const ok = (b: Uint8Array) => toBinary(ReplySchema, create(ReplySchema, { result: { case: "ok", value: b } }))
const busy = (ms?: bigint) =>
  toBinary(
    ReplySchema,
    create(ReplySchema, {
      result: {
        case: "error",
        value: { code: "h7/busy", message: "rate limited", next: "", cause: "", details: ms === undefined ? new Uint8Array() : toBinary(BusySchema, create(BusySchema, { retryAfterMs: ms })) },
      },
    }),
  )

const until = async (what: string, f: () => boolean, ms = 3000) => {
  const end = Date.now() + ms
  while (!f()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(2)
  }
}

/** An Rpc whose sends are recorded with their time; `answer` is called for every call it sends. */
function rig(over: Partial<RpcOptions> = {}, answer?: (call: Envelope, n: number) => Uint8Array | undefined) {
  const sent: { env: Envelope; at: number }[] = []
  let rpc!: Rpc
  const reply = (to: Envelope, payload: Uint8Array, kind: Envelope["kind"] = "reply") => rpc.deliver(envelope(kind, to.to, ME, payload, gen, { cause: to.id }))
  rpc = new Rpc({
    send: (env) => {
      sent.push({ env, at: performance.now() })
      if (env.kind !== "call" || !answer) return
      const n = sent.filter((s) => s.env.kind === "call").length
      const body = answer(env, n)
      if (body) queueMicrotask(() => reply(env, body))
    },
    local: ME,
    node: NODE,
    gen,
    ...over,
  })
  const waits: number[] = []
  rpc.waiting.connect((n) => waits.push(n))
  const calls = () => sent.filter((s) => s.env.kind === "call")
  const argOf = (e: Envelope) => fromBinary(CallSchema, e.payload).args[0]
  return { rpc, sent, reply, waits, calls, argOf }
}

async function rejection(p: Promise<unknown>): Promise<H7Error> {
  try {
    await p
  } catch (e) {
    expect(e).toBeInstanceOf(H7Error)
    return e as H7Error
  }
  throw new Error("resolved, expected a rejection")
}

// ---- h7/busy: wait, resend, give up after busyWaitMs

test("the busy wait defaults to two minutes", () => {
  expect(BUSY_WAIT_MS).toBe(120_000)
})

test("an invoke answered h7/busy keeps retrying with retry_after and fails with h7/busy after busyWaitMs", async () => {
  const WAIT = 300
  const RETRY = 25
  const { rpc, waits, calls } = rig({ busyWaitMs: WAIT }, () => busy(BigInt(RETRY)))
  const t0 = performance.now()
  const e = await rejection(rpc.invoke("thread", "slow", Uint8Array.of(7)))
  const elapsed = performance.now() - t0
  expect(e.code).toBe("h7/busy")
  expect(e.retryAfterMs).toBe(RETRY)
  // Within 50% of busyWaitMs either way.
  expect(elapsed).toBeGreaterThanOrEqual(WAIT * 0.5)
  expect(elapsed).toBeLessThanOrEqual(WAIT * 1.5)
  const sends = calls()
  // Roughly WAIT / RETRY tries, every one a fresh id with the same target and args.
  expect(sends.length).toBeGreaterThanOrEqual(Math.floor((WAIT / RETRY) * 0.5))
  expect(sends.length).toBeLessThanOrEqual(Math.ceil(WAIT / RETRY) + 2)
  expect(new Set(sends.map((s) => idHex(s.env.id))).size).toBe(sends.length)
  for (const s of sends) {
    const body = fromBinary(CallSchema, s.env.payload)
    expect(body.target).toEqual({ case: "remote", value: "thread.slow" })
    expect(body.args).toEqual(Uint8Array.of(7))
    expect(s.env.to.toString()).toBe(GW.toString())
  }
  // Each resend waits out the retry_after (a little timer slack allowed).
  for (let i = 1; i < sends.length; i++) expect(sends[i]!.at - sends[i - 1]!.at).toBeGreaterThanOrEqual(RETRY - 3)
  // The waiting count goes up while it waits and is back to 0 at the end.
  expect(waits.length).toBeGreaterThan(0)
  expect(Math.max(...waits)).toBe(1)
  expect(Math.min(...waits)).toBe(0)
  expect(waits.at(-1)).toBe(0)
})

test("a busy answer with no Busy detail waits the 50 ms default", async () => {
  const { rpc, calls } = rig({}, (_, n) => (n === 1 ? busy() : ok(Uint8Array.of(1))))
  expect(await rpc.invoke("thread", "slow", new Uint8Array())).toEqual(Uint8Array.of(1))
  const [a, b] = calls()
  expect(b!.at - a!.at).toBeGreaterThanOrEqual(45)
})

test("a retry_after past the remaining busyWaitMs fails at once instead of sleeping past it", async () => {
  const { rpc, calls, waits } = rig({ busyWaitMs: 200 }, () => busy(5_000n))
  const t0 = performance.now()
  const e = await rejection(rpc.invoke("thread", "slow", new Uint8Array()))
  expect(performance.now() - t0).toBeLessThan(100)
  expect(e.code).toBe("h7/busy")
  expect(e.retryAfterMs).toBe(5_000)
  expect(calls().length).toBe(1)
  expect(waits.at(-1) ?? 0).toBe(0)
})

test("several busy invokes count up together in waiting and back to 0, and all resolve", async () => {
  const tries = new Map<number, number>()
  const { rpc, waits, argOf } = rig({}, (call) => {
    const a = argOf(call)!
    const n = (tries.get(a) ?? 0) + 1
    tries.set(a, n)
    return n === 1 ? busy(40n) : ok(Uint8Array.of(a))
  })
  const got = await Promise.all([1, 2, 3].map((a) => rpc.invoke("thread", "slow", Uint8Array.of(a))))
  expect(got).toEqual([Uint8Array.of(1), Uint8Array.of(2), Uint8Array.of(3)])
  expect(Math.max(...waits)).toBe(3)
  expect(waits.at(-1)).toBe(0)
  expect([...tries.values()]).toEqual([2, 2, 2])
})

// ---- AttachInfo.limits: wait your turn, in order, nothing dropped

test("invokes past AttachInfo.limits wait their turn in order and none are dropped", async () => {
  const { rpc, waits, calls, argOf } = rig({}, (call) => ok(Uint8Array.of(argOf(call)!)))
  rpc.setLimits([{ remote: "gateway.answer_prompt", count: 2, perSecs: 1 }])
  const t0 = performance.now()
  const all = [1, 2, 3, 4, 5, 6].map((a) => rpc.invoke("gateway", "answer_prompt", Uint8Array.of(a)))
  const got = await Promise.all(all)
  expect(got.map((b) => b[0])).toEqual([1, 2, 3, 4, 5, 6])
  const sends = calls()
  expect(sends.map((s) => argOf(s.env))).toEqual([1, 2, 3, 4, 5, 6])
  // No more than 2 in any one-second window (a little timer slack allowed).
  for (let i = 2; i < sends.length; i++) expect(sends[i]!.at - sends[i - 2]!.at).toBeGreaterThanOrEqual(1000 - 15)
  expect(performance.now() - t0).toBeGreaterThanOrEqual(2000 - 30)
  expect(Math.max(...waits)).toBe(4)
  expect(waits.at(-1)).toBe(0)
}, 10_000)

test("a newcomer does not jump ahead of an invoke already waiting for the limit", async () => {
  const { rpc, calls, argOf } = rig({}, (call) => ok(Uint8Array.of(argOf(call)!)))
  rpc.setLimits([{ remote: "gateway.answer_prompt", count: 1, perSecs: 1 }])
  const a = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(1))
  const b = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(2))
  await until("the first send", () => calls().length === 1)
  const first = calls()[0]!.at
  // Hold the event loop past the window's end, so the window has room
  // before b's timer had a chance to run, then invoke c in that same task.
  await Bun.sleep(Math.max(0, 960 - (performance.now() - first)))
  Bun.sleepSync(80)
  const c = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(3))
  await Promise.all([a, b, c])
  expect(calls().map((s) => argOf(s.env))).toEqual([1, 2, 3])
}, 10_000)

test("limits set again on a new attach keep the window: no burst past the limit", async () => {
  const { rpc, calls, argOf } = rig({}, (call) => ok(Uint8Array.of(argOf(call)!)))
  const limits = [{ remote: "gateway.answer_prompt", count: 1, perSecs: 1 }]
  rpc.setLimits(limits)
  const a = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(1))
  const b = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(2))
  await until("the first send", () => calls().length === 1)
  // H7Client hands every AttachInfo.limits to setLimits, the same ones after a reconnect.
  rpc.setLimits(limits)
  const c = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(3))
  await Bun.sleep(300)
  expect(calls().map((s) => argOf(s.env))).toEqual([1])
  await Promise.all([a, b, c])
  expect(calls().map((s) => argOf(s.env))).toEqual([1, 2, 3])
}, 10_000)

test("a remote with no limit is never held", async () => {
  const { rpc, calls, waits } = rig({}, () => ok(new Uint8Array()))
  rpc.setLimits([{ remote: "gateway.answer_prompt", count: 1, perSecs: 1 }])
  await Promise.all([1, 2, 3].map(() => rpc.invoke("gateway", "other", new Uint8Array())))
  expect(calls().length).toBe(3)
  expect(waits).toEqual([])
})

// ---- reconnects

test("an invoke in flight across rpc.reconnected() is answered once by its reply", async () => {
  const { rpc, calls, reply } = rig()
  let settled = 0
  const p = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(1)).finally(() => settled++)
  await until("the send", () => calls().length === 1)
  rpc.reconnected()
  // The link resends unacked envelopes; Rpc itself must not send it again.
  expect(calls().length).toBe(1)
  const call = calls()[0]!.env
  expect(reply(call, ok(Uint8Array.of(9)))).toBe(true)
  expect(reply(call, ok(Uint8Array.of(10)))).toBe(true)
  expect(await p).toEqual(Uint8Array.of(9))
  expect(settled).toBe(1)
})

/**
 * Wraps a dial so the client's conns are tapped: what the client sends is
 * recorded, and the node's ack of an envelope `loseAck` picks (decided as it
 * is sent, on that connection only) never reaches the client.
 */
function tapped(dial: DialFn, loseAck: (env: Envelope) => boolean) {
  const out: { conn: number; env: Envelope }[] = []
  const lost = new Set<string>()
  let conns = 0
  const wrapped: DialFn = async (endpoint, cfg) => {
    const inner: Conn = await dial(endpoint, cfg)
    const n = ++conns
    return {
      info: inner.info,
      send: (env) => {
        out.push({ conn: n, env })
        if (n === 1 && loseAck(env)) lost.add(idHex(env.id))
        return inner.send(env)
      },
      recv: async () => {
        for (;;) {
          const env = await inner.recv()
          if (env && env.kind === "ack" && n === 1 && env.cause && lost.has(idHex(env.cause))) continue
          return env
        }
      },
      close: () => inner.close(),
    }
  }
  return { dial: wrapped, out }
}

const clients: H7Client[] = []
afterEach(async () => {
  for (const c of clients.splice(0)) await c.close()
})

test("an invoke in flight across a reconnect is resent once, answered once, and its handler runs once", async () => {
  const gw = await FakeGateway.create(NODE)
  const isSlow = (e: Envelope) => e.kind === "call" && fromBinary(CallSchema, e.payload).target.value === "gateway.slow"
  // The node gets it, but its ack on the first connection never reaches the client.
  const tap = tapped(gw.dial, isSlow)
  // The node side of the remote "gateway.slow": counted, answered only after the reconnect.
  const runs: Envelope[] = []
  const inner = gw.peer.handler
  gw.peer.handler = {
    onEnvelope(env, peer: TestPeer, from) {
      if (env.kind === "call") {
        const call = fromBinary(CallSchema, env.payload)
        if (call.target.case === "remote" && call.target.value === "gateway.slow") {
          runs.push(env)
          return
        }
      }
      inner?.onEnvelope(env, peer, from)
    },
  }
  const c = await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: tap.dial, wire: { redialInitialMs: 5, redialMaxMs: 20 } })
  clients.push(c)
  let settled = 0
  const p = c.transport.invoke("gateway", "slow", Uint8Array.of(4)).finally(() => settled++)
  const sentCall = () => tap.out.filter((o) => isSlow(o.env))
  await until("the first send", () => sentCall().length === 1)
  expect(sentCall()[0]!.conn).toBe(1)
  await until("the node to run it", () => runs.length === 1)
  await gw.drop()
  await until("the resend on the new connection", () => sentCall().length === 2, 5000)
  const [first, second] = sentCall()
  expect(second!.conn).toBeGreaterThan(first!.conn)
  expect(idHex(second!.env.id)).toBe(idHex(first!.env.id))
  // The node's dedupe window drops the copy: the handler ran once.
  await Bun.sleep(50)
  expect(runs.length).toBe(1)
  expect(gw.peer.received.filter((e) => idHex(e.id) === idHex(first!.env.id)).length).toBe(1)
  // Answered on the new connection, once.
  gw.peer.reply(runs[0]!, "reply", ok(Uint8Array.of(5)))
  expect(await p).toEqual(Uint8Array.of(5))
  await Bun.sleep(20)
  expect(settled).toBe(1)
  expect(sentCall().length).toBe(2)
}, 10_000)

// ---- close

test("close() fails pending invokes with a coded H7Error: in flight, held by a limit, and waiting out busy", async () => {
  const { rpc, waits, calls, argOf } = rig({}, (call) => (argOf(call) === 3 ? busy(10_000n) : undefined))
  rpc.setLimits([{ remote: "gateway.limited", count: 1, perSecs: 30 }])
  const inFlight = rpc.invoke("gateway", "plain", Uint8Array.of(1))
  const limitedFirst = rpc.invoke("gateway", "limited", Uint8Array.of(2))
  const busyWait = rpc.invoke("gateway", "plain", Uint8Array.of(3))
  const held = rpc.invoke("gateway", "limited", Uint8Array.of(4))
  await until("three sends", () => calls().length === 3)
  await until("two waiting", () => waits.at(-1) === 2)
  const t0 = performance.now()
  rpc.close()
  const errors = await Promise.all([inFlight, limitedFirst, busyWait, held].map(rejection))
  // Promptly, not after the 30 s window or the 10 s retry_after.
  expect(performance.now() - t0).toBeLessThan(200)
  expect(errors.map((e) => e.code)).toEqual(["h7/sdk_closed", "h7/sdk_closed", "h7/sdk_closed", "h7/sdk_closed"])
  expect(waits.at(-1)).toBe(0)
  expect(calls().length).toBe(3)
}, 10_000)

test("close(error) fails pending invokes with that error, and later invokes and fires are refused", async () => {
  const { rpc } = rig()
  const p = rpc.invoke("gateway", "answer_prompt", new Uint8Array())
  rpc.close(new H7Error("h7/sdk_refused", "unpaired"))
  expect((await rejection(p)).code).toBe("h7/sdk_refused")
  expect((await rejection(rpc.invoke("gateway", "answer_prompt", new Uint8Array()))).code).toBe("h7/sdk_refused")
  expect(() => rpc.fire("gateway", "presence", new Uint8Array(), true)).toThrow(H7Error)
})

test("a reply arriving after close is ignored", async () => {
  const { rpc, calls, reply } = rig()
  const p = rpc.invoke("gateway", "answer_prompt", Uint8Array.of(1))
  await until("the send", () => calls().length === 1)
  rpc.close()
  const e = await rejection(p)
  expect(reply(calls()[0]!.env, ok(Uint8Array.of(1)))).toBe(true)
  expect(reply(calls()[0]!.env, busy(5n))).toBe(true)
  await Bun.sleep(20)
  expect(e.code).toBe("h7/sdk_closed")
  expect(calls().length).toBe(1)
})

// ---- fire before attach

test(`a reliable fire before attach is queued up to ${ATTACH_QUEUE}, refused past it, and flushed in order on setAttach`, () => {
  const { rpc, sent } = rig()
  for (let i = 0; i < ATTACH_QUEUE; i++) rpc.fire("files", "touched", Uint8Array.of(i & 0xff, i >> 8), false)
  let refused: unknown
  try {
    rpc.fire("files", "touched", Uint8Array.of(0xff, 0xff), false)
  } catch (e) {
    refused = e
  }
  // The code refuses the 257th: it throws h7/sdk_not_attached rather than dropping it quietly.
  expect(refused).toBeInstanceOf(H7Error)
  expect((refused as H7Error).code).toBe("h7/sdk_not_attached")
  expect(sent.length).toBe(0)
  const attach = rpc.open("gateway", "attach", new Uint8Array())
  rpc.setAttach(attach.id)
  const fired = sent.slice(1).map((s) => s.env)
  expect(fired.length).toBe(ATTACH_QUEUE)
  for (const [i, e] of fired.entries()) {
    expect(e.kind).toBe("stream_chunk")
    expect(e.to.toString()).toBe(GW.toString())
    expect(idHex(e.cause ?? new Uint8Array())).toBe(idHex(attach.id))
    const ev = fromBinary(EventSchema, e.payload)
    expect(ev.name).toEqual({ case: "remote", value: "files.touched" })
    expect(ev.body).toEqual(Uint8Array.of(i & 0xff, i >> 8))
  }
  // Flushed once: a second attach sends nothing old, and the queue has room again.
  rpc.setAttach(attach.id)
  expect(sent.length).toBe(1 + ATTACH_QUEUE)
  rpc.reconnected()
  for (let i = 0; i < ATTACH_QUEUE; i++) rpc.fire("files", "touched", new Uint8Array(), false)
  expect(sent.length).toBe(1 + ATTACH_QUEUE)
})

test("unreliable fires before attach keep only the latest per remote", () => {
  const { rpc, sent } = rig()
  for (let i = 1; i <= 5; i++) rpc.fire("gateway", "presence", Uint8Array.of(i), true)
  rpc.fire("thread", "cursor", Uint8Array.of(40), true)
  rpc.fire("thread", "cursor", Uint8Array.of(41), true)
  expect(sent.length).toBe(0)
  const attach = rpc.open("gateway", "attach", new Uint8Array())
  rpc.setAttach(attach.id)
  const fired = sent.slice(1).map((s) => fromBinary(EventSchema, s.env.payload))
  const byName = new Map(fired.map((f) => [f.name.value, f.body[0]]))
  expect(fired.length).toBe(2)
  expect(byName).toEqual(
    new Map<string | undefined, number | undefined>([
      ["gateway.presence", 5],
      ["thread.cursor", 41],
    ]),
  )
})

test("after a reconnect, fires wait for the new attach stream and go out on it", () => {
  const { rpc, sent } = rig()
  const first = rpc.open("gateway", "attach", new Uint8Array())
  rpc.setAttach(first.id)
  rpc.reconnected()
  rpc.fire("files", "touched", Uint8Array.of(1), false)
  rpc.fire("gateway", "presence", Uint8Array.of(2), true)
  expect(sent.length).toBe(1)
  const second = rpc.open("gateway", "attach", new Uint8Array())
  rpc.setAttach(second.id)
  const fired = sent.slice(2).map((s) => s.env)
  expect(fired.length).toBe(2)
  for (const e of fired) expect(idHex(e.cause ?? new Uint8Array())).toBe(idHex(second.id))
})
