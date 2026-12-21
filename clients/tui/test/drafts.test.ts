// A draft per thread: what is typed in one thread (text, cursor, images)
// and where its chat was scrolled stay with it when the window switches,
// and a send that fails goes back to the thread it was meant for, never
// into the one shown now.

import { expect, test } from "bun:test"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import type { Attached } from "../src/connection/client"
import type { SessionsChangedMessage, UiMessage } from "../src/connection/client"
import type { Command, Event, SessionInfo, SessionResult } from "../src/protocol"
import { App, GUARD_MS, type Server } from "../src/state/app"
import { char, ctrl, key } from "../src/input/key"
import { press, type, waitFor } from "./helpers"

const user = (text: string): Event => ({ kind: "user", text })

/**
 * An app on a fake server: `session.open` answers at once (a new chat
 * waits while `holdNew` is set, a thread named while `holdOpen` is;
 * `ui.load` while `holdUi` is, `commands.list` while `holdCommands` is); a
 * `session.send` waits for the test; `command.run` is handled unless
 * `unhandled` is set. Approvals are kept in `approvals`. As h7-server does, a new chat nobody
 * wrote in ends when the window leaves it; with `redirect`, a thread named
 * that ended opens a new chat in its place, as h7-server does. `cwds`: a
 * thread's folder, in place of `/w/<id>`; `busy`: threads in a turn.
 */
function fake() {
  const runs: Record<string, unknown>[] = []
  /** The thread each `session.open` named, `new` for a new chat. */
  const opens: string[] = []
  const approvals: Record<string, unknown>[] = []
  const sends: { request: Record<string, unknown>; settle: (error?: Error) => void }[] = []
  const transcripts: Record<string, Event[]> = {}
  const held: { news: (() => void)[]; opens: (() => void)[]; ui: (() => void)[]; commands: (() => void)[] } = { news: [], opens: [], ui: [], commands: [] }
  const hold = { holdNew: false, holdOpen: false, holdUi: false, holdCommands: false, unhandled: false, redirect: false }
  const cwds: Record<string, string> = {}
  const busy = new Set<string>()
  let fresh = 0
  let on: string | undefined
  const used = new Set<string>()
  const ended = new Set<string>()
  const opened = new Set<string>()
  let sessions: ((message: SessionsChangedMessage) => void) | undefined
  let events: ((message: { type: "event"; session_id: string; seq: number; event: Event }) => void) | undefined
  let seq = 0
  let uiHandler: ((message: UiMessage) => void) | undefined
  /** A script's piece for the window. */
  const ui = (message: UiMessage) => uiHandler?.(message)
  /** A live event of thread `id`. */
  const emit = (id: string, event: Event) => events?.({ type: "event", session_id: id, seq: ++seq, event })
  /** The full list of live threads, as after a reconnect. */
  const full = () => sessions?.({ type: "sessions_changed", sessions: [...opened].filter((id) => !ended.has(id)).map(info), full: true })
  /** Thread `id` ends; `tell`: the server says so to the window. */
  const end = (id: string, tell = true) => {
    ended.add(id)
    if (tell) sessions?.({ type: "sessions_changed", sessions: [], removed: [id] })
  }
  const info = (id: string): SessionInfo => ({ session_id: id, rev: 1, title: "", pinned: false, cwd: cwds[id] ?? `/w/${id}`, mode: "default", busy: busy.has(id), waiting: false, attached_clients: 1, chat_id: `c-${id}` })
  const commands: Command[] = [
    { name: "status", description: "A plugin's", source: "script", runs: true },
    { name: "status", description: "Claude's", source: "claude", runs: false },
  ]
  /** A thread's own command list, in place of `commands`. */
  const commandsFor: Record<string, Command[]> = {}
  const server: Server = {
    request: ((r: Record<string, unknown> & { type: string }, attached?: Attached) => {
      if (r.type === "session.open") {
        // A stored chat named by its id (`c-<thread>`) opens that thread.
        const chat = typeof r.chat_id === "string" && r.chat_id.startsWith("c-") ? r.chat_id.slice(2) : undefined
        const asked = (r.session_id as string | undefined) ?? chat
        opens.push(asked ?? "new")
        const redirected = asked !== undefined && ended.has(asked) && hold.redirect
        if (asked && ended.has(asked) && !redirected) {
          const error = Object.assign(new Error("no such session"), { code: "not_found" })
          if (hold.holdOpen) return new Promise((_, reject) => held.opens.push(() => reject(error)))
          return Promise.reject(error)
        }
        const id = asked && !redirected ? asked : `new${++fresh}`
        const open = () => {
          // Already on it: h7-server sends none of the transcript again.
          const result: SessionResult = { session: info(id), transcript: on === id ? [] : (transcripts[id] ?? []), more: false, seq: 0 }
          const left = on
          on = id
          opened.add(id)
          attached?.(result)
          if (left && left !== id && left.startsWith("new") && !used.has(left)) end(left)
          return result
        }
        if (!asked && hold.holdNew) return new Promise((resolve) => held.news.push(() => resolve(open() as never)))
        if (asked && hold.holdOpen) return new Promise((resolve) => held.opens.push(() => resolve(open() as never)))
        return Promise.resolve(open())
      }
      if (r.type === "command.run") {
        runs.push(r)
        return Promise.resolve({ handled: !hold.unhandled })
      }
      if (r.type === "session.approve") approvals.push(r)
      if (r.type === "session.send") {
        used.add(r.session_id as string)
        return new Promise((resolve, reject) => sends.push({ request: r, settle: (error) => (error ? reject(error) : resolve({} as never)) }))
      }
      if (r.type === "ui.load" && hold.holdUi) return new Promise((resolve) => held.ui.push(() => resolve({ pieces: [] } as never)))
      if (r.type === "commands.list") {
        const reply = () => ({ commands: commandsFor[r.session_id as string] ?? commands })
        if (hold.holdCommands) return new Promise((resolve) => held.commands.push(() => resolve(reply() as never)))
        return Promise.resolve(reply())
      }
      if (r.type === "sessions.list") return Promise.resolve({ sessions: [...opened].filter((id) => !ended.has(id)).map(info) })
      const answers: Record<string, unknown> = { "ui.load": { pieces: [] }, "commands.list": { commands }, "chats.list": { chats: [] } }
      return Promise.resolve(answers[r.type] ?? {})
    }) as Server["request"],
    onEvent: (handler) => {
      events = handler as typeof events
    },
    onUi: (handler) => {
      uiHandler = handler
    },
    onSessions: (handler) => {
      sessions = handler
    },
  }
  let clock = 1_000_000
  const advance = (ms: number) => void (clock += ms)
  /** What the clipboard read gives: settable by a test. */
  const clip = { read: async (): Promise<Uint8Array | undefined> => undefined }
  const app = new App(server, { cwd: "/w", version: "0.1.0", now: () => clock, clipboard: () => clip.read() })
  return { app, sends, runs, approvals, transcripts, held, hold, end, emit, full, advance, commandsFor, clip, cwds, busy, ui, opens }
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

test("a send to a thread closed meanwhile comes back in the new chat the window moved on to, behind the guard", async () => {
  const { app, sends, end, advance } = fake()
  await app.openSession("s1")
  type(app, "do not lose me")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  end("s1", false)
  sends[0]!.settle(Object.assign(new Error("no such session"), { code: "not_found" }))
  await waitFor(() => app.session?.session_id === "new1", "the new chat")
  await waitFor(() => app.composer.text() === "do not lose me", "the draft back")
  // A second press of the Enter that sent it does not send it to the new chat unseen.
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends.length).toBe(1)
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(sends[1]!.request).toMatchObject({ session_id: "new1", text: "do not lose me" })
})

const notFound = () => Object.assign(new Error("no such session"), { code: "not_found" })

test("a send that fails for a thread closed while another is shown is not put in the shown input: Up brings it back, images too", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  type(app, "lost?")
  app.composer.attach({ media_type: "image/png", data: "CCCC" })
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  await app.openSession("s2")
  end("s1")
  sends[0]!.settle(notFound())
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)") && n.includes("not sent")), "the notice")
  // Enter would send it to s2: the user picks where it goes.
  expect(app.composer.text()).toBe("")
  press(app, "up")
  expect(app.composer.text()).toBe("lost?[Image #1]")
  expect(app.composer.images()).toEqual([{ media_type: "image/png", data: "CCCC" }])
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
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/new1)")), "the notice")
  expect(app.composer.text()).toBe("")
  expect(app.draft()).toBe("[/w/new1]\nan idea")
  press(app, "up")
  expect(app.composer.text()).toBe("an idea")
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
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("")
  // Not said to be a new chat: it is not one.
  expect(notices(app).some((n) => n.includes("This is a new chat"))).toBe(false)
  press(app, "up")
  expect(app.composer.text()).toBe("msg")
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
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length > 0, "the commands")
  type(app, "/status")
  press(app, "down")
  // Enter on the menu row: the input is `/status` and the menu stays open when it comes back.
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "/status", "the draft back")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(runs).toEqual([])
})

test("a closed thread's draft found on a reconnect stays out of the shown input, and its notice outlasts the reattach", async () => {
  const { app, end, full, hold, held } = fake()
  await app.openSession("s1")
  type(app, "for s1")
  await app.openSession("s2")
  hold.holdUi = true
  app.lost()
  const back = app.reconnected()
  await waitFor(() => held.ui.length === 1, "the reconnect")
  end("s1", false)
  full()
  expect(app.composer.text()).toBe("")
  hold.holdUi = false
  held.ui[0]!()
  await back
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("")
  expect(notices(app).some((n) => n.includes("closed thread (/w/s1)") && n.includes("for s1"))).toBe(true)
  press(app, "up")
  expect(app.composer.text()).toBe("for s1")
})

test("the shown thread missing from a reconnect's full list does not keep a draft when the user moves on", async () => {
  const { app, end, full, hold, held } = fake()
  await app.open()
  type(app, "an idea")
  hold.holdUi = true
  app.lost()
  const back = app.reconnected()
  await waitFor(() => held.ui.length === 1, "the reconnect")
  // A chat nobody wrote in ends with the connection.
  end("new1", false)
  full()
  await app.openSession("s2")
  hold.holdUi = false
  held.ui[0]!()
  await back
  expect(app.session?.session_id).toBe("s2")
  expect(notices(app).some((n) => n.includes("closed thread (/w/new1)"))).toBe(true)
  expect(app.draft()).toBe("[/w/new1]\nan idea")
  press(app, "up")
  expect(app.composer.text()).toBe("an idea")
})

test("a failed send whose thread's input holds another is kept: a notice names the thread, and Up brings it back", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "first")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  type(app, "second")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => notices(app).some((n) => n.includes("A message to /w/s1 was not sent") && n.includes("first")), "the notice")
  expect(notices(app).some((n) => n.includes("could not send to /w/s1"))).toBe(true)
  expect(app.composer.text()).toBe("second")
  expect(app.draft()).toBe("[/w/s1]\nsecond\n\n[/w/s1]\nfirst")
  press(app, ctrl("c"))
  press(app, "up")
  expect(app.composer.text()).toBe("first")
})

