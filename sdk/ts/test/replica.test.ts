import { create, type MessageInitShape } from "@bufbuild/protobuf"
import { afterEach, expect, test } from "bun:test"

import { MarkSchema, TreeBatchSchema } from "../src/gen/pb/h7/svc/gateway_pb"
import { ValueSchema } from "../src/gen/pb/h7/svc/tree_pb"
import { markFromPb, markToPb, Replica } from "../src/replica/replica"
import { generatedNodeTypes } from "../src/replica/types"
import { fromPbValue, type Prop, toPbValue } from "../src/replica/value"
import { Signal } from "../src/signal"

const types = generatedNodeTypes()
const T1 = "h7://you/laptop/thread/1"
const T9 = "h7://you/laptop/thread/9"
const A7 = `${T1}/agent/7`
const C1 = "h7://you/laptop/client/tui-1"
const HASH = new Uint8Array(32)
const n = (type: string, prop: string) => types.propNumber(type, prop)!

const report = Signal.onError
afterEach(() => {
  Signal.onError = report
})

function set(node: string, type: string, prop: string, value: Prop | undefined, src?: string) {
  return { set: { node, nodeType: type, prop: n(type, prop), ...(value === undefined ? {} : { value: toPbValue(value) }), ...(src ? { srcThread: src } : {}), srcSeq: 1n } }
}

function gone(node: string, type: string) {
  return { removed: { node, nodeType: type } }
}

function batch(init: MessageInitShape<typeof TreeBatchSchema>) {
  return create(TreeBatchSchema, init)
}

/** A replica holding a thread T1 (sourced from T1), its agent A7 and an ephemeral presence C1. */
function seeded(): Replica {
  const r = new Replica(types)
  r.apply(batch({
    full: true,
    deltas: [set(T1, "Thread", "title", "first", T1), set(T1, "Thread", "tokens", 5, T1), set(A7, "Agent", "status", "running", T1), set(C1, "Presence", "typing", true)],
    marks: [{ thread: T1, seq: 3n, hash: HASH }],
    live: true,
  }))
  return r
}

const addresses = (nodes: { address: string }[]) => nodes.map((x) => x.address).sort()

// Node types

test("a node type is found by its name", () => {
  expect(types.byName("Thread")?.path).toBe("thread/{id}")
})

test("a node type is found by the last kind in an address", () => {
  for (const [address, name] of [
    [A7, "Agent"],
    [`${A7}/agent/3`, "Agent"],
    [C1, "Presence"],
    [T1, "Thread"],
  ]) {
    expect(types.forAddress(address!)?.name).toBe(name)
  }
})

test("a property number maps back to its name", () => {
  expect(types.propName("Thread", n("Thread", "phases_done"))).toBe("phases_done")
})

test("an unknown property number is named by its number", () => {
  expect(types.propName("Thread", 99)).toBe("#99")
})

test("a property name the type does not have has no number", () => {
  expect(types.propNumber("Thread", "session_id")).toBeUndefined()
})

// Values

test("values convert to the wire and back unchanged", () => {
  const cases: Prop[] = [
    { a: [1, "x", true, null], big: 2n ** 60n, raw: Uint8Array.of(1), f: 1.5 },
    -3,
    2n ** 60n,
    "text",
    null,
  ]
  for (const v of cases) expect(fromPbValue(toPbValue(v))).toEqual(v)
})

test("negative zero stays negative zero", () => {
  expect(Object.is(fromPbValue(toPbValue(-0)), -0)).toBe(true)
})

test("a missing value reads as null", () => {
  expect(fromPbValue(undefined)).toBeNull()
})

test("wire-only value kinds read as plain values; integers past 2^53 stay bigint", () => {
  const cases: [MessageInitShape<typeof ValueSchema>, Prop][] = [
    [{ addr: A7 }, A7],
    [{ time: 1_700_000_000_000n }, 1_700_000_000_000],
    [{ time: 2n ** 63n }, 2n ** 63n],
    [{ uint: 7n }, 7],
  ]
  for (const [pb, want] of cases) expect(fromPbValue(create(ValueSchema, pb))).toBe(want)
})

