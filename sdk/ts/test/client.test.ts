import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { afterEach, expect, test } from "bun:test"

import { Address } from "../src/address"
import { H7Client } from "../src/client/client"
import { H7Error } from "../src/errors"
import { newSeed, signerFromSeed } from "../src/wire/keys"
import { FakeGateway } from "../src/testing/fake_gateway"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const T1 = "h7://you/laptop/thread/1"
const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

async function setup() {
  const gw = await FakeGateway.create(NODE)
  const c = await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial, wire: { redialInitialMs: 5, redialMaxMs: 20 } })
  open.push(c)
  return { gw, c }
}

const until = async (what: string, f: () => boolean) => {
  for (let i = 0; i < 200; i++) {
    if (f()) return
    await Bun.sleep(5)
  }
  throw new Error(`timed out waiting for ${what}`)
}

test("connect attaches and keeps the AttachInfo and the grant", async () => {
  const { gw, c } = await setup()
  expect(c.info.client).toBe(ME.toString())
  expect(c.grant.length).toBeGreaterThan(0)
  expect(c.info.serverVersion).toBe("0.6.0-fake")
  expect(gw.attaches).toBe(1)
})

test("AttachInfo.limits pace the client's own invokes, which count as waiting", async () => {
  const gw = await FakeGateway.create(NODE)
  gw.limits = [{ remote: "gateway.answer_prompt", count: 1, perSecs: 1 }]
  const c = await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial })
  open.push(c)
  expect(c.info.limits.map((l) => l.remote)).toEqual(["gateway.answer_prompt"])
  const counts: number[] = []
  c.waiting.connect((n) => counts.push(n))
  gw.set(`${T1}/prompt/1`, "Prompt", "status", "open", T1)
  gw.set(`${T1}/prompt/2`, "Prompt", "status", "open", T1)
  const first = c.answerPrompt(`${T1}/prompt/1`, "yes")
  const second = c.answerPrompt(`${T1}/prompt/2`, "yes")
  await first
  await until("the second answer to wait", () => counts.includes(1))
  await second
  expect(counts).toEqual([1, 0])
  expect(gw.answers.length).toBe(2)
})

test("a tree subscription fills its replica and follows live changes", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "title", "first", T1)
  const sub = c.tree("thread/**")
  await sub.ready
  expect(sub.replica.node(T1)?.props.get("title")).toBe("first")
  const changed = sub.replica.changed.next()
  gw.set(`${T1}/agent/7`, "Agent", "status", "running", T1)
  expect((await changed).changed.has(`${T1}/agent/7`)).toBe(true)
  gw.remove(`${T1}/agent/7`, "Agent")
  await until("the removal", () => sub.replica.node(`${T1}/agent/7`) === undefined)
})

test("after a drop the client attaches again and resumes from its marks", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "title", "first", T1)
  const sub = c.tree("thread/**")
  await sub.ready
  const fulls: boolean[] = []
  sub.replica.changed.connect((ch) => fulls.push(ch.full))
  await gw.drop()
  gw.set(T1, "Thread", "tokens", 9, T1)
  await until("the resume", () => sub.replica.node(T1)?.props.get("tokens") === 9)
  expect(gw.attaches).toBe(2)
  expect(fulls).toEqual([false])
  expect(sub.replica.node(T1)?.props.get("title")).toBe("first")
})

test("a log subscription streams entries, and reopens from its head after a drop", async () => {
  const { gw, c } = await setup()
  gw.append(T1, "thread.text", Uint8Array.of(1))
  const sub = c.log(T1)
  const kinds: string[] = []
  sub.batches.connect((b) => kinds.push(...b.entries.map((e) => `${e.kind}#${e.seq}`)))
  await until("entry 1", () => kinds.length === 1)
  await gw.drop()
  gw.append(T1, "thread.text", Uint8Array.of(2))
  await until("entry 2", () => kinds.length === 2)
  expect(kinds).toEqual(["thread.text#1", "thread.text#2"])
  expect(sub.head?.seq).toBe(2n)
})

test("a summary subscription reports counts", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "status", "running", T1)
  const sub = c.summary("thread/**")
  const first = await sub.changed.next()
  expect(first.nodes).toBe(1n)
  expect(sub.latest?.nodes).toBe(1n)
})

test("prompts are first-wins; presence reaches the gateway", async () => {
  const { gw, c } = await setup()
  const p = `${T1}/prompt/1`
  gw.set(p, "Prompt", "question", "ok?", T1)
  expect(await c.answerPrompt(p, "yes")).toBe(true)
  expect(await c.answerPrompt(p, "no")).toBe(false)
  expect(gw.answers.map((a) => a.answer)).toEqual(["yes"])
  c.presence({ focus: T1, typing: true })
  await until("presence", () => gw.presences.length > 0)
  expect(gw.presences.at(-1)).toEqual({ from: ME.toString(), focus: T1, typing: true })
})

test("other services: calls through the transport, and server-to-client remotes", async () => {
  const { gw, c } = await setup()
  gw.handle("files", "read", (args) => Uint8Array.of(args[0]! + 1))
  expect(await c.transport.call("files", "read", Uint8Array.of(4))).toEqual(Uint8Array.of(5))
  try {
    await c.transport.call("files", "write", new Uint8Array())
    throw new Error("resolved")
  } catch (e) {
    expect((e as H7Error).code).toBe("h7/gateway_no_handler")
  }
  const heard = new Promise<Uint8Array>((resolve) => c.transport.listen("thread", "delta", resolve))
  gw.remote("thread", "delta", Uint8Array.of(8))
  expect(await heard).toEqual(Uint8Array.of(8))
  const failure = c.failures.next()
  gw.failure("h7/busy", "slow down")
  expect((await failure).code).toBe("h7/busy")
})