test("a failed send to a thread left with a draft of its own is kept, not dropped", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "first")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  type(app, "second")
  await app.openSession("s2")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => notices(app).some((n) => n.includes("A message to /w/s1 was not sent") && n.includes("first")), "the notice")
  expect(app.draft()).toContain("[/w/s1]\nfirst")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("second")
})

test("the exit print has the draft, not an approval's input being edited", async () => {
  const { app, emit, advance } = fake()
  await app.openSession("s1")
  type(app, "my draft")
  emit("s1", { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } } as Event)
  advance(10_000)
  press(app, char("e"))
  expect(app.composer.text()).toContain("command")
  expect(app.draft()).toBe("my draft")
})

test("a failed send while an approval's input is edited is kept, not lost under the edit", async () => {
  const { app, sends, emit, advance } = fake()
  await app.openSession("s1")
  type(app, "sent")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  emit("s1", { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } } as Event)
  advance(10_000)
  press(app, char("e"))
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => notices(app).some((n) => n.includes("A message to /w/s1 was not sent") && n.includes("sent")), "the notice")
  // The edit ends: the input gets back what it held (nothing), not the JSON, and the message is kept.
  press(app, "escape")
  expect(app.composer.text()).toBe("")
  expect(app.draft()).toBe("[/w/s1]\nsent")
})

test("a thread shown again keeps the window's own notices where they were: unfolded items and the scroll row match", async () => {
  const { app, transcripts, emit } = fake()
  transcripts.s1 = Array.from({ length: 5 }, (_, i) => user(`line ${i}`))
  await app.openSession("s1")
  app.notice("a local notice")
  emit("s1", user("after it"))
  transcripts.s1 = [...transcripts.s1, user("after it")]
  const before = app.transcript.items.map((item) => item.kind === "user" || item.kind === "notice" ? item.text : item.kind)
  app.expanded.add(6)
  app.scroll.window(40, 10, app.transcript.changes)
  app.scroll.by(-5)
  await app.openSession("s2")
  await app.openSession("s1")
  expect(app.transcript.items.map((item) => item.kind === "user" || item.kind === "notice" ? item.text : item.kind)).toEqual(before)
  expect([...app.expanded]).toEqual([6])
  expect(app.scroll.window(40, 10, app.transcript.changes)).toBe(25)
  // Nothing came while it was away.
  expect(app.scroll.newBelow).toBe(false)
})

test("a reply that went on streaming while its thread was not shown shows as new below", async () => {
  const { app, transcripts, emit } = fake()
  transcripts.s1 = Array.from({ length: 50 }, (_, i) => user(`line ${i}`))
  await app.openSession("s1")
  emit("s1", { kind: "text_delta", text: "a reply" } as Event)
  app.scroll.window(100, 10, app.transcript.changes)
  app.scroll.by(-30)
  await app.openSession("s2")
  // As many items as when left: the last one grew.
  transcripts.s1 = [...transcripts.s1, { kind: "text_delta", text: "a reply that went on" } as Event]
  await app.openSession("s1")
  expect(app.scroll.window(100, 10, app.transcript.changes)).toBe(60)
  expect(app.scroll.newBelow).toBe(true)
})

test("Ctrl+D with the shown input empty quits, and other threads' drafts are there for the exit print", async () => {
  const { app } = fake()
  await app.openSession("s1")
  type(app, "for s1")
  await app.openSession("s2")
  press(app, ctrl("d"))
  expect(app.quit).toBe(true)
  expect(app.draft()).toBe("[/w/s1]\nfor s1")
})

test("a kept draft brought back with Up and sent is not in the exit print", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "first")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  type(app, "second")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.draft().includes("first"), "the kept draft")
  press(app, ctrl("c"))
  press(app, "up")
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(app.draft()).toBe("")
})

test("a closed thread's Claude command picked in the / menu still goes to Claude when brought back with Up", async () => {
  const { app, sends, runs, end } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length > 0, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  press(app, "up")
  expect(app.composer.text()).toBe("/status ")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(runs).toEqual([])
})

test("a failed send kept for Up is there once, not twice", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  type(app, "older")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  type(app, "first")
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the send")
  type(app, "second")
  sends[1]!.settle(new Error("connection lost"))
  await waitFor(() => app.draft().includes("first"), "the kept draft")
  press(app, ctrl("c"))
  press(app, "up")
  expect(app.composer.text()).toBe("first")
  press(app, "up")
  expect(app.composer.text()).toBe("older")
})

test("a notice of the window's own while a reply streams does not cut the reply in two", async () => {
  const { app, emit } = fake()
  await app.openSession("s1")
  emit("s1", { kind: "text_delta", text: "half" } as Event)
  app.notice("a local notice")
  emit("s1", { kind: "text", text: "half and the rest" } as Event)
  const replies = app.transcript.items.filter((item) => item.kind === "assistant")
  expect(replies).toEqual([{ kind: "assistant", text: "half and the rest", done: true }])
})

test("a new chat shown in place of a thread gone on a reconnect keeps the window's notices", async () => {
  const { app, end, full, hold, held } = fake()
  await app.openSession("s1")
  type(app, "for s1")
  await app.open()
  hold.holdUi = true
  app.lost()
  const back = app.reconnected()
  await waitFor(() => held.ui.length === 1, "the reconnect")
  end("s1", false)
  end("new1", false)
  full()
  hold.holdUi = false
  held.ui[0]!()
  await back
  expect(app.session?.session_id).toBe("new2")
  expect(notices(app).some((n) => n.includes("closed thread (/w/s1)") && n.includes("for s1"))).toBe(true)
  press(app, "up")
  expect(app.composer.text()).toBe("for s1")
})

const png = (data: string) => ({ media_type: "image/png", data })

/** Sends `text` in the shown thread, and the server takes it. */
async function sent(app: App, sends: ReturnType<typeof fake>["sends"], text: string) {
  const before = sends.length
  type(app, text)
  press(app, "enter")
  await waitFor(() => sends.length === before + 1, "the send")
  sends[before]!.settle()
}

test("a closed thread's draft keeps its screenshot however many messages are sent after it", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  type(app, "look ")
  app.composer.attach(png("SHOT"))
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  for (let i = 0; i < 6; i++) await sent(app, sends, `m${i}`)
  for (let i = 0; i < 7; i++) press(app, "up")
  expect(app.composer.text()).toBe("look [Image #1]")
  expect(app.composer.images()).toEqual([png("SHOT")])
})

test("two closed threads' screenshots are two drafts, and sending one keeps the other", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  app.composer.attach(png("FIRST"))
  await app.openSession("s3")
  app.composer.attach(png("SECOND"))
  await app.openSession("s2")
  end("s1")
  end("s3")
  await waitFor(() => notices(app).filter((n) => n.includes("closed thread")).length === 2, "the notices")
  press(app, "up")
  expect(app.composer.images()).toEqual([png("SECOND")])
  press(app, "up")
  expect(app.composer.images()).toEqual([png("FIRST")])
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(sends[0]!.request).toMatchObject({ attachments: [{ kind: "image", ...png("FIRST") }] })
  expect(app.draft()).toBe("[/w/s3]\n[Image #1]")
})

test("a failed command picked for Claude goes to Claude when its thread lists other commands than the one shown", async () => {
  const { app, sends, runs, advance, commandsFor } = fake()
  commandsFor.s2 = [{ name: "status", description: "A plugin's", source: "script", runs: true }]
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "s1's commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  await app.openSession("s2")
  await waitFor(() => app.commands.length === 1, "s2's commands")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => notices(app).some((n) => n.includes("could not send")), "the failure")
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "s1's commands again")
  expect(app.composer.text()).toBe("/status")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(runs).toEqual([])
})

test("a draft put back when its thread is shown waits out the guard before Enter sends it", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s1")
  type(app, "not yet")
  await app.openSession("s2")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("not yet")
  // A second press of the Enter that picked the thread.
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends.length).toBe(0)
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
})

test("a thought cut off while a thread was not shown leaves the view at the bottom and only earlier items unfolded", async () => {
  const { app, transcripts, emit } = fake()
  transcripts.s1 = Array.from({ length: 5 }, (_, i) => user(`line ${i}`))
  await app.openSession("s1")
  emit("s1", { kind: "thinking_delta", text: "hmm" } as Event)
  emit("s1", user("after it"))
  app.expanded.add(2)
  app.expanded.add(6)
  app.scroll.window(40, 10, app.transcript.changes)
  app.scroll.by(-5)
  await app.openSession("s2")
  // The server keeps no thought cut off short.
  transcripts.s1 = [...transcripts.s1, user("after it")]
  await app.openSession("s1")
  expect([...app.expanded]).toEqual([2])
  expect(app.scroll.following).toBe(true)
})

test("output of any tool running while a thread was not shown shows as new below", async () => {
  const { app, transcripts } = fake()
  const calls: Event[] = [
    ...Array.from({ length: 30 }, (_, i) => user(`line ${i}`)),
    { kind: "tool_call", id: "a", name: "Bash", input: { command: "a" } } as Event,
    { kind: "tool_call", id: "b", name: "Bash", input: { command: "b" } } as Event,
  ]
  transcripts.s1 = calls
  await app.openSession("s1")
  app.scroll.window(100, 10, app.transcript.changes)
  app.scroll.by(-30)
  await app.openSession("s2")
  transcripts.s1 = [...calls, { kind: "tool_output", id: "a", text: "more\n" } as Event]
  await app.openSession("s1")
  app.scroll.window(101, 10, app.transcript.changes)
  expect(app.scroll.newBelow).toBe(true)
})

test("a message that comes between a thread shown again and its first paint shows as new below", async () => {
  const { app, transcripts, emit } = fake()
  transcripts.s1 = Array.from({ length: 50 }, (_, i) => user(`line ${i}`))
  await app.openSession("s1")
  app.scroll.window(100, 10, app.transcript.changes)
  app.scroll.by(-30)
  await app.openSession("s2")
  await app.openSession("s1")
  emit("s1", user("just now"))
  app.scroll.window(102, 10, app.transcript.changes)
  expect(app.scroll.newBelow).toBe(true)
})

test("wheel movement still easing does not carry into a thread not shown before", async () => {
  const { app } = fake()
  await app.openSession("s1")
  app.scroll.window(100, 10)
  app.scroll.ease(-10)
  expect(app.scroll.easing).toBe(true)
  await app.openSession("s2")
  expect(app.scroll.easing).toBe(false)
})

test("Ctrl+R over a restored Claude command pick keeps the pick with its thread's draft", async () => {
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "/status", "the draft back")
  press(app, ctrl("r"))
  await waitFor(() => app.picker !== undefined, "the chat picker")
  press(app, "escape")
  await app.openSession("s2")
  // The menu's highlight moves back to its first row.
  type(app, "a")
  press(app, "backspace")
  await app.openSession("s1")
  await waitFor(() => app.composer.text() === "/status", "the draft")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(runs).toEqual([])
})

test("the exit print keeps a closed thread's screenshot that shows as the input's does", async () => {
  const { app, end } = fake()
  await app.openSession("s1")
  app.composer.attach(png("THEIRS"))
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  app.composer.attach(png("MINE"))
  expect(app.draft()).toBe("[/w/s2]\n[Image #1]\n\n[/w/s1]\n[Image #1]")
})