test("a mark converts to the wire and back unchanged", () => {
  const m = { thread: T1, seq: 9n, hash: Uint8Array.of(1, 2) }
  expect(markFromPb(create(MarkSchema, markToPb(m)))).toEqual(m)
})

// Replica

test("a live batch makes the replica live and holds its nodes by type", () => {
  const r = seeded()
  expect(r.live).toBe(true)
  expect(r.hasData).toBe(true)
  expect(r.node(T1)?.type).toBe("Thread")
  expect(r.node(T1)?.props).toEqual(new Map<string, Prop>([["title", "first"], ["tokens", 5]]))
  expect(addresses(r.ofType("Agent"))).toEqual([A7])
})

test("an empty replica is not live and has no data", () => {
  const r = new Replica(types)
  expect(r.live).toBe(false)
  expect(r.hasData).toBe(false)
})

test("changed reports every node a batch sets", () => {
  const r = new Replica(types)
  const seen: string[][] = []
  r.changed.connect((c) => seen.push([...c.changed].sort()))
  r.apply(batch({ deltas: [set(T1, "Thread", "title", "t", T1), set(A7, "Agent", "status", "running", T1), set(C1, "Presence", "typing", true)] }))
  expect(seen).toEqual([[A7, C1, T1].sort()])
})

test("children are the nodes one level below an address", () => {
  expect(addresses(seeded().children(T1))).toEqual([A7])
})

test("a mark replaces the earlier mark of the same thread", () => {
  const r = seeded()
  r.apply(batch({ marks: [{ thread: T1, seq: 4n, hash: HASH }] }))
  expect(r.marks()).toEqual([{ thread: T1, seq: 4n, hash: HASH }])
})

test("clearing the last property removes the node", () => {
  const r = seeded()
  const c = r.apply(batch({ deltas: [set(A7, "Agent", "status", undefined, T1)] }))
  expect([...c.removed]).toEqual([A7])
  expect(r.node(A7)).toBeUndefined()
})

test("a removed delta drops the node", () => {
  const r = seeded()
  const c = r.apply(batch({ deltas: [gone(T1, "Thread")] }))
  expect([...c.removed]).toEqual([T1])
  expect(r.node(T1)).toBeUndefined()
})

test("reset_ephemeral drops nodes that have only unsourced properties", () => {
  const r = seeded()
  const c = r.apply(batch({ resetEphemeral: true }))
  expect([...c.removed]).toEqual([C1])
  expect(addresses(r.nodes())).toEqual([A7, T1].sort())
})

test("a thread reset drops the properties and the mark sourced from that thread", () => {
  const r = seeded()
  const c = r.apply(batch({ resets: [T1] }))
  expect([...c.removed].sort()).toEqual([A7, T1].sort())
  expect(addresses(r.nodes())).toEqual([C1])
  expect(r.marks()).toEqual([])
})

test("a full batch removes every node it does not send again", () => {
  const r = seeded()
  const c = r.apply(batch({ full: true, deltas: [set(A7, "Agent", "name", "explorer", T1)] }))
  expect(c.full).toBe(true)
  expect([...c.removed].sort()).toEqual([C1, T1].sort())
  expect(addresses(r.nodes())).toEqual([A7])
  expect(r.marks()).toEqual([])
})

test("a reset that leaves a node with other properties reports the node as changed", () => {
  const r = new Replica(types)
  r.apply(batch({ deltas: [set(T1, "Thread", "title", "t", T1), set(T1, "Thread", "tokens", 1)] }))
  const reset = r.apply(batch({ resets: [T1] }))
  expect([...reset.changed]).toEqual([T1])
  expect(reset.removed.size).toBe(0)
  expect([...(r.node(T1)?.props.keys() ?? [])]).toEqual(["tokens"])
})

