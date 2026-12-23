// Switching chats while events and replies are on their way: each window
// ends on the chat asked for last, attached to it alone, with each event
// once.

import { afterEach, expect, test } from "bun:test"

import { type Attached, Client, type EventMessage, type UiMessage } from "../src/connection/client"
import type { ClientMessage, Event, SessionInfo, SessionResult } from "../src/protocol"
import { App, type Server } from "../src/state/app"
import { homeScreen } from "../src/ui/home"
import { plain } from "../src/view/text"
import { press, type, waitFor, type World, world } from "./helpers"

let w: World | undefined
let others: Client[] = []
afterEach(async () => {
  for (const other of others) other.close()
  others = []
  await w?.close()
  w = undefined
})

const sent = (w: World, type: ClientMessage["type"]) => w.server.received.filter((m) => m.type === type) as Extract<ClientMessage, { session_id: string }>[]

/** Waits longer than `waitFor`: the slow turn takes a few seconds. */
async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 8000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(5)
  }
}

/** Another window, on its own new session; its id. */
async function otherWindow(w: World): Promise<{ client: Client; id: string }> {
  const client = await Client.connect(w.address)
  others.push(client)
  const { session } = await client.request({ type: "session.open", cwd: "/work/demo" })
  return { client, id: session.session_id }
}

/** A turn in the shown chat, to its end: the chat is used, and has an id. */
async function chatted(w: World, text = "Reply with exactly: pong") {
  type(w.app, text)
  press(w.app, "enter")
  await until(() => w!.app.session?.busy === false && w!.app.transcript.items.some((i) => i.kind === "assistant") && w!.app.workingFor() === undefined, "the turn")
}

/** The windows on session `id`, as the server counts them. */
async function windowsOn(client: Client, id: string): Promise<number | undefined> {
  const { sessions } = await client.request({ type: "sessions.list" })
  return sessions.find((s) => s.session_id === id)?.attached_clients
}

const assistants = (app: App) => app.transcript.items.filter((i) => i.kind === "assistant").length

// A5-new-1 and F5-2: picking the chat the window shows rebuilt it from the
// reply and wiped the plugin pieces and events that came with it.
test("re-opening the shown chat keeps its pieces, its transcript and its live events", async () => {
  w = await world()
  await chatted(w)
  type(w.app, "/status")
  press(w.app, "enter")
  await waitFor(() => w!.app.segments.has("demo"), "the segment")
  const id = w.app.session!.session_id
  const before = w.app.transcript.items.length
  // While a long answer streams, the same chat again.
  type(w.app, "a slow one")
  press(w.app, "enter")
  await waitFor(() => w!.app.session?.busy === true, "the turn")
  await w.app.open(w.app.session!.chat_id!)
  expect(w.app.session!.session_id).toBe(id)
  expect(w.app.segments.has("demo")).toBe(true)
  await until(() => w!.app.session?.busy === false && w!.app.workingFor() === undefined, "the slow turn")
  expect(assistants(w.app)).toBe(2)
  const last = w.app.transcript.items.at(-1)
  expect(last?.kind === "assistant" && last.text).toBe("Here is a longer answer.\n\n- one point\n- another point\n\n## Done")
  expect(w.app.transcript.items.length).toBeGreaterThan(before)
  expect(sent(w, "session.detach")).toEqual([])
  expect(sent(w, "session.close")).toEqual([])
})

// T4b-3 and F5-2: what came in the same chunk as an attach reply (plugin
// pieces, live events) was taken before the reply, then wiped by it.
test("events and pieces in the same chunk as an attach reply show once, after the transcript", async () => {
  w = await world()
  await chatted(w)
  const other = await otherWindow(w)
  await other.client.request({ type: "command.run", session_id: other.id, cwd: "/work/demo", name: "status", args: "" })
  // The next attach reply is followed, in its chunk, by a live event.
  w.server.after.push([{ kind: "notice", text: "right after the reply", level: "info" }])
  await w.app.openSession(other.id)
  expect(w.app.session!.session_id).toBe(other.id)
  expect(w.app.segments.has("demo")).toBe(true)
  const notices = w.app.transcript.items.filter((i) => i.kind === "notice" && i.text === "right after the reply")
  expect(notices).toHaveLength(1)
  expect(w.app.transcript.items.at(-1)).toMatchObject({ kind: "notice", text: "right after the reply" })
})