test("keys paste detection holds when the window switches go to the thread they were typed in", async () => {
  const { app, advance } = fake()
  await app.openSession("s1")
  app.input(char("x"))
  await app.openSession("s2")
  advance(1000)
  app.tick()
  expect(app.composer.text()).toBe("")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("x")
})

test("keys held when a draft is put back do not lift its guard", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s1")
  type(app, "not yet")
  await app.openSession("s2")
  app.input(char("y"))
  await app.openSession("s1")
  advance(100)
  app.tick()
  expect(app.composer.text()).toBe("not yet")
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends.length).toBe(0)
  advance(GUARD_MS)
  await app.openSession("s2")
  expect(app.composer.text()).toBe("y")
})

test("a draft put back has the menu row typing it would highlight, not the row another input left", async () => {
  const { app, runs, advance, commandsFor } = fake()
  const both: Command[] = [
    { name: "mode", description: "", source: "script", runs: true },
    { name: "model", description: "", source: "script", runs: true },
  ]
  commandsFor.s1 = both
  commandsFor.s2 = both
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/mode")
  await app.openSession("s2")
  type(app, "/mo")
  press(app, "down")
  expect(app.menu()![app.menuSelected]!.name).toBe("model")
  await app.openSession("s1")
  await Bun.sleep(5)
  expect(app.composer.text()).toBe("/mode")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => runs.length === 1, "the command")
  expect(runs[0]).toMatchObject({ name: "mode" })
})

test("two threads' identical drafts are two: sending one keeps the other in the exit print", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  type(app, "same")
  await app.openSession("s3")
  type(app, "same")
  await app.openSession("s2")
  end("s1")
  end("s3")
  await waitFor(() => notices(app).filter((n) => n.includes("closed thread")).length === 2, "the notices")
  press(app, "up")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(app.draft()).toBe("[/w/s1]\nsame")
})

test("a recalled command picked for Claude still goes to Claude once arguments are typed", async () => {
  const { app, sends, runs, end } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length > 0, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  press(app, "up")
  expect(app.composer.text()).toBe("/status ")
  type(app, "now")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(sends[0]!.request).toMatchObject({ text: "/status now" })
  expect(runs).toEqual([])
})

test("a thread picked while the connection comes back is shown, even when its reply comes after the UI loads", async () => {
  const { app, hold, held } = fake()
  await app.openSession("s1")
  hold.holdUi = true
  app.lost()
  const back = app.reconnected()
  await waitFor(() => held.ui.length === 1, "the reconnect")
  hold.holdOpen = true
  const pick = app.openSession("s2")
  await waitFor(() => held.opens.length === 1, "the pick")
  hold.holdOpen = false
  hold.holdUi = false
  held.ui[0]!()
  await Bun.sleep(5)
  held.opens[0]!()
  await pick
  await back
  expect(app.session?.session_id).toBe("s2")
  expect(app.reconnecting).toBe(false)
})

test("a message that comes after the last paint of a thread left shows as new below when it is shown again", async () => {
  const { app, transcripts, emit } = fake()
  transcripts.s1 = Array.from({ length: 50 }, (_, i) => user(`line ${i}`))
  await app.openSession("s1")
  app.scroll.window(100, 10, app.transcript.changes)
  app.scroll.by(-30)
  emit("s1", user("before the paint"))
  await app.openSession("s2")
  transcripts.s1 = [...transcripts.s1, user("before the paint")]
  await app.openSession("s1")
  app.scroll.window(102, 10, app.transcript.changes)
  expect(app.scroll.newBelow).toBe(true)
})

test("a draft put back highlights its command in its own thread's list, not the one shown before", async () => {
  const { app, runs, advance, commandsFor } = fake()
  const deploy: Command = { name: "deploy", description: "", source: "script", runs: true }
  const prod: Command = { name: "deploy-prod", description: "", source: "script", runs: true }
  commandsFor.s1 = [deploy, prod]
  commandsFor.s2 = [prod]
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "s1's commands")
  type(app, "/deploy")
  await app.openSession("s2")
  await waitFor(() => app.commands.length === 1, "s2's commands")
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "s1's commands again")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => runs.length === 1, "the command")
  expect(runs[0]).toMatchObject({ name: "deploy" })
})

test("the rest of a paste the window switches threads during goes to the thread it was pasted in", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s2")
  type(app, "draft")
  app.composer.attach(png("S2"))
  await app.openSession("s1")
  // A console paste: a fast run of keys, in chunks.
  for (const c of "abc") {
    app.input(char(c))
    advance(1)
  }
  await app.openSession("s2")
  advance(30)
  app.input(char("d"))
  advance(20)
  app.tick()
  app.input(key("enter"))
  advance(1)
  app.input(char("e"))
  advance(200)
  app.tick()
  await Bun.sleep(5)
  expect(sends.length).toBe(0)
  expect(app.composer.text()).toBe("draft[Image #1]")
  advance(GUARD_MS)
  await app.openSession("s1")
  expect(app.composer.text()).toBe("abcd\ne")
})

test("a failed send is not merged with keys paste detection still holds", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s1")
  type(app, "first")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  app.input(char("x"))
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => notices(app).some((n) => n.includes("its input holds another")), "the notice")
  advance(100)
  app.tick()
  expect(app.composer.text()).toBe("x")
  press(app, ctrl("c"))
  press(app, "up")
  expect(app.composer.text()).toBe("first")
})

test("a failed send put back behind the guard keeps it when a new chat replaces its closed thread", async () => {
  const { app, sends, end, hold, held, advance } = fake()
  await app.openSession("s1")
  type(app, "not unseen")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  hold.holdNew = true
  end("s1")
  await waitFor(() => held.news.length === 1, "the new chat")
  sends[0]!.settle(notFound())
  await waitFor(() => app.composer.text() === "not unseen", "the draft back")
  hold.holdNew = false
  held.news[0]!()
  await waitFor(() => app.session?.session_id === "new1", "the new chat shown")
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends.length).toBe(1)
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(sends[1]!.request).toMatchObject({ session_id: "new1", text: "not unseen" })
})

test("a recalled screenshot replaced by another is still kept, and the new one is sent", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  app.composer.attach(png("OLD"))
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  press(app, "up")
  expect(app.composer.text()).toBe("[Image #1]")
  press(app, "backspace")
  app.composer.attach(png("NEW"))
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(sends[0]!.request).toMatchObject({ attachments: [{ data: "NEW" }] })
  expect(app.draft()).toBe("[/w/s1]\n[Image #1]")
  press(app, "up")
  press(app, "up")
  expect(app.composer.images()).toEqual([png("OLD")])
})

test("an edited recalled command picked for Claude still goes to Claude after a switch", async () => {
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  press(app, "up")
  expect(app.composer.text()).toBe("/status")
  type(app, " now")
  await app.openSession("s2")
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands again")
  expect(app.composer.text()).toBe("/status now")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(sends[1]!.request).toMatchObject({ text: "/status now" })
  expect(runs).toEqual([])
})

test("a draft put back before its thread's commands come is not matched against the thread left's", async () => {
  const { app, runs, advance, commandsFor, hold } = fake()
  const deploy: Command = { name: "deploy", description: "", source: "script", runs: true }
  const prod: Command = { name: "deploy-prod", description: "", source: "script", runs: true }
  commandsFor.s1 = [deploy, prod]
  commandsFor.s2 = [prod]
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "s1's commands")
  type(app, "/deploy")
  await app.openSession("s2")
  await waitFor(() => app.commands.length === 1, "s2's commands")
  hold.holdCommands = true
  await app.openSession("s1")
  expect(app.composer.text()).toBe("/deploy")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => runs.length === 1, "the command")
  expect(runs[0]).toMatchObject({ name: "deploy" })
})

test("a failed Claude command keeps going to Claude when arguments are typed with the menu open", async () => {
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "/status", "the draft back")
  advance(GUARD_MS)
  type(app, " now")
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(sends[1]!.request).toMatchObject({ text: "/status now" })
  expect(runs).toEqual([])
})

test("typing a picked command's name again sends it to the plugin", async () => {
  const { app, runs } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  press(app, "backspace")
  press(app, "backspace")
  type(app, "s")
  press(app, "enter")
  await waitFor(() => runs.length === 1, "the command")
  expect(runs[0]).toMatchObject({ name: "status" })
})

test("the exit print keeps identical drafts typed in two threads apart", async () => {
  const { app, end } = fake()
  await app.openSession("s1")
  type(app, "same")
  await app.openSession("s2")
  type(app, "same")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  expect(app.draft()).toBe("[/w/s2]\nsame\n\n[/w/s1]\nsame")
})

test("a failed send put back and kept when its thread closes is in recall once", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  type(app, "msg")
  app.composer.attach(png("MSG"))
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "msg[Image #1]", "the draft back")
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  expect(app.composer.recallSize().messages).toBe(1)
})

test("a failed send put back and sent again is in recall once", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s1")
  type(app, "again")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "again", "the draft back")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(app.composer.recallSize().messages).toBe(1)
})

test("a paste's rest goes to the thread it began in when the window switches twice during it", async () => {
  const { app, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  for (const c of "abc") {
    app.input(char(c))
    advance(1)
  }
  await app.openSession("s2")
  await app.openSession("s1")
  advance(10)
  for (const c of "def") {
    app.input(char(c))
    advance(1)
  }
  advance(200)
  app.tick()
  expect(app.composer.text()).toBe("abcdef")
  await app.openSession("s2")
  expect(app.composer.text()).toBe("")
})

test("a failed send comes back into its empty input while another thread's paste rest is coming", async () => {
  const { app, sends } = fake()
  await app.openSession("s1")
  await app.openSession("s2")
  type(app, "mine")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  await app.openSession("s1")
  for (const c of "abc") app.input(char(c))
  await app.openSession("s2")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "mine", "the draft back")
})

test("an approval's input being edited keeps the hidden draft's command pick", async () => {
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  type(app, "now")
  app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "ls" }, at: 0 })
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  press(app, "left")
  press(app, "escape")
  expect(app.composer.text()).toBe("/status now")
  app.cards = []
  app.changed()
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(runs).toEqual([])
})

test("a pick stays when the arguments typed after the command are a large paste", async () => {
  const { app, sends, runs } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  press(app, "backspace")
  // Tab left `/status `: the space goes, and comes back with the paste.
  app.pasted(` ${"x".repeat(1001)}`)
  expect(app.composer.text()).toBe("/status[Pasted 1002 chars]")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(runs).toEqual([])
})

test("a kept draft recalled into the input is printed once while an approval's input is edited, and after", async () => {
  const { app, end, advance } = fake()
  await app.openSession("s1")
  type(app, "kept")
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  press(app, "up")
  type(app, "!")
  press(app, "backspace")
  expect(app.composer.text()).toBe("kept")
  app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "ls" }, at: 0 })
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  expect(app.draft()).toBe("kept")
  press(app, "escape")
  expect(app.draft()).toBe("kept")
})

test("the rest of a paste into an approval's input does not go into its thread's draft", async () => {
  const { app, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  type(app, "chat draft")
  app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "ls" }, at: 0 })
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  for (const c of "abc") app.input(char(c))
  await app.openSession("s2")
  advance(10)
  for (const c of "def") app.input(char(c))
  advance(200)
  app.tick()
  expect(app.composer.text()).toBe("")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("chat draft")
})

