import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { H7Error, send, TranscriptReducer, type TranscriptRow } from "@h7/client"
import * as th from "@h7/client/pb/h7/svc/thread_pb"

import { closeAll, fixture, flush, payload, replay, setup, T1 } from "./support"

afterEach(closeAll)

/** A row without its key, for comparing. */
const plain = (r: TranscriptRow) => {
  const { key: _, ...rest } = r
  return rest
}

// Entries from before routes take the route thread.created names.
const claude = { backend: "claude" }

test("log entries become rows; tool results join their calls; quiet kinds give none", async () => {
  const { gw, c } = await setup()
  const t = new TranscriptReducer(T1)
  t.follow(c.log(T1))
  await replay(gw, fixture("transcript"))
  expect(t.rows().map(plain)).toEqual([
    { kind: "message", role: "user", text: "list the files", images: 0, seq: 2n },
    { kind: "thought", text: "look first", seq: 4n, origin: claude },
    { kind: "tool", id: "t1", name: "TodoWrite", input: { todos: [{ content: "read", status: "in_progress", activeForm: "Reading" }, { content: "write", status: "pending" }] }, error: false, done: false, seq: 5n, origin: claude },
    { kind: "tool", id: "t2", name: "Bash", input: { command: "ls" }, view: { kind: "run", verb: "Run", target: "ls", summary: "ls" }, output: "a.txt", error: false, done: true, seq: 6n, origin: claude },
    { kind: "message", role: "agent", text: "One file: a.txt", images: 0, seq: 8n, origin: claude },
    { kind: "notice", level: "warn", code: "h7/x", text: "careful", next: "look", seq: 9n },
    // A known kind with no row of its own: the schema's summary line.
    { kind: "fallback", logKind: "thread.model_changed", summary: "The model changed: sonnet", seq: 10n },
    // A kind this client does not know.
    { kind: "fallback", logKind: "thread.hologram", summary: "thread.hologram", seq: 12n },
  ])
  expect(t.todos()).toEqual([
    { content: "read", status: "in_progress", activeForm: "Reading" },
    { content: "write", status: "pending" },
  ])
  expect(t.warnings.current()).toEqual([{ kind: "unknown_log_kind", address: T1, detail: "thread.hologram" }])
})

test("streamed text grows one row, and the finished entry takes its place", () => {
  const t = new TranscriptReducer(T1)
  t.delta({ kind: "thinking", text: "hm" })
  t.delta({ kind: "text", text: "Hel" })
  t.delta({ kind: "text", text: "lo" })
  expect(t.rows().map(plain)).toEqual([
    { kind: "thought", text: "hm", streaming: true },
    { kind: "message", role: "agent", text: "Hello", images: 0, streaming: true },
  ])
  const entry = (seq: bigint, kind: string, event: object) => ({ seq, kind, payload: payload(kind, event as never), cause: new Uint8Array() }) as never
  t.apply({ reset: false, live: true, entries: [entry(1n, "thread.thinking", { text: "hmm" }), entry(2n, "thread.text", { text: "Hello." })] })
  expect(t.rows().map(plain)).toEqual([
    { kind: "thought", text: "hmm", seq: 1n },
    { kind: "message", role: "agent", text: "Hello.", images: 0, seq: 2n },
  ])
})

test("entries a reconnect sends again are not added twice", async () => {
  const { gw, c } = await setup()
  const t = new TranscriptReducer(T1)
  t.follow(c.log(T1))
  gw.append(T1, "thread.text", payload("thread.text", { text: "once" }))
  await flush()
  const e = { seq: 1n, kind: "thread.text", payload: payload("thread.text", { text: "once" }), cause: new Uint8Array() } as never
  t.apply({ reset: false, live: true, entries: [e] })
  expect(t.rows().length).toBe(1)
})

/** A thread.send handler that logs the user message, before or after it replies. */
function sendHandler(gw: Awaited<ReturnType<typeof setup>>["gw"], logFirst: boolean) {
  gw.handle("1", "send", async (args, _from, id) => {
    const r = fromBinary(th.SendRequestSchema, args)
    const log = () => gw.append(T1, "thread.user_message", payload("thread.user_message", { text: r.text, images: r.images.length }), undefined, { cause: id })
    if (logFirst) {
      log()
      await flush()
    } else {
      setTimeout(log, 5)
    }
    return toBinary(th.SendReplySchema, create(th.SendReplySchema, { seq: 1n }))
  })
}

test("send shows a pending row the logged message replaces, matched by its cause", async () => {
  const { gw, c } = await setup()
  const t = new TranscriptReducer(T1)
  t.follow(c.log(T1))
  sendHandler(gw, true)
  const shown: number[] = []
  t.onChange.connect(() => shown.push(t.rows().length))
  const r = await send(c.transport, T1, "hello", { transcript: t })
  expect(r.seq).toBe(1n)
  expect(r.key).toMatch(/^[0-9a-f]{32}$/)
  await flush()
  expect(t.rows().map(plain)).toEqual([{ kind: "message", role: "user", text: "hello", images: 0, seq: 1n }])
  // The pending row showed, and never two rows at once.
  expect(shown[0]).toBe(1)
  expect(Math.max(...shown)).toBe(1)
})

test("send matches by the replied seq when the entry comes after the reply", async () => {
  const { gw, c } = await setup()
  const t = new TranscriptReducer(T1)
  t.follow(c.log(T1))
  sendHandler(gw, false)
  await send(c.transport, T1, "later", { transcript: t })
  expect(t.rows().map(plain)).toEqual([{ kind: "message", role: "user", text: "later", images: 0, pending: true }])
  await new Promise((resolve) => setTimeout(resolve, 20))
  await flush()
  expect(t.rows().map(plain)).toEqual([{ kind: "message", role: "user", text: "later", images: 0, seq: 1n }])
})

test("a queued send leaves the queue to show it, and a failed send drops its row", async () => {
  const { gw, c } = await setup()
  const t = new TranscriptReducer(T1)
  gw.handle("1", "send", () => toBinary(th.SendReplySchema, create(th.SendReplySchema, { seq: 0n, queued: "q1" })))
  expect(await send(c.transport, T1, "wait", { transcript: t })).toMatchObject({ seq: 0n, queued: "q1" })
  expect(t.rows()).toEqual([])
  gw.handle("1", "send", () => {
    throw Object.assign(new Error("thread/1 is closed"), { code: "h7/thread_closed" })
  })
  const e = await send(c.transport, T1, "no", { transcript: t }).catch((x: unknown) => x)
  expect(e).toBeInstanceOf(H7Error)
  expect((e as H7Error).code).toBe("h7/thread_closed")
  expect(t.rows()).toEqual([])
})
