// The window's state on a link whose answers the test gives: the link's
// states, the threads, and what the smoke run opens.

import { expect, test } from "bun:test"

import { App } from "../src/state/app"
import { label } from "../src/state/threads"
import { FakeLink } from "./fake_link"
import { sessionInfo as info, waitFor } from "./helpers"
import { MockServer } from "./mock"
import { noNative } from "./sdk_fakes"

/** Lets everything already under way finish. */
const settled = () => Bun.sleep(5)

function world(...sessions: ReturnType<typeof info>[]) {
  const link = new FakeLink()
  link.answers.set("sessions.list", () => ({ sessions }))
  link.answers.set("chats.list", () => ({ chats: [] }))
  return { link, app: new App(link.link, noNative) }
}

test("a connected app has the server's version, protocol and threads, and opens none", async () => {
  const { link, app } = world(info("a", { title: "first" }), info("b", { title: "second" }))
  expect(app.status).toBe("connected")
  expect(app.serverVersion).toBe("0.6.0")
  expect(app.protocol).toBe(1)
  expect(app.listed).toBe(false)
  await app.list()
  expect(app.listed).toBe(true)
  expect(app.sessions.map(label)).toEqual(["first", "second"])
  expect(link.sent.map((m) => m.type)).toEqual(["sessions.list"])
})

test("sessions_changed adds, updates and removes threads, and an older record is ignored", () => {
  const { link, app } = world()
  let changes = 0
  app.threads.watch.on(() => changes++)
  link.sessions([info("a", { rev: 3, title: "now" }), info("b")], { full: true })
  expect(changes).toBe(1)
  link.sessions([info("a", { rev: 2, title: "before" })])
  expect(app.sessions.map((s) => s.title)).toEqual(["now", ""])
  link.sessions([], { removed: ["a"] })
  // A late record does not bring it back.
  link.sessions([info("a", { rev: 4 })])
  expect(app.sessions.map((s) => s.session_id)).toEqual(["b"])
  // A full list starts over.
  link.sessions([info("a")], { full: true })
  expect(app.sessions.map((s) => s.session_id)).toEqual(["a"])
})

test("a dropped link comes back with the new server's version and threads", async () => {
  const { link, app } = world(info("a"))
  await app.list()
  const seen: string[] = []
  app.watch.on(() => seen.push(app.status))
  link.lose()
  expect(app.status).toBe("reconnecting")
  expect(app.listed).toBe(false)
  // What it knew stays in sight while it waits.
  expect(app.serverVersion).toBe("0.6.0")
  expect(app.sessions.length).toBe(1)
  link.serverVersion = "0.6.1"
  link.back()
  await settled()
  expect(app.status).toBe("connected")
  expect(app.serverVersion).toBe("0.6.1")
  expect(app.listed).toBe(true)
  expect(seen[0]).toBe("reconnecting")
})

test("a link that cannot come back is gone, with the reason", () => {
  const { link, app } = world()
  link.lose()
  link.gone(new Error("nothing listens"))
  expect(app.status).toBe("gone")
  expect(app.reason).toBe("nothing listens")
})

test("a server stopped on purpose shows as stopped", () => {
  const { link, app } = world()
  link.lose(true)
  expect(app.status).toBe("stopped")
  link.gone(new Error("nothing listens"))
  // Nothing went wrong, so it stays so once nobody looks for a server any more.
  expect(app.status).toBe("stopped")
  expect(app.reason).toBe("none was started since")
})

test("a list asked for before a drop does not count after it", async () => {
  const { link, app } = world(info("a"))
  link.answers.delete("sessions.list")
  const asked = app.list().catch(() => "dropped")
  link.lose()
  expect(await asked).toBe("dropped")
  expect(app.listed).toBe(false)
})

test("a list answered just as the link drops does not count", async () => {
  const { link, app } = world()
  link.answers.delete("sessions.list")
  const asked = app.list()
  link.answer(link.sent[0]!.id, { sessions: [info("a")] })
  link.lose()
  await asked
  expect(app.listed).toBe(false)
  expect(app.sessions).toEqual([])
})

test("the smoke run opens a new thread, gives it a model and leaves the others alone", async () => {
  const mock = new MockServer()
  mock.newModel = undefined
  const mine = mock.thread({ session_id: "mine", model: "haiku" })
  const link = await mock.connect()
  const app = new App(link, noNative)
  await app.enter()
  await waitFor(() => app.sessions.length === 1, "the thread")
  await app.openForSmoke("/work/smoke")
  const { info: shown } = app.session
  expect(shown).toMatchObject({ cwd: "/work/smoke" })
  expect(shown!.session_id).not.toBe(mine)
  expect([mock.record(shown!.session_id).model, mock.record(mine).model]).toEqual(["opus", "haiku"])
  expect(mock.requests("session.send")).toEqual([])
  link.close()
})