test("reset_ephemeral that leaves a node with sourced properties reports the node as changed", () => {
  const r = new Replica(types)
  r.apply(batch({ deltas: [set(C1, "Presence", "name", "tui", T9), set(C1, "Presence", "typing", true)] }))
  const eph = r.apply(batch({ resetEphemeral: true }))
  expect([...eph.changed]).toEqual([C1])
  expect([...(r.node(C1)?.props.keys() ?? [])]).toEqual(["name"])
})

test("an unknown property number keeps its number as its name", () => {
  const r = new Replica(types)
  r.apply(batch({ deltas: [{ set: { node: T1, nodeType: "Thread", prop: 99, value: toPbValue("odd"), srcSeq: 1n } }] }))
  expect(r.node(T1)?.props.get("#99")).toBe("odd")
})

test("onNode hears changes and removal of its node until stopped", () => {
  const r = new Replica(types)
  const got: (Prop | undefined)[] = []
  const stop = r.onNode(T1, (node) => got.push(node?.props.get("title")))
  r.apply(batch({ deltas: [set(T1, "Thread", "title", "a", T1)] }))
  r.apply(batch({ deltas: [set(A7, "Agent", "status", "running", T1)] }))
  r.apply(batch({ deltas: [gone(T1, "Thread")] }))
  stop()
  r.apply(batch({ deltas: [set(T1, "Thread", "title", "late", T1)] }))
  expect(got).toEqual(["a", undefined])
})

test("a throwing watcher is reported and does not stop other watchers or the changed signal", () => {
  const errors: unknown[] = []
  Signal.onError = (e) => errors.push(e)
  const r = new Replica(types)
  const got: string[] = []
  r.onNode(T1, () => {
    throw new Error("boom")
  })
  r.onNode(T1, (node) => got.push(String(node?.props.get("title"))))
  let fired = 0
  r.changed.connect(() => fired++)
  r.apply(batch({ deltas: [set(T1, "Thread", "title", "hi", T1)] }))
  expect(got).toEqual(["hi"])
  expect(fired).toBe(1)
  expect(errors.length).toBe(1)
})

test("a node first seen and cleared in one batch is neither changed nor removed", () => {
  const r = new Replica(types)
  const got: unknown[] = []
  r.onNode(T1, (node) => got.push(node))
  const c = r.apply(batch({ deltas: [set(T1, "Thread", "title", "t", T1), set(T1, "Thread", "title", undefined, T1)] }))
  expect(c.removed.size).toBe(0)
  expect(c.changed.size).toBe(0)
  expect(got).toEqual([])
})

test("a held node dropped and recreated in one batch is changed, not removed", () => {
  const r = new Replica(types)
  r.apply(batch({ deltas: [set(T1, "Thread", "title", "a", T1)] }))
  const again = r.apply(batch({ deltas: [gone(T1, "Thread"), set(T1, "Thread", "title", "b", T1)] }))
  expect([...again.changed]).toEqual([T1])
  expect(again.removed.size).toBe(0)
  expect(r.node(T1)?.props.get("title")).toBe("b")
})

test("a set with another node type recreates the node under that type", () => {
  const r = new Replica(types)
  r.apply(batch({ deltas: [set(A7, "Agent", "status", "running", T1)] }))
  r.apply(batch({ deltas: [set(A7, "Thread", "title", "odd", T1)] }))
  expect(r.node(A7)?.type).toBe("Thread")
  expect([...(r.node(A7)?.props.keys() ?? [])]).toEqual(["title"])
})

test("apply from inside a watcher delivers batches in order", () => {
  const r = new Replica(types)
  const seen: (string | undefined)[] = []
  const batches: number[] = []
  r.changed.connect((c) => batches.push(c.changed.size + c.removed.size))
  let nested = false
  r.onNode(T1, (node) => {
    if (node && !nested) {
      nested = true
      r.apply(batch({ deltas: [gone(T1, "Thread")] }))
    }
  })
  r.onNode(T1, (node) => seen.push(node ? "present" : "gone"))
  r.apply(batch({ deltas: [set(T1, "Thread", "title", "t", T1)] }))
  expect(seen).toEqual(["present", "gone"])
  expect(batches).toEqual([1, 1])
  expect(r.node(T1)).toBeUndefined()
})
