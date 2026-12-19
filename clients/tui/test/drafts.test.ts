// A draft per thread: what is typed in one thread (text, cursor, images)
// and where its chat was scrolled stay with it when the window switches,
// and a send that fails goes back to the thread it was meant for, never
// into the one shown now.

import { expect, test } from "bun:test"

import type { Attached } from "../src/connection/client"
import type { Event, SessionInfo, SessionResult } from "../src/protocol"
import { App, type Server } from "../src/state/app"
import { press, type, waitFor } from "./helpers"

const user = (text: string): Event => ({ kind: "user", text })

/** An app on a fake server: `session.open` answers at once; a `session.send` waits for the test. */
function fake() {
  const sends: { request: Record<string, unknown>; settle: (error?: Error) => void }[] = []
  const transcripts: Record<string, Event[]> = {}
  let fresh = 0
  const info = (id: string): SessionInfo => ({ session_id: id, rev: 1, title: "", pinned: false, cwd: "/w", mode: "default", busy: false, waiting: false, attached_clients: 1, chat_id: `c-${id}` })
  const server: Server = {
    request: ((r: Record<string, unknown> & { type: string }, attached?: Attached) => {
      if (r.type === "session.open") {
        const id = (r.session_id as string | undefined) ?? `new${++fresh}`
        const result: SessionResult = { session: info(id), transcript: transcripts[id] ?? [], more: false, seq: 0 }
        attached?.(result)
        return Promise.resolve(result)
      }
      if (r.type === "session.send") {
        return new Promise((resolve, reject) => sends.push({ request: r, settle: (error) => (error ? reject(error) : resolve({} as never)) }))
      }
      const answers: Record<string, unknown> = { "ui.load": { pieces: [] }, "commands.list": { commands: [] }, "chats.list": { chats: [] }, "sessions.list": { sessions: [] } }
      return Promise.resolve(answers[r.type] ?? {})
    }) as Server["request"],
    onEvent: () => {},
    onUi: () => {},
  }
  const app = new App(server, { cwd: "/w", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
  return { app, sends, transcripts }
}

test("switching threads keeps each thread's draft: text, cursor and images", async () => {
  const { app } = fake()
  await app.openSession("s1")
  type(app, "half a thought")
  app.composer.attach({ media_type: "image/png", data: "AAAA" })
  press(app, "left")
  const one = app.composer.save()

  await app.openSession("s2")
  expect(app.composer.text()).toBe("")
  type(app, "other project")

  await app.openSession("s1")
  expect(app.composer.save()).toEqual(one)
  expect(app.composer.images()).toEqual([{ media_type: "image/png", data: "AAAA" }])

  await app.openSession("s2")
  expect(app.composer.text()).toBe("other project")
})

test("a sent message recalled with Up is not kept as the thread's draft", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "already sent")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  press(app, "up")
  expect(app.composer.text()).toBe("already sent")
  await app.openSession("s2")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("")
})

test("switching threads keeps where each chat was scrolled", async () => {
  const { app, transcripts } = fake()
  transcripts.s1 = Array.from({ length: 50 }, (_, i) => user(`line ${i}`))
  await app.openSession("s1")
  app.scroll.window(100, 10)
  app.scroll.by(-30)
  const top = app.scroll.window(100, 10)
  expect(top).toBe(60)

  await app.openSession("s2")
  expect(app.scroll.following).toBe(true)

  await app.openSession("s1")
  expect(app.scroll.window(100, 10)).toBe(60)
  // Nothing came while it was away: no "new messages below".
  expect(app.scroll.newBelow).toBe(false)
})

test("a failed send goes back to its own thread, not the one shown", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "private to s1")
  app.composer.attach({ media_type: "image/png", data: "BBBB" })
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(app.composer.text()).toBe("")

  // The user moves on before the send fails.
  await app.openSession("s2")
  sends[0]!.settle(new Error("connection lost"))
  await Bun.sleep(5)
  expect(app.composer.text()).toBe("")

  await app.openSession("s1")
  expect(app.composer.text()).toBe("private to s1[Image #1]")
  expect(app.composer.images()).toEqual([{ media_type: "image/png", data: "BBBB" }])
})

test("a failed send does not replace what was typed since in its thread", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "first")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  await app.openSession("s2")
  await app.openSession("s1")
  type(app, "second")
  await app.openSession("s2")
  sends[0]!.settle(new Error("connection lost"))
  await Bun.sleep(5)
  await app.openSession("s1")
  expect(app.composer.text()).toBe("second")
})

test("a failed send in the shown thread comes back into the input", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "try again")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "try again", "the draft back")
})

test("a send to a thread closed meanwhile comes back in the new chat the window moved on to", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "do not lose me")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(Object.assign(new Error("no such session"), { code: "not_found" }))
  await waitFor(() => app.session?.session_id === "new1", "the new chat")
  await waitFor(() => app.composer.text() === "do not lose me", "the draft back")
})
