// A draft per thread: what is typed in one thread (text, cursor, images)
// and where its chat was scrolled stay with it when the window switches,
// and a send that fails goes back to the thread it was meant for, never
// into the one shown now.

import { expect, test } from "bun:test"

import type { Attached } from "../src/connection/client"
import type { SessionsChangedMessage } from "../src/connection/client"
import type { Command, Event, SessionInfo, SessionResult } from "../src/protocol"
import { App, type Server } from "../src/state/app"
import { press, type, waitFor } from "./helpers"

const user = (text: string): Event => ({ kind: "user", text })

/**
 * An app on a fake server: `session.open` answers at once (a new chat
 * waits while `holdNew` is set; `ui.load` while `holdUi` is); a
 * `session.send` waits for the test. As h7-server does, a new chat nobody
 * wrote in ends when the window leaves it.
 */
function fake() {
  const runs: Record<string, unknown>[] = []
  const sends: { request: Record<string, unknown>; settle: (error?: Error) => void }[] = []
  const transcripts: Record<string, Event[]> = {}
  const held: { news: (() => void)[]; ui: (() => void)[] } = { news: [], ui: [] }
  const hold = { holdNew: false, holdUi: false }
  let fresh = 0
  let on: string | undefined
  const used = new Set<string>()
  const ended = new Set<string>()
  const opened = new Set<string>()
  let sessions: ((message: SessionsChangedMessage) => void) | undefined
  /** Thread `id` ends; `tell`: the server says so to the window. */
  const end = (id: string, tell = true) => {
    ended.add(id)
    if (tell) sessions?.({ type: "sessions_changed", sessions: [], removed: [id] })
  }
  const info = (id: string): SessionInfo => ({ session_id: id, rev: 1, title: "", pinned: false, cwd: `/w/${id}`, mode: "default", busy: false, waiting: false, attached_clients: 1, chat_id: `c-${id}` })
  const commands: Command[] = [
    { name: "status", description: "A plugin's", source: "script", runs: true },
    { name: "status", description: "Claude's", source: "claude", runs: false },
  ]
  const server: Server = {
    request: ((r: Record<string, unknown> & { type: string }, attached?: Attached) => {
      if (r.type === "session.open") {
        const asked = r.session_id as string | undefined
        if (asked && ended.has(asked)) return Promise.reject(Object.assign(new Error("no such session"), { code: "not_found" }))
        const id = asked ?? `new${++fresh}`
        const open = () => {
          const result: SessionResult = { session: info(id), transcript: transcripts[id] ?? [], more: false, seq: 0 }
          const left = on
          on = id
          opened.add(id)
          attached?.(result)
          if (left && left !== id && left.startsWith("new") && !used.has(left)) end(left)
          return result
        }
        if (!asked && hold.holdNew) return new Promise((resolve) => held.news.push(() => resolve(open() as never)))
        return Promise.resolve(open())
      }
      if (r.type === "command.run") {
        runs.push(r)
        return Promise.resolve({ handled: true })
      }
      if (r.type === "session.send") {
        used.add(r.session_id as string)
        return new Promise((resolve, reject) => sends.push({ request: r, settle: (error) => (error ? reject(error) : resolve({} as never)) }))
      }
      if (r.type === "ui.load" && hold.holdUi) return new Promise((resolve) => held.ui.push(() => resolve({ pieces: [] } as never)))
      if (r.type === "sessions.list") return Promise.resolve({ sessions: [...opened].filter((id) => !ended.has(id)).map(info) })
      const answers: Record<string, unknown> = { "ui.load": { pieces: [] }, "commands.list": { commands }, "chats.list": { chats: [] } }
      return Promise.resolve(answers[r.type] ?? {})
    }) as Server["request"],
    onEvent: () => {},
    onUi: () => {},
    onSessions: (handler) => {
      sessions = handler
    },
  }
  const app = new App(server, { cwd: "/w", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
  return { app, sends, runs, transcripts, held, hold, end }
}

/** The texts of the notices shown. */
const notices = (app: App) => app.transcript.items.flatMap((item) => (item.kind === "notice" ? [item.text] : []))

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
  const { app, sends, end } = fake()
  await app.openSession("s1")
  type(app, "do not lose me")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  end("s1", false)
  sends[0]!.settle(Object.assign(new Error("no such session"), { code: "not_found" }))
  await waitFor(() => app.session?.session_id === "new1", "the new chat")
  await waitFor(() => app.composer.text() === "do not lose me", "the draft back")
})

const notFound = () => Object.assign(new Error("no such session"), { code: "not_found" })

test("a send that fails for a thread closed while another is shown comes into the shown input, with a notice", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  type(app, "lost?")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  await app.openSession("s2")
  end("s1")
  sends[0]!.settle(notFound())
  await waitFor(() => app.composer.text() === "lost?", "the draft in the shown input")
  expect(notices(app).some((n) => n.includes("closed thread (/w/s1)") && n.includes("not sent"))).toBe(true)
})

