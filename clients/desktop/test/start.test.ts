// Connecting from the start, and again by the user's hand once the link
// gave up: the thread shown stays in sight and opens again.

import { afterEach, expect, test } from "bun:test"

import { Client, OpenError } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { Native } from "../src/connection/native"
import { App } from "../src/state/app"
import { Start } from "../src/state/start"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"

const native: Native = noNative
let start: Start | undefined

afterEach(() => {
  start?.app?.link.close()
  start = undefined
})

/** A window on `mock` whose link gives up at the first try. */
function on(mock: MockServer): Start {
  const connect = () => Client.connect(mock.open)
  return (start = new Start(
    async () => new Link(await connect(), { connect, windowMs: 0 }),
    (link) => new App(link, native),
  ))
}

test("the first connection lists the threads and opens none", async () => {
  const mock = new MockServer()
  mock.thread({ title: "one" })
  const s = on(mock)
  const beginning = s.begin()
  expect(s.trying).toBe(true)
  await beginning
  expect(s.trying).toBe(false)
  expect(s.app?.sessions.length).toBe(1)
  expect(mock.requests("session.open")).toEqual([])
})

test("a first try that fails says why, and the next one works", async () => {
  const mock = new MockServer()
  const s = on(mock)
  mock.kill()
  await s.begin()
  expect(s.app).toBeUndefined()
  expect(s.failed).toBeTruthy()
  mock.start()
  await s.begin()
  expect(s.failed).toBeUndefined()
  expect(s.app?.listed).toBe(true)
})

test("two tries at once are one", async () => {
  const mock = new MockServer()
  const s = on(mock)
  await Promise.all([s.begin(), s.begin()])
  expect(mock.windows).toBe(1)
})

test("trying again keeps the thread in sight until the server is back, then opens it again", async () => {
  const mock = new MockServer()
  const id = mock.thread({ title: "one", chat_id: "c1" }, [{ kind: "user", text: "hello" }, { kind: "todos", todos: [{ content: "Read", status: "pending" }] }])
  const s = on(mock)
  await s.begin()
  await s.app!.session.open({ session_id: id, chat_id: "c1", cwd: "/work/demo", title: "one" })
  const first = s.app!
  // What the user did, and what only this window said.
  first.session.page!.toggle("user:1")
  first.session.page!.place = { at: "block", key: "user:1", offset: 4 }
  first.session.page!.transcript.notice("the window's own")
  const page = first.session.page
  mock.kill()
  await waitFor(() => first.status === "gone", "the link to give up")

  await s.begin()
  expect(s.failed).toBeTruthy()
  expect(s.app).toBe(first)
  expect(first.session.info?.session_id).toBe(id)

  mock.start()
  const pages = new Set<unknown>()
  const plans = new Set<number>()
  s.watch.on(() => {
    pages.add(s.app!.session.page)
    plans.add(s.app!.session.todos.length)
  })
  await s.begin()
  // It never left the screen, nor did its tasks.
  expect([...pages]).toEqual([page])
  expect([...plans]).toEqual([1])
  expect(s.app).not.toBe(first)
  expect(s.app!.session.info?.chat_id).toBe("c1")
  const again = s.app!.session.page!
  expect(again).not.toBe(page!)
  expect(again.transcript.items.map((i) => (i.kind === "tool" ? "" : i.text))).toEqual(["hello", "the window's own"])
  expect(again.isOpen("user:1")).toBe(true)
  expect(again.place).toEqual({ at: "block", key: "user:1", offset: 4 })
  expect(mock.windows).toBe(1)
})

test("a protocol mismatch reads as the server's words", async () => {
  const mock = new MockServer()
  mock.down = new OpenError("protocol_mismatch", "another version of h7-server answers")
  const s = on(mock)
  await s.begin()
  expect(s.failed).toContain("another version")
})

test("a thread list refused as the user tries again does not keep the thread from opening", async () => {
  const mock = new MockServer()
  const id = mock.thread({ title: "one", chat_id: "c1" }, [{ kind: "user", text: "hello" }])
  const s = on(mock)
  await s.begin()
  await s.app!.session.open({ session_id: id, chat_id: "c1", cwd: "/work/demo", title: "one" })
  mock.kill()
  await waitFor(() => s.app!.status === "gone", "the link to give up")
  mock.start()
  mock.refuse.set("sessions.list", { code: "internal", message: "it broke" })
  await s.begin()
  expect(s.app!.session.opening).toBeUndefined()
  expect(s.app!.session.info?.session_id).toBe(id)
  expect(mock.requests("session.open")).toHaveLength(2)
})

test("why a try failed is forgotten once the link is back by itself, so a later loss says its own reason", async () => {
  const mock = new MockServer()
  const connect = () => Client.connect(mock.open)
  let broken: Error | undefined
  const s = (start = new Start(
    async () => {
      if (broken) throw broken
      return new Link(await connect(), { connect, sleep: () => Bun.sleep(1) })
    },
    (link) => new App(link, native),
  ))
  await s.begin()
  const app = s.app!
  mock.stop()
  await waitFor(() => app.status === "stopped", "the stop")
  broken = new Error("cannot start h7-server: disk full")
  await s.begin()
  expect(s.failed).toContain("disk full")
  mock.start()
  await waitFor(() => app.status === "connected", "the link's own try")
  expect(s.failed).toBeUndefined()
  // A try that ends after that has nothing to say either.
  await s.begin()
  expect(s.failed).toBeUndefined()
  mock.down = new OpenError("protocol_mismatch", "another version")
  mock.drop()
  await waitFor(() => app.status === "gone", "the loss")
  expect([s.failed, app.reason]).toEqual([undefined, "another version"])
})

test("trying again keeps the answer that was begun", async () => {
  const mock = new MockServer()
  const id = mock.thread({ title: "one", chat_id: "c1" }, [{ kind: "user", text: "hello" }, { kind: "status", model: "opus", mode: "default", busy: true }, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } }])
  const s = on(mock)
  await s.begin()
  const first = s.app!
  await first.session.open({ session_id: id, chat_id: "c1", cwd: "/work/demo", title: "one" })
  first.asks.change(first.session.cards[0]!, { shows: "reason", reason: "use make" })
  // The server went on: the ask still waits there.
  await s.begin()
  expect(s.app).not.toBe(first)
  expect(s.app!.asks.of(s.app!.session.cards[0]!)).toMatchObject({ shows: "reason", reason: "use make" })
})