// F4-B1, F4-B2, F5-3, F5-4: switches in flight left attachments behind or
// ended on the wrong thread; the window let go of them with detach and close.
test("rapid switches end on the last thread, and the window never sends detach or close", async () => {
  w = await world()
  await chatted(w)
  const start = w.app.session!.session_id
  const one = await otherWindow(w)
  const two = await otherWindow(w)
  const three = await otherWindow(w)
  w.server.slow.set("session.open", 20)
  await Promise.all([w.app.openSession(one.id), w.app.openSession(two.id), w.app.openSession(three.id)])
  expect(w.app.session!.session_id).toBe(three.id)
  expect(sent(w, "session.detach")).toEqual([])
  expect(sent(w, "session.close")).toEqual([])
  // The server moved the window each time: it is on the last alone.
  expect(await windowsOn(one.client, start)).toBe(0)
  expect(await windowsOn(one.client, one.id)).toBe(1)
  expect(await windowsOn(one.client, two.id)).toBe(1)
  expect(await windowsOn(one.client, three.id)).toBe(2)
  // And back to the first, before anything else: as it was, with its turn.
  await w.app.openSession(start)
  expect(assistants(w.app)).toBe(1)
})

/** An app on a server whose `session.open` replies the test gives. */
function held(now = () => 1_000_000) {
  let toEvent: (m: EventMessage) => void = () => {}
  let toUi: (m: UiMessage) => void = () => {}
  const replies: { resolve: (result: SessionResult) => void; reject: (error: Error) => void }[] = []
  /** Requests answered only once their promise settles. */
  const gates: Record<string, Promise<void>> = {}
  const requests: Record<string, unknown>[] = []
  const answers: Record<string, unknown> = { "ui.load": { pieces: [] }, "commands.list": { commands: [] }, "chats.list": { chats: [] } }
  const server: Server & { epoch: number } = {
    epoch: 1,
    request: ((r: { type: string }, attached?: Attached) => {
      requests.push(r)
      if (r.type === "session.open") {
        // As the client does: the reply is taken in as it is read, then the promise settles.
        return new Promise((resolve, reject) =>
          replies.push({
            resolve: (result) => {
              attached?.(result)
              resolve(result as never)
            },
            reject,
          }),
        )
      }
      return (gates[r.type] ?? Promise.resolve()).then(() => answers[r.type] ?? {})
    }) as Server["request"],
    onEvent: (h) => void (toEvent = h),
    onUi: (h) => void (toUi = h),
    caps: [],
  }
  const app = new App(server, { cwd: "/w", version: "0.1.0", now, clipboard: async () => undefined })
  const info = (id: string, change: Partial<SessionInfo> = {}): SessionInfo => ({ session_id: id, rev: 1, title: "", pinned: false, cwd: "/w", mode: "default", busy: true, waiting: false, attached_clients: 1, chat_id: `c-${id}`, ...change })
  const event = (session_id: string, seq: number, event: Event) => toEvent({ type: "event", session_id, seq, event })
  const piece = (session_id: string, key: string) => toUi({ type: "ui", ui_id: key, session_id, piece: { kind: "status", key, text: key } })
  /** Answers the oldest open or attach still waiting. */
  const reply = async (id: string, transcript: Event[], seq: number, change: Partial<SessionInfo> = {}) => {
    while (replies.length === 0) await Bun.sleep(1)
    replies.shift()!.resolve({ session: info(id, change), transcript, more: false, seq })
  }
  /** Fails the oldest open or attach still waiting. */
  const fail = async (why: string) => {
    while (replies.length === 0) await Bun.sleep(1)
    replies.shift()!.reject(new Error(why))
  }
  return { app, event, piece, reply, fail, requests, answers, gates, info, server }
}

const user = (text: string): Event => ({ kind: "user", text })
const texts = (app: App) => app.transcript.items.flatMap((i) => (i.kind === "user" ? [i.text] : []))

// T4b-4 and the seq-reset patch: after a restart the same id numbered
// its events anew, and the window dropped them as ones it had.
test("a rejoin of the same id after a restart shows the new transcript and the events that follow", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one"), user("two"), user("three")], 3)
  await first
  h.app.lost()
  const back = h.app.reconnected()
  // The restarted server holds the thread with what its chat has.
  await h.reply("s1", [user("one")], 1)
  await back
  h.event("s1", 2, user("next"))
  expect(texts(h.app)).toEqual(["one", "next"])
  expect(h.app.reconnecting).toBe(false)
})

// R5 round 3 (minor): after a crash the restarted server no longer has a
// message queued, so its `user` event never came and it stayed hidden.
test("a message queued before a restart comes back on a rejoin of the busy thread", async () => {
  const h = held()
  h.answers["session.send"] = { state: "queued" }
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  type(h.app, "hello there")
  press(h.app, "enter")
  await waitFor(() => h.requests.some((r) => r.type === "session.send"), "the send")
  await Bun.sleep(10)
  expect(h.app.composer.isEmpty()).toBe(true)
  h.app.lost()
  h.server.epoch = 2
  const back = h.app.reconnected()
  await h.reply("s1", [user("one")], 1)
  await back
  expect(h.app.composer.text()).toBe("hello there")
})

