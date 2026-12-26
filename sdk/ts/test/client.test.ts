import { afterEach, expect, test } from "bun:test"

import { Address } from "../src/address"
import { type ConnectOptions, H7Client } from "../src/client/client"
import { H7Error } from "../src/errors"
import type { Conn } from "../src/wire/conn"
import { newSeed, signerFromSeed } from "../src/wire/keys"
import { FakeGateway } from "../src/testing/fake_gateway"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const T1 = "h7://you/laptop/thread/1"
const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

async function setup(extra: Partial<ConnectOptions> = {}, gw?: FakeGateway) {
  gw ??= await FakeGateway.create(NODE)
  const c = await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial, wire: { redialInitialMs: 5, redialMaxMs: 20 }, ...extra })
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

const FAST = { attachRetryMs: 5, retryMaxMs: 20 }

test("connect rejects with the gateway's code when the first attach is refused, and stops dialing", async () => {
  const gw = await FakeGateway.create(NODE)
  gw.refuseAttach = ["h7/denied"]
  let err: unknown
  try {
    await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial, wire: { redialInitialMs: 5, redialMaxMs: 20 } })
  } catch (e) {
    err = e
  }
  expect((err as H7Error).code).toBe("h7/denied")
  await until("the link to close", () => gw.peer.connections === 0)
  await Bun.sleep(50)
  // No redial after the refusal.
  expect(gw.opens.attach).toBe(1)
  expect(gw.peer.connections).toBe(0)
})

test("an attach open that was never acked is not resent: the next connection attaches again", async () => {
  const gw = await FakeGateway.create(NODE)
  let last: Conn | undefined
  const dial: typeof gw.dial = async (e, cfg) => {
    last = await gw.dial(e, cfg)
    return last
  }
  const { c } = await setup({ dial, timing: FAST }, gw)
  let cut = false
  c["dialer"].connected.connect(() => {
    // Runs after the client queued its attach open, before the link writes it: the open is never acked.
    if (!cut) return
    cut = false
    void last?.close()
  })
  const gone: string[] = []
  c.gone.connect((e) => gone.push(e.code))
  cut = true
  await gw.drop()
  await until("the third connection to attach", () => gw.attaches === 2)
  await Bun.sleep(30)
  expect(gw.opens.attach).toBe(2)
  expect(gone).toEqual([])
  const sub = c.tree("thread/**")
  await sub.ready
})

test("a refused re-attach fires failures and attaches again; it does not end the client", async () => {
  const { gw, c } = await setup({ timing: FAST })
  const failures: string[] = []
  c.failures.connect((f) => failures.push(f.code))
  gw.refuseAttach = ["h7/busy"]
  await gw.drop()
  await until("the retried attach", () => gw.attaches === 2)
  expect(failures).toEqual(["h7/busy"])
  expect(c.status.size).toBeGreaterThan(0)
  const sub = c.tree("thread/**")
  await sub.ready
})

test("a fatal re-attach refusal closes the client and fires gone", async () => {
  const { gw, c } = await setup({ timing: FAST })
  const gone = c.gone.next()
  gw.refuseAttach = ["h7/denied"]
  await gw.drop()
  expect((await gone).code).toBe("h7/denied")
  expect(() => c.tree("thread/**")).not.toThrow()
  await until("the link to close", () => gw.peer.connections === 0)
})

test("the gateway ending the attach while the link stays up: the client attaches again", async () => {
  const { gw, c } = await setup({ timing: FAST })
  const attached = c.attached.next()
  gw.endAttach()
  await attached
  expect(gw.attaches).toBe(2)
})

test("a tree opened between the connection and its AttachInfo opens one stream, after the attach", async () => {
  const { gw, c } = await setup()
  gw.holdAttach = true
  await gw.drop()
  await until("the held attach", () => gw.opens.attach === 2)
  const sub = c.tree("thread/**")
  await Bun.sleep(20)
  expect(gw.opens.tree).toBe(0)
  gw.releaseAttach()
  await sub.ready
  await Bun.sleep(20)
  expect(gw.opens.tree).toBe(1)
})

test("a refused tree subscription rejects ready with the code and fires failed", async () => {
  const { gw, c } = await setup()
  gw.refuseTrees.set("secret/**", "h7/gateway_not_granted")
  const sub = c.tree("secret/**")
  const failed = sub.failed.next()
  let err: unknown
  try {
    await sub.ready
  } catch (e) {
    err = e
  }
  expect((err as H7Error).code).toBe("h7/gateway_not_granted")
  expect((await failed).code).toBe("h7/gateway_not_granted")
})

test("a log is not live from the drop until its reopened stream says so", async () => {
  const { gw, c } = await setup()
  gw.append(T1, "thread.text", Uint8Array.of(1))
  const sub = c.log(T1)
  await until("live", () => sub.live)
  gw.holdLogs = true
  await gw.drop()
  await until("the reopened log", () => gw.opens.log === 2)
  expect(sub.live).toBe(false)
  gw.append(T1, "thread.text", Uint8Array.of(2))
  await until("live again", () => sub.live)
  expect(sub.head?.seq).toBe(2n)
})

test("a failed grant renewal fires failures and is tried again until it works", async () => {
  const gw = await FakeGateway.create(NODE)
  gw.grantTtlMs = 400
  gw.failGrants = 1
  const { c } = await setup({ timing: { renewBeforeMs: 300, renewMinMs: 10, renewRetryMs: 20, retryMaxMs: 50 } }, gw)
  const failures: string[] = []
  c.failures.connect((f) => failures.push(f.code))
  await until("a renewed grant", () => c.grant[0] === 9)
  expect(failures).toEqual(["h7/internal"])
  expect(gw.grants).toBeGreaterThanOrEqual(2)
})

test("a node removed with no thread while the client was away is gone after the resume", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "title", "first", T1)
  gw.set(`${T1}/agent/7`, "Agent", "status", "running", T1)
  const sub = c.tree("thread/**")
  await sub.ready
  gw.holdAttach = true
  await gw.drop()
  gw.remove(`${T1}/agent/7`, "Agent")
  gw.releaseAttach()
  await until("the removal", () => sub.replica.node(`${T1}/agent/7`) === undefined)
  expect(sub.replica.node(T1)?.props.get("title")).toBe("first")
})

test("a grant that lives longer than setTimeout allows is not renewed in a loop", async () => {
  const gw = await FakeGateway.create(NODE)
  gw.grantTtlMs = 30 * 24 * 3_600_000
  await setup({}, gw)
  await Bun.sleep(50)
  expect(gw.grants).toBe(0)
})