test("a failed send comes back into its empty input while keys go to the chat picker", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s1")
  type(app, "draft")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  press(app, ctrl("r"))
  await waitFor(() => app.picker !== undefined, "the chat picker")
  app.input(char("q"))
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "draft", "the draft back")
  // The guard waits for the draft to come into sight, not for the picker to close.
  advance(GUARD_MS)
  press(app, "escape")
  await waitFor(() => app.picker === undefined, "the picker closed")
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends.length).toBe(1)
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
})

test("a paste's rest goes to the thread it began in when the window switches on to a third", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s3")
  await app.openSession("s2")
  await app.openSession("s1")
  for (const c of "abc") {
    app.input(char(c))
    advance(1)
  }
  await app.openSession("s2")
  advance(10)
  await app.openSession("s3")
  advance(10)
  app.input(key("enter"))
  advance(1)
  for (const c of "def") {
    app.input(char(c))
    advance(1)
  }
  advance(200)
  app.tick()
  expect(sends).toEqual([])
  expect(app.composer.text()).toBe("")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("abc\ndef")
})

test("a paste whose first two keys were held at a thread switch goes on in the thread it began in", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  for (const c of "ab") {
    app.input(char(c))
    advance(1)
  }
  await app.openSession("s2")
  advance(1)
  app.input(key("enter"))
  for (const c of "cd") {
    app.input(char(c))
    advance(1)
  }
  advance(200)
  app.tick()
  await Bun.sleep(5)
  expect(sends).toEqual([])
  expect(app.composer.text()).toBe("")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("ab\ncd")
})

test("a clipboard image read while a send fails does not attach to the message put back", async () => {
  const { app, sends, clip } = fake()
  let give: (bytes: Uint8Array) => void = () => {}
  clip.read = () => new Promise((resolve) => (give = resolve))
  await app.openSession("s1")
  type(app, "msg")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  press(app, ctrl("v"))
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "msg", "the draft back")
  give(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]))
  await Bun.sleep(5)
  expect(app.composer.text()).toBe("msg")
  expect(app.composer.images()).toEqual([])
})

test("a failed Claude command put back while a card is shown still goes to Claude after the card", async () => {
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "ls" }, at: 0 })
  app.changed()
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "/status", "the draft back")
  app.cards = []
  app.changed()
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(runs).toEqual([])
})

test("a recalled command's pick stays when a large paste starting with a space is its arguments", async () => {
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  press(app, "up")
  expect(app.composer.text()).toBe("/status")
  app.pasted(` ${"x".repeat(1001)}`)
  expect(app.composer.text()).toBe("/status[Pasted 1002 chars]")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(runs).toEqual([])
})

test("a new chat in place of a closed thread does not overtake a thread the user picked before", async () => {
  const { app, end, hold, held } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const pick = app.openSession("s2")
  await waitFor(() => held.opens.length === 1, "the pick")
  end("s1")
  hold.holdOpen = false
  held.opens[0]!()
  await pick
  await Bun.sleep(5)
  expect(app.session?.session_id).toBe("s2")
  expect(notices(app).some((n) => n.includes("This is a new chat"))).toBe(false)
})

test("a reconnect's new chat does not overtake a thread the user picked while the old one failed to open", async () => {
  const { app, end, hold, held } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  end("s1", false)
  app.lost()
  hold.holdOpen = true
  const back = app.reconnected()
  await waitFor(() => held.opens.length === 1, "the reconnect")
  const pick = app.openSession("s2")
  await waitFor(() => held.opens.length === 2, "the pick")
  hold.holdOpen = false
  held.opens[1]!()
  await pick
  held.opens[0]!()
  await back
  expect(app.session?.session_id).toBe("s2")
})

test("a kept draft recalled into an approval's input and sent as invalid JSON stays, image and all", async () => {
  const { app, end, advance } = fake()
  await app.openSession("s1")
  type(app, "kept")
  app.composer.attach(png("KEPT"))
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "ls" }, at: 0 })
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  app.composer.clear()
  press(app, "up")
  expect(app.composer.text()).toBe("kept[Image #1]")
  advance(GUARD_MS)
  press(app, "enter")
  expect(notices(app).some((n) => n.includes("not valid JSON"))).toBe(true)
  expect(app.composer.text()).toBe("kept[Image #1]")
  expect(app.composer.images()).toEqual([png("KEPT")])
  expect(app.draft()).toContain("kept[Image #1]")
})

test("a failed send whose images recall dropped meanwhile is in recall once", async () => {
  const { app, sends, end } = fake()
  await app.openSession("s1")
  type(app, "first")
  app.composer.attach(png("FIRST"))
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  for (let i = 0; i < 5; i++) {
    type(app, `more ${i}`)
    app.composer.attach(png(`M${i}`))
    press(app, "enter")
    await waitFor(() => sends.length === i + 2, "a send")
    sends[i + 1]!.settle()
  }
  await app.openSession("s2")
  sends[0]!.settle(new Error("connection lost"))
  await Bun.sleep(5)
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  expect(app.composer.recallSize().messages).toBe(6)
})

test("a sent message recalled with Up stays sent history when an approval's input edit is cancelled", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s1")
  type(app, "already sent")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  press(app, "up")
  expect(app.composer.text()).toBe("already sent")
  app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "ls" }, at: 0 })
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  // The exit print while it is edited: the message recalled is sent already.
  expect(app.draft()).toBe("")
  press(app, "escape")
  expect(app.composer.text()).toBe("already sent")
  expect(app.composer.recalling()).toBe(true)
  expect(app.draft()).toBe("")
  await app.openSession("s2")
  await app.openSession("s1")
  expect(app.composer.text()).toBe("")
})

const approval = () => ({ kind: "approval" as const, requestId: "r1", tool: "Bash", input: { command: "ls" }, at: 0 })

test("typing on after a thread switch goes to the thread shown, and its Enter sends it", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  app.input(char("x"))
  await app.openSession("s2")
  // One key at a time, 60 to 120 ms apart, the timer ticking held keys in.
  // The first, right after the switch, may be a paste's rest: it goes with it.
  const keys = [[40, char("h")], [60, char("i")], [120, char("!")], [90, char("!")], [100, key("enter")]] as const
  for (const [gap, k] of keys) {
    advance(gap)
    app.tick()
    app.input(k)
  }
  advance(1000)
  app.tick()
  await waitFor(() => sends.length === 1, "the send")
  expect(sends[0]!.request).toMatchObject({ session_id: "s2", text: "i!!" })
  await app.openSession("s1")
  expect(app.composer.text()).toBe("xh")
})

test("one or two keys of a paste held at a thread switch do not answer the approval of the thread left", async () => {
  for (const first of ["y", "yy"]) {
    const { app, approvals, advance } = fake()
    await app.openSession("s2")
    await app.openSession("s1")
    app.cards.push(approval())
    app.changed()
    advance(GUARD_MS)
    for (const c of first) app.input(char(c))
    await app.openSession("s2")
    for (const c of "es") app.input(char(c))
    advance(200)
    app.tick()
    await Bun.sleep(5)
    expect(approvals).toEqual([])
    expect(app.composer.text()).toBe("")
  }
})

test("the rest of a paste into an approval's input stays out of the chat draft when the window comes back during it", async () => {
  const { app, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  type(app, "chat draft")
  app.cards.push(approval())
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  for (const c of "abc") app.input(char(c))
  await app.openSession("s2")
  await app.openSession("s1")
  advance(10)
  for (const c of "def") app.input(char(c))
  advance(200)
  app.tick()
  expect(app.composer.text()).toBe("chat draft")
})

test("clearing an approval's input keeps the hidden draft's command pick", async () => {
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  type(app, "now")
  app.cards.push(approval())
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  press(app, ctrl("a"))
  while (!app.composer.isEmpty()) press(app, "backspace")
  press(app, char("x"))
  press(app, "backspace")
  app.pasted("{}")
  press(app, "escape")
  expect(app.composer.text()).toBe("/status now")
  app.cards = []
  app.changed()
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(runs).toEqual([])
})

test("a draft put back while a card hides the / menu gets the row typing it would highlight once the card goes", async () => {
  const { app, runs, advance, commandsFor, hold, held } = fake()
  const both: Command[] = [
    { name: "deploy-prod", description: "", source: "script", runs: true },
    { name: "deploy", description: "", source: "user", runs: true },
  ]
  commandsFor.s1 = both
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/deploy")
  await app.openSession("s2")
  hold.holdCommands = true
  await app.openSession("s1")
  app.cards.push(approval())
  app.changed()
  held.commands.splice(0).forEach((reply) => reply())
  await waitFor(() => app.commands.length === 2, "s1's commands")
  app.cards = []
  app.changed()
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => runs.length === 1, "the command")
  expect(runs[0]).toMatchObject({ name: "deploy" })
})

test("text typed while a picked thread opens goes to that thread", async () => {
  const { app, hold, held } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  type(app, "for s2")
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).toBe("for s2")
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.text()).toBe("")
})

test("a draft put back and sent leaves no guard for the input's next return to bring back", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s1")
  type(app, "first")
  await app.openSession("s2")
  await app.openSession("s1")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  press(app, ctrl("r"))
  await waitFor(() => app.picker !== undefined, "the chat picker")
  press(app, "escape")
  await waitFor(() => app.picker === undefined, "the picker closed")
  press(app, "up")
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
})

test("the rest of a paste into a chat closed during it joins the draft kept for it", async () => {
  const { app, advance } = fake()
  await app.openSession("s2")
  await app.open()
  for (const c of "abc") {
    app.input(char(c))
    advance(1)
  }
  await app.openSession("s2")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread")), "the notice")
  advance(10)
  for (const c of "def") {
    app.input(char(c))
    advance(1)
  }
  advance(200)
  app.tick()
  expect(app.composer.text()).toBe("")
  expect(app.draft()).toBe("[/w/new1]\nabcdef")
  press(app, "up")
  expect(app.composer.text()).toBe("abcdef")
})

test("a bare / command put back and sent again from the menu is in recall once", async () => {
  const { app, sends, advance, commandsFor, hold } = fake()
  commandsFor.s1 = [{ name: "status", description: "", source: "user", runs: false }]
  hold.unhandled = true
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 1, "the commands")
  type(app, "/status")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "/status", "the draft back")
  advance(GUARD_MS)
  expect(app.menu()).toBeDefined()
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(app.composer.recallSize().messages).toBe(1)
})

test("a failed send put back while a picked thread opens stays with its own thread", async () => {
  for (const failFirst of [true, false]) {
    const { app, sends, hold, held, advance } = fake()
    await app.openSession("s2")
    await app.openSession("s1")
    type(app, "for s1 only")
    app.composer.attach({ media_type: "image/png", data: "AAAA" })
    press(app, "enter")
    await waitFor(() => sends.length === 1, "the send")
    hold.holdOpen = true
    const opening = app.openSession("s2")
    if (failFirst) {
      sends[0]!.settle(new Error("connection lost"))
      await Bun.sleep(5)
      // It waits for the thread asked for: what is typed meanwhile is for that one.
      expect(app.composer.text()).toBe("")
      held.opens.shift()!()
      await opening
    } else {
      held.opens.shift()!()
      await opening
      sends[0]!.settle(new Error("connection lost"))
      await Bun.sleep(5)
    }
    expect(app.session?.session_id).toBe("s2")
    expect(app.composer.text()).toBe("")
    advance(GUARD_MS)
    press(app, "enter")
    await Bun.sleep(5)
    expect(sends.length).toBe(1)
    hold.holdOpen = false
    await app.openSession("s1")
    expect(app.composer.text()).toContain("for s1 only")
    expect(app.composer.images()).toEqual([{ media_type: "image/png", data: "AAAA" }])
  }
})