// F5-3: a switch overtaken by a later one showed its thread for a moment,
// or kept its events for a return.
test("a stale reply is ignored and its events are not shown", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const toTwo = h.app.openSession("s2")
  const toThree = h.app.openSession("s3")
  await h.reply("s2", [user("two")], 1)
  // s2's events and pieces come while s3's reply is on its way.
  h.event("s2", 2, user("two more"))
  h.piece("s2", "two")
  expect(h.app.session!.session_id).toBe("s1")
  expect(texts(h.app)).toEqual(["one"])
  await h.reply("s3", [user("three")], 1)
  await Promise.all([toTwo, toThree])
  expect(h.app.session!.session_id).toBe("s3")
  expect(texts(h.app)).toEqual(["three"])
  expect(h.app.segments.has("two")).toBe(false)
  expect(h.requests.filter((r) => r.type === "session.close" || r.type === "session.detach")).toEqual([])
})

// F5-1: a thread whose main turn had ended, with a subagent still asking,
// opened with no card: the subagent waited for ever.
test("opening a thread keeps the approvals and questions its subagents still wait on", async () => {
  const h = held()
  const opening = h.app.openSession("s1")
  const transcript: Event[] = [
    user("split the work"),
    { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 1, context_used: 1, context_window: 2 },
    { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" }, agent_id: "a1" },
    { kind: "question", request_id: "r2", questions: [{ question: "Which?", header: "Pick", multi_select: false, options: [{ label: "A", description: "" }] }], agent_id: "a2" },
  ]
  await h.reply("s1", transcript, 4, { busy: false, waiting: true })
  await opening
  expect(h.app.cards.map((c) => (c.kind === "approval" ? c.requestId : c.questions.requestId))).toEqual(["r1", "r2"])
  // An idle thread that waits on nothing shows no stale main-turn card.
  const other = h.app.openSession("s2")
  await h.reply("s2", [user("hi"), { kind: "approval_needed", request_id: "r3", tool: "Bash", input: {} }], 2, { busy: false, waiting: false })
  await other
  expect(h.app.cards).toEqual([])
})

test("switching from a busy thread to another busy one starts a fresh clock and token count", async () => {
  let t = 1_000_000
  const h = held(() => t)
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  h.event("s1", 2, { kind: "usage", output_tokens: 500 })
  expect(h.app.turnTokens).toBe(500)
  t += 60_000
  expect(h.app.workingFor()).toBe(60_000)
  const second = h.app.openSession("s2")
  await h.reply("s2", [user("two")], 1)
  await second
  expect(h.app.session!.session_id).toBe("s2")
  expect(h.app.workingFor()).toBe(0)
  expect(h.app.turnTokens).toBe(0)
})

// T4a-10: the first of two switches to the same fresh thread was replaced
// while its reply came, and let go of it with `close if_unused`: it was
// closed, and the second switch found nothing.
test("two switches to the same fresh thread end on it, never closing it", async () => {
  w = await world()
  const { client, id } = await otherWindow(w)
  w.server.slow.set("session.open", 150)
  const opens = sent(w, "session.open").length
  const first = w.app.openSession(id)
  // The first's request is out when the second comes.
  await waitFor(() => sent(w!, "session.open").length === opens + 1, "the first attach")
  const second = w.app.openSession(id)
  await Promise.all([first, second])
  expect(w.app.session!.session_id).toBe(id)
  expect(sent(w, "session.close")).toEqual([])
  expect(await windowsOn(client, id)).toBe(2)
})

// T4a-5: a record that came after the thread's removal (a reply read
// after the news) brought it back into the store for good.
test("a thread the server removed is not brought back by a late record", async () => {
  w = await world()
  const { client, id } = await otherWindow(w)
  await waitFor(() => w!.app.threads.has(id), "the other thread")
  const record = w.app.threads.get(id)!
  await client.request({ type: "session.close", session_id: id })
  await waitFor(() => !w!.app.threads.has(id), "the removal")
  // As show() or kept() would, with a reply read after the news.
  ;(w.app as unknown as { keepRecord(info: SessionInfo): void }).keepRecord({ ...record, rev: (record.rev ?? 0) + 5, waiting: true })
  expect(w.app.threads.has(id)).toBe(false)
  expect(w.app.needYou()).toBe(0)
})

// A chat resumed from another folder gets that folder's theme, keys and
// trust question from the server after the attach: the window never loads
// them first, so a switch that fails leaves its own.
test("a switch to another folder that fails leaves the window's folder as it was", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const failed = h.app.open("c-x", "/other")
  await h.fail("no such chat")
  await expect(failed).rejects.toThrow("no such chat")
  expect(h.app.session!.session_id).toBe("s1")
  const loads = h.requests.filter((r) => r.type === "ui.load").map((r) => r.cwd)
  expect(loads).toEqual(["/w"])
})

