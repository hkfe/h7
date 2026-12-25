// H7Client across reconnects (Plan 12 Decision 8, Task 9): after a drop
// the client attaches again and re-opens every live subscription. A tree
// resumes from its replica's marks, a log from its head mark, a summary
// starts fresh, the TreeSub/LogSub objects stay the same, open Rpc streams
// end with h7/sdk_reconnected, no log entry reaches batches twice, and
// several reconnects in a row converge to the server's state.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { afterEach, expect, test } from "bun:test"

import { Address } from "../src/address"
import { H7Client } from "../src/client/client"
import type { Envelope } from "../src/envelope"
import { CallSchema } from "../src/gen/pb/h7/svc/common_pb"
import { LogRequestSchema, SummaryRequestSchema, TreeRequestSchema } from "../src/gen/pb/h7/svc/gateway_pb"
import { FakeGateway } from "../src/testing/fake_gateway"
import type { Prop } from "../src/replica/value"
import { newSeed, signerFromSeed } from "../src/wire/keys"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const T1 = "h7://you/laptop/thread/1"
const T2 = "h7://you/laptop/thread/2"
const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

async function setup() {
  const gw = await FakeGateway.create(NODE)
  const c = await H7Client.connect({
    endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial,
    wire: { redialInitialMs: 5, redialMaxMs: 20 },
  })
  open.push(c)
  return { gw, c }
}

async function until(what: string, f: () => boolean, ms = 3000): Promise<void> {
  const end = Date.now() + ms
  while (!f()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(2)
  }
}

/** The gateway streams the client opened, decoded, in order. */
function opens(gw: FakeGateway, method: string): { env: Envelope; args: Uint8Array }[] {
  const out: { env: Envelope; args: Uint8Array }[] = []
  for (const env of gw.peer.received) {
    if (env.kind !== "stream_open") continue
    const call = fromBinary(CallSchema, env.payload)
    if (call.target.case === "remote" || call.target.value !== method) continue
    out.push({ env, args: call.args })
  }
  return out
}

const markKey = (m: { thread: string; seq: bigint }) => `${m.thread}#${m.seq}`

async function reconnect(gw: FakeGateway, c: H7Client, between?: () => void): Promise<void> {
  const before = gw.attaches
  const attached = c.attached.next()
  await gw.drop()
  between?.()
  await attached
  await until("the re-attach", () => gw.attaches === before + 1)
}

test("after a drop the tree re-opens with resume=true and the replica's marks, on the same TreeSub", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "title", "first", T1)
  gw.set(T2, "Thread", "title", "second", T2)
  const sub = c.tree("thread/**")
  const replica = sub.replica
  await sub.ready
  gw.set(T1, "Thread", "tokens", 3, T1)
  await until("tokens", () => sub.replica.node(T1)?.props.get("tokens") === 3)
  expect(opens(gw, "tree").length).toBe(1)
  const first = fromBinary(TreeRequestSchema, opens(gw, "tree")[0]!.args)
  expect(first.resume).toBe(false)

  const attached = c.attached.next()
  await gw.drop()
  // Nothing can change the replica while no stream is open: these are the marks it resumes from.
  const marks = sub.replica.marks().map(markKey).sort()
  expect(marks.length).toBeGreaterThan(0)
  await attached
  await until("the tree re-open", () => opens(gw, "tree").length === 2)
  const again = fromBinary(TreeRequestSchema, opens(gw, "tree")[1]!.args)
  expect(again.pattern).toBe("thread/**")
  expect(again.resume).toBe(true)
  expect(again.rules).toBe(c.info.rules)
  expect(again.marks.map(markKey).sort()).toEqual(marks)
  // The same objects, still following the server.
  expect(sub.replica).toBe(replica)
  gw.set(T2, "Thread", "tokens", 5, T2)
  await until("tokens after resume", () => sub.replica.node(T2)?.props.get("tokens") === 5)
  expect(sub.replica.node(T1)?.props.get("title")).toBe("first")
})

test("a log re-opens from its head mark on the same LogSub, and no entry reaches batches twice", async () => {
  const { gw, c } = await setup()
  gw.append(T1, "thread.text", Uint8Array.of(1))
  gw.append(T1, "thread.text", Uint8Array.of(2))
  const sub = c.log(T1)
  const seen: string[] = []
  sub.batches.connect((b) => seen.push(...b.entries.map((e) => `${e.kind}#${e.seq}`)))
  await until("two entries", () => seen.length === 2)
  expect(sub.head?.seq).toBe(2n)

  await reconnect(gw, c, () => gw.append(T1, "thread.text", Uint8Array.of(3)))
  await until("the log re-open", () => opens(gw, "log").length === 2)
  const req = fromBinary(LogRequestSchema, opens(gw, "log")[1]!.args)
  expect(req.thread).toBe(T1)
  expect(req.from?.seq).toBe(2n)
  await until("entry 3", () => seen.length === 3)
  gw.append(T1, "thread.text", Uint8Array.of(4))
  await until("entry 4", () => seen.length === 4)
  await Bun.sleep(20)
  expect(seen).toEqual(["thread.text#1", "thread.text#2", "thread.text#3", "thread.text#4"])
  expect(sub.head?.seq).toBe(4n)
  expect(sub.live).toBe(true)
})