test("a closed thread's message does not replace what the shown input holds: a notice shows it", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  type(app, "lost?")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  await app.openSession("s2")
  type(app, "mine")
  end("s1")
  sends[0]!.settle(notFound())
  await waitFor(() => notices(app).some((n) => n.includes("lost?")), "the notice")
  expect(app.composer.text()).toBe("mine")
  expect(app.draft()).toContain("[/w/s1]\nlost?")
})

test("leaving a new chat nobody wrote in (the server ends it) brings its draft along", async () => {
  const { app } = fake()
  await app.open()
  expect(app.session?.session_id).toBe("new1")
  type(app, "an idea")
  await app.openSession("s2")
  await waitFor(() => app.composer.text() === "an idea", "the draft in the shown input")
  expect(notices(app).some((n) => n.includes("closed thread (/w/new1)"))).toBe(true)
  // It waits nowhere else.
  expect(app.draft()).toBe("an idea")
})

test("a draft of a closed thread that the input has no room for is kept for the exit print", async () => {
  const { app } = fake()
  await app.openSession("s2")
  type(app, "for s2")
  await app.open()
  type(app, "an idea")
  await app.openSession("s2")
  await waitFor(() => notices(app).some((n) => n.includes("an idea")), "the notice")
  expect(app.composer.text()).toBe("for s2")
  expect(app.draft()).toBe("[/w/s2]\nfor s2\n\n[/w/new1]\nan idea")
})

test("the exit print has every thread's draft, each under its thread", async () => {
  const { app } = fake()
  await app.openSession("s1")
  type(app, "one")
  await app.openSession("s2")
  expect(app.draft()).toBe("[/w/s1]\none")
  type(app, "two")
  expect(app.draft()).toBe("[/w/s2]\ntwo\n\n[/w/s1]\none")
})

test("a thread picked while the connection comes back keeps its own draft", async () => {
  const { app, hold, held } = fake()
  await app.openSession("s1")
  type(app, "for s1")
  hold.holdUi = true
  app.lost()
  const back = app.reconnected()
  await waitFor(() => held.ui.length === 1, "the reconnect")
  await app.openSession("s2")
  type(app, "for s2")
  hold.holdUi = false
  held.ui[0]!()
  await back
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("for s2")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("for s1")
})

test("a new chat overtaken by a thread the user picked is not where a failed send goes", async () => {
  const { app, sends, end, hold, held } = fake()
  await app.openSession("s1")
  type(app, "msg")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  end("s1", false)
  hold.holdNew = true
  sends[0]!.settle(notFound())
  await waitFor(() => held.news.length === 1, "the new chat")
  await app.openSession("s2")
  held.news[0]!()
  await waitFor(() => app.composer.text() === "msg", "the draft")
  expect(app.session?.session_id).toBe("s2")
  // Not said to be a new chat: it is not one.
  expect(notices(app).some((n) => n.includes("This is a new chat"))).toBe(false)
  expect(notices(app).some((n) => n.includes("closed thread (/w/s1)"))).toBe(true)
})

test("a / menu pick of Claude's command stays with its thread's draft", async () => {
  const { app, sends, runs } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length > 0, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  expect(app.composer.text()).toBe("/status ")
  await app.openSession("s2")
  type(app, "a")
  press(app, "backspace")
  await app.openSession("s1")
  type(app, "now")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(sends[0]!.request).toMatchObject({ text: "/status now" })
  expect(runs).toEqual([])
})

test("a thread shown again has its items unfolded as it left them", async () => {
  const { app, transcripts } = fake()
  transcripts.s1 = Array.from({ length: 5 }, (_, i) => user(`line ${i}`))
  await app.openSession("s1")
  app.expanded.add(2)
  await app.openSession("s2")
  expect(app.expanded.size).toBe(0)
  await app.openSession("s1")
  expect([...app.expanded]).toEqual([2])
})

test("messages that came while a thread was not shown show as new below", async () => {
  const { app, transcripts } = fake()
  transcripts.s1 = Array.from({ length: 50 }, (_, i) => user(`line ${i}`))
  await app.openSession("s1")
  app.scroll.window(100, 10)
  app.scroll.by(-30)
  await app.openSession("s2")
  transcripts.s1 = [...transcripts.s1, user("while away")]
  await app.openSession("s1")
  expect(app.scroll.window(102, 10)).toBe(60)
  expect(app.scroll.newBelow).toBe(true)
})

test("the exit print has pasted text in full, not its placeholder", async () => {
  const { app } = fake()
  await app.openSession("s1")
  app.composer.paste(Array.from({ length: 12 }, (_, i) => `row ${i}`).join("\n"))
  expect(app.composer.text()).not.toContain("row 5")
  await app.openSession("s2")
  expect(app.draft()).toContain("row 5")
})

test("a failed send of Claude's command picked in the / menu still goes to Claude when sent again", async () => {
  const { app, sends, runs } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length > 0, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text().trimEnd() === "/status", "the draft back")
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(runs).toEqual([])
})