test("Enter while a picked thread opens sends nothing until it is shown", async () => {
  const { app, sends, hold, held, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  type(app, "for s2")
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends).toEqual([])
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).toBe("for s2")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(sends[0]!.request).toMatchObject({ session_id: "s2", text: "for s2" })
})

test("a paste into an approval's input stays out of the chat draft when a new chat replaces the thread", async () => {
  const { app, advance, end } = fake()
  await app.openSession("s1")
  type(app, "chat draft")
  app.cards.push(approval())
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  for (const c of "abc") app.input(char(c))
  end("s1")
  await waitFor(() => app.session?.session_id === "new1", "the new chat")
  advance(10)
  for (const c of "def") app.input(char(c))
  advance(200)
  app.tick()
  expect(app.composer.text()).toBe("chat draft")
})

test("a failed command picked for Claude still goes to Claude after typing a space and deleting it", async () => {
  const { app, sends, runs, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "/status", "the draft back")
  advance(GUARD_MS)
  type(app, " ")
  press(app, "backspace")
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(runs).toEqual([])
})

test("the / menu's highlight moved off a command picked for Claude stays where it was moved when the list comes", async () => {
  const { app, sends, runs, advance, hold, held } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle(new Error("connection lost"))
  await waitFor(() => app.composer.text() === "/status", "the draft back")
  hold.holdCommands = true
  const refresh = app.refreshCommands()
  advance(GUARD_MS)
  press(app, "up")
  held.commands.splice(0).forEach((reply) => reply())
  await refresh
  press(app, "enter")
  await waitFor(() => runs.length === 1, "the plugin's command")
  expect(sends.length).toBe(1)
})

test("a clipboard image read while another thread is asked for attaches to neither", async () => {
  const { app, clip, hold, held } = fake()
  let give: (bytes: Uint8Array) => void = () => {}
  clip.read = () => new Promise((resolve) => (give = resolve))
  await app.openSession("s2")
  await app.openSession("s1")
  press(app, ctrl("v"))
  hold.holdOpen = true
  const opening = app.openSession("s2")
  give(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]))
  await Bun.sleep(5)
  held.opens.shift()!()
  await opening
  expect(app.composer.images()).toEqual([])
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.images()).toEqual([])
})

test("editing a recalled message while another thread opens keeps it with the thread it was recalled in", async () => {
  const { app, sends, hold, held, advance } = fake()
  await app.openSession("s2")
  type(app, "s2 draft")
  await app.openSession("s1")
  type(app, "hello")
  app.composer.attach(png("HI"))
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  advance(GUARD_MS)
  press(app, "up")
  expect(app.composer.text()).toBe("hello[Image #1]")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  type(app, "x")
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).toBe("s2 draft")
  expect(notices(app).some((n) => n.includes("holds another"))).toBe(false)
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.text()).toBe("hello[Image #1]x")
})

test("what is typed for a thread that does not open is not sent to the one shown", async () => {
  const { app, sends, hold, held, end, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  end("s2", false)
  hold.holdOpen = true
  const opening = app.openSession("s2").catch(() => {})
  type(app, "for s2")
  held.opens.shift()!()
  await opening
  expect(app.session?.session_id).toBe("s1")
  expect(app.composer.text()).toBe("")
  expect(notices(app).some((n) => n.includes("did not open") && n.includes("for s2"))).toBe(true)
  advance(GUARD_MS)
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends).toEqual([])
  press(app, "up")
  expect(app.composer.text()).toBe("for s2")
})

test("what is typed for a thread that is gone does not go to the new chat opened in its place", async () => {
  const { app, hold, held, end } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  end("s2", false)
  hold.redirect = true
  hold.holdOpen = true
  const opening = app.openSession("s2")
  type(app, "for s2")
  held.opens.shift()!()
  await opening
  expect(app.session?.session_id).toBe("new1")
  expect(app.composer.text()).toBe("")
  expect(notices(app).some((n) => n.includes("in place of the one asked for") && n.includes("for s2"))).toBe(true)
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.text()).toBe("")
  expect(app.draft()).toBe("[/w/s2]\nfor s2")
})

test("the / menu does not complete to the thread left's commands while another opens", async () => {
  const { app, hold, held, commandsFor } = fake()
  commandsFor.s1 = [{ name: "deploy-prod", description: "", source: "user", runs: false }]
  await app.openSession("s2")
  await app.openSession("s1")
  await waitFor(() => app.commands.some((c) => c.name === "deploy-prod"), "the commands")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  type(app, "/deploy")
  press(app, "enter")
  press(app, "tab")
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).toBe("/deploy")
})

test("a file dropped while another thread opens keeps its whole path", async () => {
  const { app, hold, held, cwds } = fake()
  const dir = mkdtempSync(join(tmpdir(), "h7-drop-"))
  writeFileSync(join(dir, "a.txt"), "a")
  cwds.s1 = dir
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  app.pasted(join(dir, "a.txt"))
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).not.toBe("@a.txt ")
  expect(app.composer.text()).toContain("a.txt")
  expect(app.composer.text().length).toBeGreaterThan("@a.txt ".length)
  rmSync(dir, { recursive: true, force: true })
})

test("the rest of a paste into a thread shown again keeps its put back draft's guard", async () => {
  const { app, sends, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  for (const c of "abc") {
    app.input(char(c))
    advance(1)
  }
  await app.openSession("s2")
  await app.openSession("s1")
  advance(10)
  for (const c of "def") {
    app.input(char(c))
    advance(1)
  }
  advance(200)
  app.tick()
  expect(app.composer.text()).toBe("abcdef")
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends).toEqual([])
})

test("a closed thread's kept draft recalled and edited back is printed once after a switch", async () => {
  const { app } = fake()
  await app.openSession("s2")
  await app.open()
  type(app, "kept")
  await app.openSession("s2")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread")), "the notice")
  press(app, "up")
  expect(app.composer.text()).toBe("kept")
  press(app, "backspace")
  type(app, "t")
  await app.openSession("s1")
  expect(app.draft()).toBe("[/w/s2]\nkept")
})

test("a thread shown again keeps what the replay showed of an answer when it goes on live", async () => {
  const { app, transcripts, emit, busy } = fake()
  busy.add("s1")
  transcripts.s1 = [user("hi"), { kind: "text_delta", text: "x".repeat(400) }]
  await app.openSession("s1")
  emit("s1", { kind: "text_delta", text: "y" })
  const last = app.transcript.items[app.transcript.items.length - 1]!
  expect(last.kind).toBe("assistant")
  const shown = app.shownText(last as Extract<typeof last, { kind: "assistant" }>)
  expect((shown ?? "x".repeat(401)).length).toBeGreaterThanOrEqual(400)
})

test("what is typed for a thread asked for goes aside when another is asked for before it opens", async () => {
  const { app, hold, held, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s3")
  await app.openSession("s1")
  hold.holdOpen = true
  const first = app.openSession("s2")
  type(app, "for s2")
  app.composer.attach(png("S2"))
  const second = app.openSession("s3")
  held.opens.shift()!()
  held.opens.shift()!()
  await first
  await second
  expect(app.session?.session_id).toBe("s3")
  expect(app.composer.text()).toBe("")
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.text()).toBe("")
  expect(app.composer.images()).toEqual([])
  expect(notices(app).some((n) => n.includes("before it opened") && n.includes("for s2"))).toBe(true)
  advance(GUARD_MS)
  press(app, "up")
  expect(app.composer.text()).toBe("for s2[Image #1]")
  expect(app.composer.images()).toEqual([png("S2")])
})

test("what is typed for a thread asked for twice before it opens goes to it", async () => {
  const { app, hold, held } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const first = app.openSession("s2")
  type(app, "for s2")
  const second = app.openSession("s2")
  // One attach: a second would be one to the thread the server has the window on already.
  expect(held.opens.length).toBe(1)
  held.opens.shift()!()
  await first
  await second
  expect(app.composer.text()).toBe("for s2")
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.text()).toBe("")
})

test("a clipboard image read while a thread that does not open is asked for attaches to neither", async () => {
  const { app, clip, hold, held, end } = fake()
  let give: (bytes: Uint8Array) => void = () => {}
  clip.read = () => new Promise((resolve) => (give = resolve))
  await app.openSession("s2")
  await app.openSession("s1")
  end("s2", false)
  hold.holdOpen = true
  const opening = app.openSession("s2").catch(() => {})
  press(app, ctrl("v"))
  held.opens.shift()!()
  await opening
  give(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]))
  await Bun.sleep(5)
  expect(app.session?.session_id).toBe("s1")
  expect(app.composer.images()).toEqual([])
})

test("the rest of a console paste for a thread that does not open goes aside with its start", async () => {
  for (const redirect of [false, true]) {
    const { app, sends, hold, held, end, advance } = fake()
    await app.openSession("s2")
    await app.openSession("s1")
    end("s2", false)
    hold.redirect = redirect
    hold.holdOpen = true
    const opening = app.openSession("s2").catch(() => {})
    for (const c of "abc") {
      app.input(char(c))
      advance(1)
    }
    held.opens.shift()!()
    await opening
    expect(app.session?.session_id).toBe(redirect ? "new1" : "s1")
    app.input(char("d"))
    advance(1)
    app.input(key("enter"))
    advance(1)
    for (const c of "ef") {
      app.input(char(c))
      advance(1)
    }
    advance(200)
    app.tick()
    await Bun.sleep(5)
    expect(sends).toEqual([])
    expect(app.composer.text()).toBe("")
    advance(GUARD_MS)
    press(app, "up")
    expect(app.composer.text()).toBe("abcd\nef")
  }
})

test("text a script puts in the input while another thread opens stays with the thread it was put in", async () => {
  const { app, hold, held, ui } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  ui({ type: "ui", ui_id: "dispatch", session_id: "s1", piece: { kind: "action", name: "compose", arg: "/dispatch edit A" } })
  expect(app.composer.text()).toBe("/dispatch edit A")
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).toBe("")
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.text()).toBe("/dispatch edit A")
})

test("a paste typed for a thread that opens on an approval goes into its input, not the card", async () => {
  const { app, approvals, hold, held, busy, transcripts, advance } = fake()
  await app.openSession("s2")
  type(app, "s2 kept")
  await app.openSession("s1")
  busy.add("s2")
  transcripts.s2 = [user("go"), { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } } as Event]
  hold.holdOpen = true
  const opening = app.openSession("s2")
  for (const c of "yes") {
    app.input(char(c))
    advance(1)
  }
  held.opens.shift()!()
  await opening
  expect(app.cards.length).toBe(1)
  for (const c of "no") {
    app.input(char(c))
    advance(1)
  }
  advance(200)
  app.tick()
  await Bun.sleep(5)
  expect(approvals).toEqual([])
  expect(app.composer.text()).toBe("yesno")
  expect(app.draft()).toContain("s2 kept")
})

