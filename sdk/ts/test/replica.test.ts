import { create } from "@bufbuild/protobuf"
import { afterEach, expect, test } from "bun:test"

import { MarkSchema, TreeBatchSchema } from "../src/gen/pb/h7/svc/gateway_pb"
import { ValueSchema } from "../src/gen/pb/h7/svc/tree_pb"
import { markFromPb, markToPb, Replica } from "../src/replica/replica"
import { generatedNodeTypes } from "../src/replica/types"
import { fromPbValue, type Prop, toPbValue } from "../src/replica/value"
import { Signal } from "../src/signal"

const types = generatedNodeTypes()
const T1 = "h7://you/laptop/thread/1"
const A7 = `${T1}/agent/7`
const C1 = "h7://you/laptop/client/tui-1"
const n = (type: string, prop: string) => types.propNumber(type, prop)!

const report = Signal.onError
afterEach(() => {
  Signal.onError = report
})

function set(node: string, type: string, prop: string, value: Prop | undefined, src?: string) {
  return { set: { node, nodeType: type, prop: n(type, prop), ...(value === undefined ? {} : { value: toPbValue(value) }), ...(src ? { srcThread: src } : {}), srcSeq: 1n } }
}

test("node types come from the generated schema, by name and by address", () => {
  expect(types.byName("Thread")?.path).toBe("thread/{id}")
  expect(types.forAddress(A7)?.name).toBe("Agent")
  expect(types.forAddress(`${A7}/agent/3`)?.name).toBe("Agent")
  expect(types.forAddress(C1)?.name).toBe("Presence")
  expect(types.propName("Thread", n("Thread", "phases_done"))).toBe("phases_done")
  expect(types.propName("Thread", 99)).toBe("#99")
  expect(types.propNumber("Thread", "session_id")).toBeUndefined()
})

test("values convert both ways; big integers stay bigint", () => {
  const v: Prop = { a: [1, "x", true, null], big: 2n ** 60n, raw: Uint8Array.of(1), f: 1.5 }
  expect(fromPbValue(toPbValue(v))).toEqual(v)
  expect(fromPbValue(undefined)).toBeNull()
  expect(fromPbValue(toPbValue(-3))).toBe(-3)
  expect(fromPbValue(create(ValueSchema, { addr: A7 }))).toBe(A7)
  expect(fromPbValue(create(ValueSchema, { time: 1_700_000_000_000n }))).toBe(1_700_000_000_000)
  expect(fromPbValue(create(ValueSchema, { time: 2n ** 63n }))).toBe(2n ** 63n)
  expect(fromPbValue(create(ValueSchema, { uint: 7n }))).toBe(7)
  expect(Object.is(fromPbValue(toPbValue(-0)), -0)).toBe(true)
  const m = { thread: T1, seq: 9n, hash: Uint8Array.of(1, 2) }
  expect(markFromPb(create(MarkSchema, markToPb(m)))).toEqual(m)
})

test("a batch applies in order: full, reset_ephemeral, resets, deltas; marks replace per thread", () => {
  const r = new Replica(types)
  const seen: string[][] = []
  r.changed.connect((c) => seen.push([...c.changed].sort()))
  r.apply(create(TreeBatchSchema, {
    full: true,
    deltas: [set(T1, "Thread", "title", "first", T1), set(T1, "Thread", "tokens", 5, T1), set(A7, "Agent", "status", "running", T1), set(C1, "Presence", "typing", true)],
    marks: [{ thread: T1, seq: 3n, hash: new Uint8Array(32) }],
    live: true,
  }))
  expect(r.live).toBe(true)
  expect(r.hasData).toBe(true)
  expect(r.node(T1)?.props.get("title")).toBe("first")
  expect(r.node(T1)?.props.get("tokens")).toBe(5)
  expect(r.node(T1)?.type).toBe("Thread")
  expect(r.children(T1).map((x) => x.address)).toEqual([A7])
  expect(r.ofType("Agent").length).toBe(1)
  expect(r.marks()).toEqual([{ thread: T1, seq: 3n, hash: new Uint8Array(32) }])
  expect(seen).toEqual([[A7, C1, T1].sort()])

  const c = r.apply(create(TreeBatchSchema, { deltas: [set(A7, "Agent", "status", undefined, T1)], marks: [{ thread: T1, seq: 4n, hash: new Uint8Array(32) }] }))
  expect(c.removed.has(A7)).toBe(true)
  expect(r.node(A7)).toBeUndefined()
  expect(r.marks()[0]?.seq).toBe(4n)

  r.apply(create(TreeBatchSchema, { resetEphemeral: true }))
  expect(r.node(C1)).toBeUndefined()
  r.apply(create(TreeBatchSchema, { resets: [T1] }))
  expect(r.node(T1)).toBeUndefined()

  r.apply(create(TreeBatchSchema, { deltas: [set(T1, "Thread", "title", "again", T1)] }))
  r.apply(create(TreeBatchSchema, { deltas: [{ removed: { node: T1, nodeType: "Thread" } }] }))
  expect(r.node(T1)).toBeUndefined()

  r.apply(create(TreeBatchSchema, { deltas: [set(T1, "Thread", "title", "x", T1)] }))
  const full = r.apply(create(TreeBatchSchema, { full: true, deltas: [set(A7, "Agent", "name", "explorer", T1)] }))
  expect(full.full).toBe(true)
  expect(full.removed.has(T1)).toBe(true)
  expect(r.nodes().map((x) => x.address)).toEqual([A7])
})

