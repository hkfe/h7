import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { QueueEdits, type ThreadRow, ThreadsModel } from "@h7/client"
import * as th from "@h7/client/pb/h7/svc/thread_pb"

import { closeAll, fixture, flush, replay, setup, T1 } from "./support"

afterEach(closeAll)

test("busy, needs you and the end reason follow the server's record", async () => {
  const { gw, c } = await setup()
  const threads = new ThreadsModel(c)
  await threads.ready
  const seen: Record<string, Pick<ThreadRow, "state" | "busy" | "needsYou" | "endedReason">> = {}
  await replay(gw, fixture("busy"), (mark) => {
    const r = threads.get(T1)!
    seen[mark] = { state: r.state, busy: r.busy, needsYou: r.needsYou, ...(r.endedReason ? { endedReason: r.endedReason } : {}) }
  })
  expect(seen).toEqual({
    idle: { state: "idle", busy: false, needsYou: false },
    running: { state: "running", busy: true, needsYou: false },
    waiting: { state: "waiting", busy: true, needsYou: true },
    ended: { state: "idle", busy: false, needsYou: false, endedReason: "interrupted" },
  })
  expect(threads.warnings.current()).toEqual([])
})

test("an older server's tree without the new props reads as the spec says", async () => {
  const { gw, c } = await setup()
  const threads = new ThreadsModel(c)
  await threads.ready
  await replay(gw, fixture("old_server"))
  const [one, two] = threads.list()
  // The old string goes through the decoder; unset bools read false.
  expect(one).toMatchObject({ address: T1, title: "an old thread", state: "running", heat: "parked", busy: false, needsYou: false, backend: "claude", model: "opus" })
  expect(one?.endedReason).toBeUndefined()
  // dormant is gone: unknown, with no warning.
  expect(two).toMatchObject({ title: "a dormant one", state: "unknown", heat: "unknown" })
  expect(threads.warnings.current()).toEqual([])
})

test("an enum value this client does not know reads as unknown and warns once", async () => {
  const { gw, c } = await setup()
  const threads = new ThreadsModel(c)
  await threads.ready
  gw.set(T1, "Thread", "state", 42, T1)
  await flush()
  expect(threads.get(T1)?.state).toBe("unknown")
  threads.list()
  expect(threads.warnings.current()).toEqual([{ kind: "unknown_enum", address: T1, detail: "ThreadState:42" }])
})

test("the model follows thread/* and thread/*/selection/* only", async () => {
  const { gw, c } = await setup()
  const threads = new ThreadsModel(c)
  await threads.ready
  const changed: string[][] = []
  threads.onChange.connect((t) => changed.push([...t]))
  gw.set(T1, "Thread", "title", "one", T1)
  gw.set(`${T1}/selection/current`, "Selection", "provider", "claude", T1)
  gw.set(`${T1}/selection/current`, "Selection", "model", "opus", T1)
  gw.set(`${T1}/selection/current`, "Selection", "options", { effort: "high" }, T1)
  // Not followed: an agent, a notice, a plugin.
  gw.set(`${T1}/agent/a`, "Agent", "name", "explore", T1)
  gw.set("h7://you/laptop/plugin/chats", "Plugin", "version", "1.0.0")
  await flush()
  expect(gw.opens.tree).toBe(2)
  expect(threads.get(T1)?.selection).toEqual({ provider: "claude", model: "opus", options: { effort: "high" } })
  expect(threads.list().map((r) => r.address)).toEqual([T1])
  expect(changed.every((t) => t.length === 1 && t[0] === T1)).toBe(true)
})

test("the queue reads in order with revs, and edits send the rev seen", async () => {
  const { gw, c } = await setup()
  const threads = new ThreadsModel(c)
  await threads.ready
  await replay(gw, [
    { set: [T1, "Thread", "title", "q"] },
    { set: [T1, "Thread", "queued", { queued: [{ id: "q1", rev: 2, text: "first" }, { id: "q2", rev: 1, text: "second", images: 1 }] }] },
    { set: [T1, "Thread", "queue_paused", true] },
  ])
  const row = threads.get(T1)!
  expect(row.queuePaused).toBe(true)
  expect(row.queue).toEqual([
    { id: "q1", rev: 2, text: "first", images: 0, waits: true },
    { id: "q2", rev: 1, text: "second", images: 1, waits: true },
  ])
  const asked: unknown[] = []
  gw.handle("1", "queue_edit", (args) => {
    const r = fromBinary(th.QueueEditRequestSchema, args)
    asked.push(["edit", r.id, r.rev, r.text])
    return toBinary(th.QueueEditReplySchema, create(th.QueueEditReplySchema, { rev: r.rev + 1n }))
  })
  gw.handle("1", "queue_move", (args) => {
    const r = fromBinary(th.QueueMoveRequestSchema, args)
    asked.push(["move", r.id, r.rev, r.to])
    return toBinary(th.QueueMoveReplySchema, create(th.QueueMoveReplySchema))
  })
  const edits = new QueueEdits(c.transport, T1)
  expect(await edits.edit(row.queue[0]!, "first, better")).toBe(3)
  await edits.move(row.queue[1]!, 0)
  expect(asked).toEqual([
    ["edit", "q1", 2n, "first, better"],
    ["move", "q2", 1n, 0],
  ])
})