test("a summary re-opens fresh after a drop", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "status", "running", T1)
  const sub = c.summary("thread/**", 100)
  expect((await sub.changed.next()).nodes).toBe(1n)
  const next = sub.changed.next()
  await reconnect(gw, c, () => gw.set(T2, "Thread", "status", "running", T2))
  expect((await next).nodes).toBe(2n)
  expect(sub.latest?.nodes).toBe(2n)
  const reqs = opens(gw, "summary").map((o) => fromBinary(SummaryRequestSchema, o.args))
  expect(reqs.length).toBe(2)
  expect(reqs.map((r) => r.pattern)).toEqual(["thread/**", "thread/**"])
  expect(reqs.map((r) => r.everyMs)).toEqual([100, 100])
})

test("a raw Rpc stream open at the drop ends with h7/sdk_reconnected", async () => {
  const { gw, c } = await setup()
  gw.append(T1, "thread.text", Uint8Array.of(1))
  const body = toBinary(LogRequestSchema, create(LogRequestSchema, { thread: T1 }))
  const h = c.transport.open("gateway", "log", body)
  const items: Uint8Array[] = []
  void (async () => {
    for await (const it of h.items) items.push(it)
  })()
  await until("the first item", () => items.length > 0)
  await gw.drop()
  expect((await h.ended)?.code).toBe("h7/sdk_reconnected")
  // The client re-opens only its own subscriptions, never a raw stream.
  await until("the re-attach", () => gw.attaches === 2)
  await Bun.sleep(20)
  expect(opens(gw, "log").length).toBe(1)
})

test("three reconnects in a row converge to the server's state", async () => {
  const { gw, c } = await setup()
  const want = new Map<string, Map<string, Prop>>()
  const set = (node: string, type: string, prop: string, value: Prop, thread: string) => {
    gw.set(node, type, prop, value, thread)
    const props = want.get(node) ?? new Map<string, Prop>()
    props.set(prop, value)
    want.set(node, props)
  }
  set(T1, "Thread", "title", "t1", T1)
  set(T2, "Thread", "title", "t2", T2)
  for (let i = 1; i <= 3; i++) gw.append(T1, "thread.text", Uint8Array.of(i))
  const tree = c.tree("thread/**")
  const log = c.log(T1)
  const summary = c.summary("thread/**", 50)
  const seen: bigint[] = []
  log.batches.connect((b) => seen.push(...b.entries.map((e) => e.seq)))
  await tree.ready
  let seq = 3
  for (let round = 1; round <= 3; round++) {
    // Changes while connected, then while down, then a drop.
    set(T1, "Thread", "tokens", round * 10, T1)
    gw.append(T1, "thread.text", Uint8Array.of(++seq))
    await reconnect(gw, c, () => {
      set(T2, "Thread", "tokens", round * 100, T2)
      set(`${T1}/agent/${round}`, "Agent", "status", "running", T1)
      gw.append(T1, "thread.text", Uint8Array.of(++seq))
    })
  }
  expect(gw.attaches).toBe(4)
  await until("the tree to converge", () =>
    [...want].every(([node, props]) => [...props].every(([k, v]) => tree.replica.node(node)?.props.get(k) === v)),
  )
  await until("the log to converge", () => seen.length === seq)
  await Bun.sleep(30)
  expect(seen).toEqual(Array.from({ length: seq }, (_, i) => BigInt(i + 1)))
  expect(log.head?.seq).toBe(BigInt(seq))
  // Exactly the server's nodes under the pattern, no stale or extra ones.
  expect(tree.replica.nodes().map((n) => n.address).sort()).toEqual([...want.keys()].sort())
  await until("the summary to converge", () => summary.latest?.nodes === BigInt(want.size))
  // One tree, one log and one summary stream per attach.
  expect(opens(gw, "tree").length).toBe(4)
  expect(opens(gw, "log").length).toBe(4)
  expect(opens(gw, "summary").length).toBe(4)
  expect(opens(gw, "tree").slice(1).every((o) => fromBinary(TreeRequestSchema, o.args).resume)).toBe(true)
})

test("a node removed while the client is down is gone from the replica after the resume", async () => {
  const { gw, c } = await setup()
  const agent = `${T1}/agent/7`
  gw.set(T1, "Thread", "title", "t1", T1)
  gw.set(agent, "Agent", "status", "running", T1)
  const tree = c.tree("thread/**")
  await tree.ready
  expect(tree.replica.node(agent)).toBeDefined()
  await reconnect(gw, c, () => gw.remove(agent, "Agent"))
  await until("the removal", () => tree.replica.node(agent) === undefined)
  expect(tree.replica.node(T1)?.props.get("title")).toBe("t1")
})