test("a tool's output missing from a replay of the stored log is not new below", async () => {
  const { app, transcripts } = fake()
  const calls: Event[] = [
    ...Array.from({ length: 30 }, (_, i) => user(`line ${i}`)),
    { kind: "tool_call", id: "a", name: "Bash", input: { command: "a" } } as Event,
  ]
  const done: Event = { kind: "tool_result", id: "a", output: "out", is_error: false } as Event
  transcripts.s1 = [...calls, { kind: "tool_output", id: "a", text: "out\n" } as Event, done]
  await app.openSession("s1")
  app.scroll.window(100, 10, app.transcript.changes)
  app.scroll.by(-30)
  await app.openSession("s2")
  // Gone dormant: replayed from the stored log, which keeps no output events.
  transcripts.s1 = [...calls, done]
  await app.openSession("s1")
  app.scroll.window(100, 10, app.transcript.changes)
  expect(app.scroll.newBelow).toBe(false)
})

test("a command list that comes while the @ list is open keeps the file highlighted", async () => {
  const { app, cwds } = fake()
  const dir = mkdtempSync(join(tmpdir(), "h7-at-"))
  for (const name of ["a1.txt", "a2.txt", "a3.txt"]) writeFileSync(join(dir, name), "a")
  cwds.s1 = dir
  await app.openSession("s1")
  await waitFor(() => app.commands.length > 0, "the commands")
  type(app, "see @a")
  const files = app.mentions()!
  expect(files.length).toBe(3)
  press(app, "down")
  await app.refreshCommands()
  press(app, "tab")
  expect(app.composer.text()).toBe(`see @${files[1]} `)
  rmSync(dir, { recursive: true, force: true })
})