// An open waiting for the window's own load was sent after a later switch,
// and the window ended on the chat asked for first.
test("a switch asked for while an open waits for the folder's load wins", async () => {
  const h = held()
  let loaded = () => {}
  h.gates["ui.load"] = new Promise<void>((resolve) => (loaded = resolve))
  const opening = h.app.open("c-x", "/other")
  const switching = h.app.openSession("s2")
  await h.reply("s2", [user("two")], 1)
  loaded()
  await Promise.all([opening, switching])
  expect(h.app.session!.session_id).toBe("s2")
  expect(texts(h.app)).toEqual(["two"])
  // The overtaken open never went out.
  expect(h.requests.filter((r) => r.type === "session.open" && r.chat_id === "c-x")).toEqual([])
})

// A folder's chats asked for before a switch came back after it: the home
// screen listed, and Ctrl+R ranked, the folder left.
test("a recent-chats or Ctrl+R reply that comes after a switch is dropped", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  let answer: (result: unknown) => void = () => {}
  h.answers["chats.list"] = new Promise((resolve) => (answer = resolve))
  const recent = h.app.loadRecent()
  const picker = h.app.openChatPicker()
  const toTwo = h.app.openSession("s2")
  await h.reply("s2", [user("two")], 1, { cwd: "/elsewhere" })
  await toTwo
  answer({ chats: [{ id: "c-x", title: "from /w", cwd: "/w", updated_at: 0, pinned: false }] })
  await Promise.all([recent, picker])
  expect(h.app.session!.session_id).toBe("s2")
  expect(h.app.recent).toEqual([])
  expect(h.app.picker).toBeUndefined()
})

// M3.7 round 2: the `.h7/scripts` notice from `ui.load` went into the
// transcript the opened thread then replaced, and the server tells it once.
test("a ui.load notice shows in the thread opened after it, and only once", async () => {
  const h = held()
  const text = "/w/.h7/scripts no longer load"
  h.answers["ui.load"] = { pieces: [{ ui_id: "n1", piece: { kind: "notice", text, level: "warn" } }] }
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const notices = () => h.app.transcript.items.filter((i) => i.kind === "notice" && i.text === text)
  expect(notices()).toHaveLength(1)
  const toTwo = h.app.openSession("s2")
  await h.reply("s2", [user("two")], 1)
  await toTwo
  expect(notices()).toHaveLength(0)
})

// M3.7 round 3: the held notice filled the transcript of a fresh chat, so
// the home screen, its recent chats and their keys went away.
test("a ui.load notice in a fresh chat keeps the home screen and shows on it", async () => {
  const h = held()
  const text = "/w/.h7/scripts no longer load"
  h.answers["ui.load"] = { pieces: [{ ui_id: "n1", piece: { kind: "notice", text, level: "warn" } }] }
  h.answers["chats.list"] = { chats: [{ id: "old", title: "Old chat", cwd: "/w", updated_at: 1000, pinned: false }] }
  const opening = h.app.open()
  await h.reply("s1", [], 0, { busy: false })
  await opening
  expect(h.app.transcript.items.filter((i) => i.kind === "notice" && i.text === text)).toHaveLength(1)
  expect(h.app.isHome()).toBe(true)
  await Bun.sleep(5)
  expect(h.app.recent.map((c) => c.id)).toEqual(["old"])
  const screen = homeScreen(h.app, 120, 40, 0).map((line) => plain(line)).join("\n")
  expect(screen).toContain(text)
  expect(screen).toContain("Old chat")
})

// M3.7 round 4: the full server notice ran past one row and lost what to
// do; it wraps into a few centred rows instead.
test("the full .h7/scripts notice wraps on the home screen at 80 columns", async () => {
  const h = held()
  const text =
    "C:\\Users\\someone\\work\\project\\.h7\\scripts no longer load: H7 0.5.0 runs only your own plugins. " +
    "To keep one, make it a user plugin in C:\\Users\\someone\\.h7\\scripts."
  h.answers["ui.load"] = { pieces: [{ ui_id: "n1", piece: { kind: "notice", text, level: "warn" } }] }
  const opening = h.app.open()
  await h.reply("s1", [], 0, { busy: false })
  await opening
  const rows = homeScreen(h.app, 80, 40, 0).map((line) => plain(line))
  for (const row of rows) expect(row.length).toBeLessThanOrEqual(80)
  const joined = rows.map((row) => row.trim()).join(" ").replace(/\s+/g, " ")
  expect(joined).toContain(`! ${text}`)
})