test("an unknown property number keeps its number as its name, and onNode follows one node", () => {
  const r = new Replica(types)
  const got: (string | undefined)[] = []
  const stop = r.onNode(T1, (node) => got.push(node?.props.get("#99") as string | undefined))
  r.apply(create(TreeBatchSchema, { deltas: [{ set: { node: T1, nodeType: "Thread", prop: 99, value: toPbValue("odd"), srcSeq: 1n } }] }))
  r.apply(create(TreeBatchSchema, { deltas: [{ removed: { node: T1, nodeType: "Thread" } }] }))
  stop()
  r.apply(create(TreeBatchSchema, { deltas: [{ set: { node: T1, nodeType: "Thread", prop: 99, value: toPbValue("late"), srcSeq: 1n } }] }))
  expect(got).toEqual(["odd", undefined])
})

test("a reset that leaves a node with other properties reports the node as changed", () => {
  const r = new Replica(types)
  r.apply(create(TreeBatchSchema, { deltas: [set(C1, "Presence", "name", "tui", "h7://you/laptop/thread/9"), set(C1, "Presence", "typing", true)] }))
  r.apply(create(TreeBatchSchema, { deltas: [set(T1, "Thread", "title", "t", T1), set(T1, "Thread", "tokens", 1)] }))

  const reset = r.apply(create(TreeBatchSchema, { resets: [T1] }))
  expect([...reset.changed]).toEqual([T1])
  expect(reset.removed.size).toBe(0)
  expect([...(r.node(T1)?.props.keys() ?? [])]).toEqual(["tokens"])

  const eph = r.apply(create(TreeBatchSchema, { resetEphemeral: true }))
  expect(eph.changed.has(C1)).toBe(true)
  expect(eph.removed.has(T1)).toBe(true)
  expect([...(r.node(C1)?.props.keys() ?? [])]).toEqual(["name"])
})

test("a throwing watcher is reported and does not stop other watchers or the changed signal", () => {
  const errors: unknown[] = []
  Signal.onError = (e) => errors.push(e)
  const r = new Replica(types)
  const got: string[] = []
  r.onNode(T1, () => {
    throw new Error("boom")
  })
  const stop = r.onNode(T1, (node) => got.push(String(node?.props.get("title"))))
  let fired = 0
  r.changed.connect(() => fired++)
  r.apply(create(TreeBatchSchema, { deltas: [set(T1, "Thread", "title", "hi", T1)] }))
  expect(got).toEqual(["hi"])
  expect(fired).toBe(1)
  expect(errors.length).toBe(1)
  stop()
  stop()
})

test("a node first seen and cleared in one batch is neither changed nor removed", () => {
  const r = new Replica(types)
  const got: unknown[] = []
  r.onNode(T1, (node) => got.push(node))
  const c = r.apply(create(TreeBatchSchema, { deltas: [set(T1, "Thread", "title", "t", T1), set(T1, "Thread", "title", undefined, T1)] }))
  expect(c.removed.size).toBe(0)
  expect(c.changed.size).toBe(0)
  expect(got).toEqual([])

  // A held node dropped and recreated in one batch is changed, not removed.
  r.apply(create(TreeBatchSchema, { deltas: [set(T1, "Thread", "title", "a", T1)] }))
  const again = r.apply(create(TreeBatchSchema, { deltas: [{ removed: { node: T1, nodeType: "Thread" } }, set(T1, "Thread", "title", "b", T1)] }))
  expect([...again.changed]).toEqual([T1])
  expect(again.removed.size).toBe(0)
  expect(r.node(T1)?.props.get("title")).toBe("b")
})

test("a set with another node type recreates the node under that type", () => {
  const r = new Replica(types)
  r.apply(create(TreeBatchSchema, { deltas: [set(A7, "Agent", "status", "running", T1)] }))
  r.apply(create(TreeBatchSchema, { deltas: [set(A7, "Thread", "title", "odd", T1)] }))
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
      r.apply(create(TreeBatchSchema, { deltas: [{ removed: { node: T1, nodeType: "Thread" } }] }))
    }
  })
  r.onNode(T1, (node) => seen.push(node ? "present" : "gone"))
  r.apply(create(TreeBatchSchema, { deltas: [set(T1, "Thread", "title", "t", T1)] }))
  expect(seen).toEqual(["present", "gone"])
  expect(batches).toEqual([1, 1])
  expect(r.node(T1)).toBeUndefined()
})