test("a recalled command picked for Claude still goes to Claude after Backspace opens the menu", async () => {
  const { app, sends, runs, end, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length > 0, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  advance(GUARD_MS)
  press(app, "up")
  expect(app.composer.text()).toBe("/status ")
  press(app, "backspace")
  expect(app.composer.text()).toBe("/status")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  expect(sends[0]!.request).toMatchObject({ text: "/status" })
  expect(runs).toEqual([])
})

test("a closed thread's kept draft recalled, edited back and closed again is kept once", async () => {
  const { app, sends, end, advance } = fake()
  await app.openSession("s2")
  type(app, "first")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  type(app, "kept")
  app.composer.attach(png("K"))
  await app.openSession("s1")
  end("s2")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread")), "the notice")
  advance(GUARD_MS)
  press(app, "up")
  expect(app.composer.text()).toBe("kept[Image #1]")
  type(app, "x")
  press(app, "backspace")
  expect(app.composer.text()).toBe("kept[Image #1]")
  await app.openSession("s3")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the second notice")
  advance(GUARD_MS)
  press(app, "up")
  expect(app.composer.text()).toBe("kept[Image #1]")
  press(app, "up")
  expect(app.composer.text()).toBe("first")
})

test("typing in the thread shown after a thread failed to open stays there when it is asked for again", async () => {
  const { app, hold, held, end, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  end("s2", false)
  hold.holdOpen = true
  const failed = app.openSession("s2").catch(() => {})
  held.opens.shift()!()
  await failed
  expect(app.session?.session_id).toBe("s1")
  type(app, "for s1")
  app.composer.attach(png("S1"))
  hold.holdOpen = false
  hold.redirect = true
  await app.openSession("s2")
  expect(app.session?.session_id).toBe("new1")
  expect(app.composer.text()).toBe("")
  expect(app.composer.images()).toEqual([])
  await app.openSession("s1")
  advance(GUARD_MS)
  expect(app.composer.text()).toBe("for s1[Image #1]")
  expect(app.composer.images()).toEqual([png("S1")])
})

test("a console paste typed while another thread opens does not answer the left thread's approval", async () => {
  const { app, approvals, hold, held, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  app.cards.push(approval())
  app.changed()
  advance(GUARD_MS)
  hold.holdOpen = true
  const opening = app.openSession("s2")
  for (const c of "yes") {
    app.input(char(c))
    advance(1)
  }
  held.opens.shift()!()
  await opening
  advance(200)
  app.tick()
  await Bun.sleep(5)
  expect(approvals).toEqual([])
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("yes")
})

test("a file dropped as keys while another thread opens is named from that thread's folder", async () => {
  const { app, hold, held, cwds, advance } = fake()
  const dir = mkdtempSync(join(tmpdir(), "h7-drop-"))
  writeFileSync(join(dir, "a.txt"), "a")
  cwds.s1 = dir
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  for (const c of join(dir, "a.txt")) {
    app.input(char(c))
    advance(1)
  }
  held.opens.shift()!()
  await opening
  advance(200)
  app.tick()
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).not.toBe("@a.txt ")
  expect(app.composer.text()).toContain("a.txt")
  rmSync(dir, { recursive: true, force: true })
})

test("keys typed while another thread opens do not answer the shown thread's approval", async () => {
  const { app, approvals, hold, held, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  app.cards.push(approval())
  app.changed()
  advance(GUARD_MS)
  hold.holdOpen = true
  const opening = app.openSession("s2")
  press(app, char("y"))
  press(app, "enter")
  press(app, "escape")
  await Bun.sleep(5)
  expect(approvals).toEqual([])
  expect(app.cards.length).toBe(1)
  held.opens.shift()!()
  await opening
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("y")
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.text()).toBe("")
  expect(approvals).toEqual([])
})

test("the rest of a console paste that comes while its thread opens again keeps that thread's draft", async () => {
  const { app, hold, held, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  type(app, "draft ")
  for (const c of "abc") {
    app.input(char(c))
    advance(1)
  }
  await app.openSession("s2")
  hold.holdOpen = true
  const opening = app.openSession("s1")
  advance(10)
  for (const c of "def") {
    app.input(char(c))
    advance(1)
  }
  held.opens.shift()!()
  await opening
  advance(200)
  app.tick()
  expect(app.session?.session_id).toBe("s1")
  expect(app.composer.text()).toBe("draft abcdef")
  hold.holdOpen = false
  await app.openSession("s2")
  expect(app.composer.text()).toBe("")
})

test("a thread asked for twice before it opens shows its transcript and where it was scrolled", async () => {
  const { app, transcripts, hold, held } = fake()
  transcripts.s2 = Array.from({ length: 50 }, (_, i) => user(`line ${i}`))
  await app.openSession("s2")
  app.scroll.window(100, 10)
  app.scroll.by(-30)
  expect(app.scroll.window(100, 10)).toBe(60)
  await app.openSession("s1")
  hold.holdOpen = true
  const first = app.openSession("s2")
  const second = app.openSession("s2")
  while (held.opens.length > 0) held.opens.shift()!()
  await first
  await second
  expect(app.session?.session_id).toBe("s2")
  expect(app.transcript.items.filter((item) => item.kind === "user").length).toBe(50)
  expect(app.scroll.window(100, 10)).toBe(60)
})

test("a failed send goes back to its own thread when text for the thread asked for was typed first", async () => {
  for (const opens of [true, false]) {
    const { app, sends, hold, held, end, advance } = fake()
    await app.openSession("s2")
    await app.openSession("s1")
    type(app, "for s1 only")
    press(app, "enter")
    await waitFor(() => sends.length === 1, "the send")
    if (!opens) end("s2", false)
    hold.holdOpen = true
    const opening = app.openSession("s2").catch(() => {})
    type(app, "for s2")
    sends[0]!.settle(new Error("connection lost"))
    await Bun.sleep(5)
    held.opens.shift()!()
    await opening
    await Bun.sleep(5)
    advance(GUARD_MS)
    if (opens) {
      expect(app.session?.session_id).toBe("s2")
      expect(app.composer.text()).toBe("for s2")
      hold.holdOpen = false
      await app.openSession("s1")
      expect(app.composer.text()).toBe("for s1 only")
    } else {
      expect(app.session?.session_id).toBe("s1")
      expect(app.composer.text()).toBe("for s1 only")
      expect(notices(app).some((n) => n.includes("did not open") && n.includes("for s2"))).toBe(true)
    }
  }
})

test("what is set aside for a thread that did not open is named by the thread, not its id", async () => {
  const { app, hold, held, end } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  end("s2", false)
  hold.holdOpen = true
  const opening = app.openSession("s2").catch(() => {})
  type(app, "for s2")
  held.opens.shift()!()
  await opening
  expect(app.draft()).toBe("[/w/s2]\nfor s2")
})

test("a recalled command picked for Claude set aside when a thread does not open still goes to Claude", async () => {
  const { app, sends, runs, hold, held, end, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  end("s2", false)
  hold.holdOpen = true
  const opening = app.openSession("s2").catch(() => {})
  press(app, "up")
  expect(app.composer.text()).toBe("/status")
  type(app, " now")
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).toBe("")
  advance(GUARD_MS)
  press(app, "up")
  expect(app.composer.text()).toBe("/status now")
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(sends[1]!.request).toMatchObject({ text: "/status now" })
  expect(runs).toEqual([])
})

test("a key typed while a thread opens holds the card's guard if the thread does not open", async () => {
  const { app, approvals, hold, held, end, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  app.cards.push(approval())
  app.changed()
  advance(GUARD_MS)
  end("s2", false)
  hold.holdOpen = true
  const opening = app.openSession("s2").catch(() => {})
  press(app, char("x"))
  held.opens.shift()!()
  await opening
  expect(app.session?.session_id).toBe("s1")
  advance(40)
  press(app, "enter")
  await Bun.sleep(5)
  expect(approvals).toEqual([])
  expect(app.guardLeft()).toBeGreaterThan(0)
})

test("keys and pastes while a thread opens leave the shown thread's draft under its card alone", async () => {
  const { app, hold, held } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  type(app, "mine")
  app.composer.attach(png("M"))
  app.cards.push(approval())
  app.changed()
  hold.holdOpen = true
  const opening = app.openSession("s2")
  press(app, "backspace")
  press(app, "backspace")
  press(app, char("z"))
  app.paste("pasted")
  held.opens.shift()!()
  await opening
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("")
  hold.holdOpen = false
  await app.openSession("s1")
  expect(app.composer.text()).toBe("mine[Image #1]")
  expect(app.composer.images()).toEqual([png("M")])
})

test("a send that fails while another thread opens does not take in what is typed for that thread", async () => {
  for (const opens of [true, false]) {
    const { app, sends, hold, held, end, advance } = fake()
    await app.openSession("s2")
    await app.openSession("s1")
    type(app, "for s1 only")
    press(app, "enter")
    await waitFor(() => sends.length === 1, "the send")
    if (!opens) end("s2", false)
    hold.holdOpen = true
    const opening = app.openSession("s2").catch(() => {})
    sends[0]!.settle(new Error("connection lost"))
    await Bun.sleep(5)
    expect(app.composer.text()).toBe("")
    type(app, "for s2")
    app.composer.attach(png("S2"))
    held.opens.shift()!()
    await opening
    await Bun.sleep(5)
    advance(GUARD_MS)
    if (opens) {
      expect(app.session?.session_id).toBe("s2")
      expect(app.composer.text()).toBe("for s2[Image #1]")
      hold.holdOpen = false
      await app.openSession("s1")
      expect(app.composer.text()).toBe("for s1 only")
      expect(app.composer.images()).toEqual([])
    } else {
      expect(app.session?.session_id).toBe("s1")
      expect(app.composer.text()).toBe("for s1 only")
      expect(app.composer.images()).toEqual([])
      expect(notices(app).some((n) => n.includes("did not open") && n.includes("for s2"))).toBe(true)
    }
  }
})

test("a thread asked for by chat id, then by its id, before it opens shows its transcript, pieces and where it was scrolled", async () => {
  const { app, transcripts, hold, held, emit, ui } = fake()
  transcripts.s2 = Array.from({ length: 50 }, (_, i) => user(`line ${i}`))
  await app.loadUi()
  await app.openSession("s2")
  app.scroll.window(100, 10)
  app.scroll.by(-30)
  await app.openSession("s1")
  hold.holdOpen = true
  const first = app.open("c-s2")
  const second = app.openSession("s2")
  await waitFor(() => held.opens.length === 2, "both opens")
  held.opens.shift()!()
  await first
  // What comes for it before the second reply is shown too: events and the scripts' pieces.
  emit("s2", user("line 50"))
  ui({ type: "ui", ui_id: "u1", session_id: "s2", piece: { kind: "status", key: "k", text: "on" } })
  ui({ type: "ui", ui_id: "u2", session_id: "s2", piece: { kind: "panel", key: "p", title: "P", lines: [[{ text: "x" }]] } })
  held.opens.shift()!()
  await second
  expect(app.session?.session_id).toBe("s2")
  expect(app.transcript.items.filter((item) => item.kind === "user").length).toBe(51)
  expect(app.scroll.window(100, 10)).toBe(60)
  expect(app.segments.has("k")).toBe(true)
  expect(app.panels.has("p")).toBe(true)
})

test("a stored chat asked for twice before it opens keeps what was typed for it", async () => {
  const { app, hold, held } = fake()
  await app.loadUi()
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const first = app.open("c-s2")
  await waitFor(() => held.opens.length === 1, "the open")
  type(app, "for s2")
  const second = app.open("c-s2")
  await Bun.sleep(5)
  expect(held.opens.length).toBe(1)
  held.opens.shift()!()
  await first
  await second
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("for s2")
  expect(notices(app)).toEqual([])
})

test("a script's text in the input while a thread opens keeps what was typed for that thread", async () => {
  const { app, hold, held, ui, clip } = fake()
  let give: (bytes: Uint8Array) => void = () => {}
  clip.read = () => new Promise((resolve) => (give = resolve))
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  type(app, "for s2")
  press(app, ctrl("v"))
  ui({ type: "ui", ui_id: "dispatch", session_id: "s1", piece: { kind: "action", name: "compose", arg: "/dispatch edit A" } })
  expect(app.composer.text()).toBe("/dispatch edit A")
  expect(notices(app).some((n) => n.includes("for s2"))).toBe(true)
  give(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]))
  await Bun.sleep(5)
  expect(app.composer.images()).toEqual([])
  held.opens.shift()!()
  await opening
  expect(app.draft()).toContain("for s2")
})

test("a failed Claude command put back while its thread opens again still goes to Claude", async () => {
  const { app, sends, runs, hold, held, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  hold.holdOpen = true
  const opening = app.openSession("s1")
  sends[0]!.settle(new Error("connection lost"))
  await Bun.sleep(5)
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).toBe("/status")
  advance(GUARD_MS)
  press(app, "enter")
  await waitFor(() => sends.length === 2, "the second send")
  expect(runs).toEqual([])
})

test("a command list that comes after the highlight moved off a recalled pick keeps the move", async () => {
  const { app, sends, runs, end, advance } = fake()
  await app.openSession("s1")
  await waitFor(() => app.commands.length > 0, "the commands")
  type(app, "/status")
  press(app, "down")
  press(app, "tab")
  await app.openSession("s2")
  end("s1")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread (/w/s1)")), "the notice")
  advance(GUARD_MS)
  press(app, "up")
  press(app, "backspace")
  expect(app.composer.text()).toBe("/status")
  press(app, "up")
  await app.refreshCommands()
  press(app, "enter")
  await waitFor(() => runs.length === 1, "the plugin's command")
  expect(sends).toEqual([])
})

test("a recalled kept draft set aside is printed once", async () => {
  const { app, sends, hold, held, end, advance } = fake()
  await app.openSession("s3")
  await app.openSession("s2")
  type(app, "first")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  type(app, "kept")
  await app.openSession("s1")
  end("s2")
  await waitFor(() => notices(app).some((n) => n.includes("closed thread")), "the notice")
  advance(GUARD_MS)
  end("s3", false)
  hold.holdOpen = true
  const opening = app.openSession("s3").catch(() => {})
  press(app, "up")
  type(app, "x")
  press(app, "backspace")
  expect(app.composer.text()).toBe("kept")
  held.opens.shift()!()
  await opening
  expect(app.composer.text()).toBe("")
  expect(app.draft().split("kept").length - 1).toBe(1)
})

test("Ctrl+C copying a selection lets the chat follow again, also after a switch", async () => {
  const { app } = fake()
  await app.openSession("s1")
  app.scroll.hold()
  app.selection = { text: () => "some text", clear: () => {}, copy: () => true }
  press(app, ctrl("c"))
  await app.openSession("s2")
  await app.openSession("s1")
  expect(app.scroll.following).toBe(true)
})

test("a notice of the window's own after a streaming answer does not stop it showing as it is written", async () => {
  const { app, emit, busy, transcripts } = fake()
  await app.openSession("s2")
  busy.add("s1")
  await app.openSession("s1")
  const hello = { kind: "text_delta", text: "Hello" } as Event
  emit("s1", hello)
  transcripts.s1 = [hello]
  app.notice("a note", "warn")
  await app.openSession("s2")
  await app.openSession("s1")
  expect(app.transcript.items.map((item) => item.kind)).toEqual(["assistant", "notice"])
  emit("s1", { kind: "text_delta", text: " there" } as Event)
  expect(app.activity()).toBe("Writing")
})

test("a sent message recalled while a thread opens that does not open is not left to send to the thread shown", async () => {
  const { app, sends, hold, held, end, advance } = fake()
  await app.openSession("s2")
  type(app, "for s2")
  app.composer.attach(png("S2"))
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  await app.openSession("s1")
  end("s2", false)
  hold.holdOpen = true
  const opening = app.openSession("s2").catch(() => {})
  press(app, "up")
  expect(app.composer.text()).toBe("for s2[Image #1]")
  held.opens.shift()!()
  await opening
  expect(app.session?.session_id).toBe("s1")
  expect(app.composer.text()).toBe("")
  advance(GUARD_MS)
  press(app, "enter")
  await Bun.sleep(5)
  expect(sends.length).toBe(1)
  // Still in history.
  press(app, "up")
  expect(app.composer.text()).toBe("for s2[Image #1]")
})

test("a card of another thread with the same request id waits out its guard", async () => {
  const { app, transcripts, busy, advance } = fake()
  const ask = (command: string): Event => ({ kind: "approval_needed", request_id: "1", tool: "Bash", input: { command } })
  transcripts.s1 = [ask("ls")]
  transcripts.s2 = [ask("rm -rf build")]
  busy.add("s1")
  busy.add("s2")
  await app.openSession("s1")
  advance(GUARD_MS)
  expect(app.guardLeft()).toBe(0)
  await app.openSession("s2")
  expect(app.cards.length).toBe(1)
  expect(app.guardLeft()).toBeGreaterThan(0)
})

test("an approval's input being edited is not answered while a thread opens", async () => {
  const { app, approvals, hold, held, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  app.cards.push(approval())
  app.changed()
  advance(GUARD_MS)
  press(app, char("e"))
  expect(app.editing).toBe("r1")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  advance(GUARD_MS)
  press(app, "enter")
  await Bun.sleep(5)
  expect(approvals).toEqual([])
  held.opens.shift()!()
  await opening
})

test("a thread that does not open after one it overtook leaves the connection on the thread shown", async () => {
  const { app, hold, held, end, opens, emit } = fake()
  await app.openSession("s3")
  await app.openSession("s2")
  await app.openSession("s1")
  end("s3", false)
  hold.holdOpen = true
  const b = app.openSession("s2").catch(() => {})
  const c = app.openSession("s3").catch(() => {})
  await waitFor(() => held.opens.length === 2, "both opens")
  hold.holdOpen = false
  held.opens.shift()!()
  held.opens.shift()!()
  await b
  await c
  await waitFor(() => opens.at(-1) === "s1", "the shown thread asked for again")
  await Bun.sleep(5)
  expect(app.session?.session_id).toBe("s1")
  emit("s1", user("live"))
  expect(app.transcript.items.some((item) => item.kind === "user" && item.text === "live")).toBe(true)
})

test("a thread that does not open after one overtaken put the connection back on the thread shown shows what came meanwhile", async () => {
  const { app, transcripts, hold, held, end, emit, busy } = fake()
  busy.add("s1")
  await app.openSession("s3")
  await app.openSession("s2")
  await app.openSession("s1")
  end("s3", false)
  hold.holdOpen = true
  const b = app.openSession("s2").catch(() => {})
  const a = app.openSession("s1").catch(() => {})
  const c = app.openSession("s3").catch(() => {})
  await waitFor(() => held.opens.length === 3, "the opens")
  hold.holdOpen = false
  held.opens.shift()!()
  await b
  // Asked while the connection was on s2: only the reply that brings it back has it.
  transcripts.s1 = [{ kind: "approval_needed", request_id: "1", tool: "Bash", input: { command: "ls" } } as Event]
  held.opens.shift()!()
  await a
  emit("s1", user("live"))
  held.opens.shift()!()
  await c
  await waitFor(() => app.cards.length === 1, "the approval asked meanwhile")
  expect(app.session?.session_id).toBe("s1")
  expect(app.transcript.items.filter((item) => item.kind === "user" && item.text === "live").length).toBe(1)
  // Nothing more is kept for it.
  emit("s1", user("after"))
  await app.openSession("s1")
  expect(app.transcript.items.filter((item) => item.kind === "user" && item.text === "after").length).toBe(1)
})

test("an overtaken switch back to the thread shown keeps its own notices after what came live", async () => {
  const { app, hold, held, end, emit } = fake()
  await app.openSession("s3")
  await app.openSession("s2")
  await app.openSession("s1")
  end("s3", false)
  hold.holdOpen = true
  const b = app.openSession("s2")
  const a = app.openSession("s1")
  const c = app.openSession("s3").catch(() => {})
  const d = app.openSession("s1")
  await waitFor(() => held.opens.length === 4, "the opens")
  held.opens.shift()!()
  held.opens.shift()!()
  await b
  await a
  emit("s1", user("live"))
  app.notice("a note", "warn")
  held.opens.shift()!()
  await c
  held.opens.shift()!()
  await d
  const items = app.transcript.items.map((item) => (item.kind === "user" ? item.text : item.kind))
  expect(items.slice(-2)).toEqual(["live", "notice"])
})

test("an overtaken switch back to the thread shown runs its script pieces once", async () => {
  const { app, hold, held, end, ui } = fake()
  await app.openSession("s3")
  await app.openSession("s2")
  await app.openSession("s1")
  end("s3", false)
  hold.holdOpen = true
  const b = app.openSession("s2")
  const a = app.openSession("s1")
  const c = app.openSession("s3").catch(() => {})
  const d = app.openSession("s1")
  await waitFor(() => held.opens.length === 4, "the opens")
  held.opens.shift()!()
  held.opens.shift()!()
  await b
  await a
  ui({ type: "ui", ui_id: "n1", session_id: "s1", piece: { kind: "notice", text: "from a script", level: "info" } })
  ui({ type: "ui", ui_id: "p1", session_id: "s1", piece: { kind: "pick", title: "Pick", options: [{ label: "one" }] } })
  ui({ type: "ui", ui_id: "p1", session_id: "s1", piece: { kind: "answered", ui_id: "p1" } })
  ui({ type: "ui", ui_id: "k1", session_id: "s1", piece: { kind: "status", key: "k", text: "on" } })
  ui({ type: "ui", ui_id: "l1", session_id: "s1", piece: { kind: "label", target: "t1", text: "tests" } })
  expect(app.picker).toBeUndefined()
  held.opens.shift()!()
  await c
  held.opens.shift()!()
  await d
  expect(app.session?.session_id).toBe("s1")
  expect(app.transcript.items.filter((item) => item.kind === "notice" && item.text === "from a script").length).toBe(1)
  // Answered while the connection was away: it stays closed.
  expect(app.picker).toBeUndefined()
  // Status is cleared when the thread is drawn again: it comes back.
  expect(app.segments.get("k")).toBeDefined()
  // So are thought labels: a new transcript holds none.
  expect(app.transcript.labels.get("t1")?.text).toBe("tests")
})

test("a thread that does not open after one overtaken put the connection back runs the shown thread's script pieces once", async () => {
  const { app, hold, held, end, ui } = fake()
  await app.openSession("s3")
  await app.openSession("s2")
  await app.openSession("s1")
  end("s3", false)
  hold.holdOpen = true
  const b = app.openSession("s2").catch(() => {})
  const a = app.openSession("s1").catch(() => {})
  const c = app.openSession("s3").catch(() => {})
  await waitFor(() => held.opens.length === 3, "the opens")
  hold.holdOpen = false
  held.opens.shift()!()
  await b
  held.opens.shift()!()
  await a
  ui({ type: "ui", ui_id: "n1", session_id: "s1", piece: { kind: "notice", text: "from a script", level: "info" } })
  ui({ type: "ui", ui_id: "p1", session_id: "s1", piece: { kind: "pick", title: "Pick", options: [{ label: "one" }] } })
  ui({ type: "ui", ui_id: "p1", session_id: "s1", piece: { kind: "answered", ui_id: "p1" } })
  ui({ type: "ui", ui_id: "l1", session_id: "s1", piece: { kind: "label", target: "t1", text: "tests" } })
  held.opens.shift()!()
  await c
  await Bun.sleep(20)
  expect(app.session?.session_id).toBe("s1")
  expect(app.transcript.items.filter((item) => item.kind === "notice" && item.text === "from a script").length).toBe(1)
  expect(app.picker).toBeUndefined()
  expect(app.transcript.labels.get("t1")?.text).toBe("tests")
})

test("the chat picker's filter typed while a thread opens stays out of the input", async () => {
  const { app, hold, held, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  hold.holdOpen = true
  const opening = app.openSession("s2")
  await app.openChatPicker()
  app.input(char("x"))
  app.input(char("y"))
  held.opens.shift()!()
  await opening
  advance(1000)
  app.tick()
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("")
  // The chat picker closes when the chat shown switches under it: its list was for the chat left.
  expect(app.picker).toBeUndefined()
})

test("keys still held when a thread asked for opens as another are set aside with what was typed", async () => {
  const { app, hold, held, end, advance } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  app.cards.push(approval())
  app.changed()
  advance(GUARD_MS)
  end("s2", false)
  hold.redirect = true
  hold.holdOpen = true
  const opening = app.openSession("s2")
  type(app, "ab")
  app.input(char("c"))
  held.opens.shift()!()
  await opening
  expect(app.session?.session_id).not.toBe("s2")
  advance(1000)
  app.tick()
  expect(app.draft()).toContain("abc")
})

test("an overtaken switch back to the thread shown keeps where it was scrolled and what was unfolded", async () => {
  const { app, transcripts, hold, held } = fake()
  transcripts.s1 = Array.from({ length: 50 }, (_, i) => user(`line ${i}`))
  await app.openSession("s2")
  await app.openSession("s1")
  app.scroll.window(100, 10)
  app.scroll.by(-30)
  app.expanded.add(3)
  hold.holdOpen = true
  const b = app.openSession("s2")
  const a = app.openSession("s1")
  await waitFor(() => held.opens.length === 2, "both opens")
  held.opens.shift()!()
  held.opens.shift()!()
  await b
  await a
  expect(app.session?.session_id).toBe("s1")
  expect(app.scroll.window(100, 10)).toBe(60)
  expect(app.expanded.has(3)).toBe(true)
})

test("a kept draft brought back with Up and sent through the / menu is no longer kept", async () => {
  const { app, end, runs } = fake()
  await app.openSession("s2")
  await waitFor(() => app.commands.length === 2, "the commands")
  type(app, "/status")
  await app.openSession("s1")
  end("s2")
  expect(app.draft()).toContain("/status")
  await waitFor(() => app.commands.length === 2, "the commands")
  press(app, "up")
  expect(app.composer.text()).toBe("/status")
  type(app, " ")
  press(app, "backspace")
  expect(app.menu()).toBeDefined()
  press(app, "enter")
  await waitFor(() => runs.length === 1, "the command")
  expect(app.draft()).toBe("")
})

test("an image dropped as keys while a thread opens is attached, though the switch cut it in two", async () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-drop-"))
  try {
    const path = join(dir, "shot.png")
    writeFileSync(path, new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]))
    const { app, hold, held, advance } = fake()
    await app.openSession("s2")
    await app.openSession("s1")
    hold.holdOpen = true
    const opening = app.openSession("s2")
    const half = Math.floor(path.length / 2)
    for (const c of path.slice(0, half)) app.input(char(c))
    held.opens.shift()!()
    await opening
    for (const c of path.slice(half)) app.input(char(c))
    advance(1000)
    app.tick()
    expect(app.session?.session_id).toBe("s2")
    expect(app.composer.images().length).toBe(1)
    expect(app.composer.text()).toBe("[Image #1]")
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("keys paste detection holds when a thread does not open answer no card of the thread shown", async () => {
  for (const draft of ["", "mine"]) {
    const { app, approvals, hold, held, end, advance } = fake()
    await app.openSession("s2")
    await app.openSession("s1")
    if (draft) type(app, draft)
    app.cards.push(approval())
    app.changed()
    advance(GUARD_MS)
    end("s2", false)
    hold.holdOpen = true
    const opening = app.openSession("s2").catch(() => {})
    app.input(char("y"))
    held.opens.shift()!()
    await opening
    expect(app.session?.session_id).toBe("s1")
    advance(100)
    app.tick()
    press(app, "enter")
    await Bun.sleep(5)
    expect(approvals).toEqual([])
    expect(app.guardLeft()).toBeGreaterThan(0)
    expect(app.composer.text()).toBe(draft)
  }
})

test("the thread shown asked for again by chat and then by id keeps what came while the connection was away", async () => {
  const { app, hold, held, emit, transcripts, busy } = fake()
  transcripts.s1 = [user("first")]
  busy.add("s1")
  await app.openSession("s1")
  hold.holdOpen = true
  const toS2 = app.openSession("s2")
  const byChat = app.open("c-s1")
  await waitFor(() => held.opens.length === 2, "both opens")
  const byId = app.openSession("s1")
  await waitFor(() => held.opens.length === 3, "the third open")
  held.opens.shift()!()
  await toS2
  // While the connection is on s2, s1 asks; its transcript has it once s1 is opened again.
  transcripts.s1 = [user("first"), { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "ls" } }]
  held.opens.shift()!()
  await byChat
  emit("s1", { kind: "approval_needed", request_id: "p2", tool: "Bash", input: { command: "pwd" } })
  held.opens.shift()!()
  await byId
  expect(app.session?.session_id).toBe("s1")
  expect(app.cards.map((card) => (card.kind === "approval" ? card.requestId : ""))).toEqual(["p1", "p2"])
})

test("a split paste whose start alone names an image, but whole does not, goes in as text", async () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-drop-"))
  try {
    const path = join(dir, "shot.png")
    writeFileSync(path, new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]))
    for (const where of ["asked", "left"]) {
      const { app, hold, held, advance } = fake()
      await app.openSession("s2")
      await app.openSession("s1")
      if (where === "asked") {
        hold.holdOpen = true
        const opening = app.openSession("s2")
        for (const c of path) app.input(char(c))
        held.opens.shift()!()
        await opening
      } else {
        for (const c of path) app.input(char(c))
        await app.openSession("s2")
      }
      for (const c of " is the old one") app.input(char(c))
      advance(1000)
      app.tick()
      if (where === "left") await app.openSession("s1")
      expect(app.composer.images()).toEqual([])
      expect(app.composer.text()).toBe(`${path} is the old one`)
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("a sent message recalled with Up while a thread opens gives way to that thread's draft", async () => {
  const { app, sends, hold, held } = fake()
  await app.openSession("s2")
  type(app, "for s2")
  await app.openSession("s1")
  type(app, "sent one")
  press(app, "enter")
  await waitFor(() => sends.length === 1, "the send")
  sends[0]!.settle()
  hold.holdOpen = true
  const opening = app.openSession("s2")
  press(app, "up")
  expect(app.composer.text()).toBe("sent one")
  held.opens.shift()!()
  await opening
  expect(app.session?.session_id).toBe("s2")
  expect(app.composer.text()).toBe("for s2")
  expect(notices(app)).toEqual([])
})

test("what is set aside for a stored chat that did not open is named by that chat", async () => {
  const { app, hold, held, end } = fake()
  await app.openSession("s2")
  await app.openSession("s1")
  end("s2", false)
  hold.holdOpen = true
  const opening = app.open("c-s2").catch(() => {})
  await waitFor(() => held.opens.length === 1, "the open")
  type(app, "for that chat")
  held.opens.shift()!()
  await opening
  expect(app.draft()).toBe("[/w/s2]\nfor that chat")
})

test("a notice after a thought cut off stays before the messages that came after it", async () => {
  const { app, transcripts, emit } = fake()
  transcripts.s1 = [user("first")]
  await app.openSession("s1")
  emit("s1", { kind: "thinking_delta", text: "hmm" } as Event)
  emit("s1", user("second"))
  app.notice("a note")
  await app.openSession("s2")
  // The server keeps no thought cut off short.
  transcripts.s1 = [user("first"), user("second"), user("third")]
  await app.openSession("s1")
  const order = app.transcript.items.map((item) => (item.kind === "user" || item.kind === "notice" ? item.text : item.kind))
  expect(order).toEqual(["first", "second", "a note", "third"])
})
