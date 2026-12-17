// Switching chats while events and replies are on their way: each window
// ends on the chat asked for last, attached to it alone, with each event
// once.

import { afterEach, expect, test } from "bun:test"

import { Client, type EventMessage, type UiMessage } from "../src/connection/client"
import type { ClientMessage, Event, SessionInfo } from "../src/protocol"
import { App, type Server } from "../src/state/app"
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

// F4-B1 and F5-3: A, then B, then back to A before B's reply came.
test("A to B and back to A before B opened: A stays as it was and B is let go", async () => {
  w = await world()
  await chatted(w)
  const a = w.app.session!.session_id
  const items = w.app.transcript.items.length
  const other = await otherWindow(w)
  w.server.slow.set("session.attach", 60)
  const toB = w.app.openSession(other.id)
  await waitFor(() => sent(w!, "session.attach").length === 1, "the attach to go out")
  await w.app.openSession(a)
  await toB
  expect(w.app.session!.session_id).toBe(a)
  expect(w.app.transcript.items.length).toBe(items)
  // B: let go (the server keeps it for the other window), A never left.
  await waitFor(() => sent(w!, "session.close").some((m) => m.session_id === other.id), "B to be let go")
  expect(await windowsOn(other.client, other.id)).toBe(1)
  expect(await windowsOn(other.client, a)).toBe(1)
  expect(sent(w, "session.detach")).toEqual([])
  // B's events do not pile up in this window.
  await other.client.request({ type: "session.send", session_id: other.id, text: "Reply with exactly: pong" })
  await Bun.sleep(100)
  expect((w.app as unknown as { early: Map<string, unknown> }).early.size).toBe(0)
})

// F4-B2 and F5-4: two switches in flight left the first one attached.
test("a second switch while the first is on its way: the window ends on the second, attached nowhere else", async () => {
  w = await world()
  await chatted(w)
  const start = w.app.session!.session_id
  const one = await otherWindow(w)
  const two = await otherWindow(w)
  w.server.slow.set("session.attach", 60)
  const first = w.app.openSession(one.id)
  await waitFor(() => sent(w!, "session.attach").length === 1, "the first attach")
  await w.app.openSession(two.id)
  await first
  expect(w.app.session!.session_id).toBe(two.id)
  await waitFor(() => sent(w!, "session.detach").length === 1, "the start chat to be left")
  expect(sent(w, "session.detach")[0]!.session_id).toBe(start)
  expect(await windowsOn(one.client, one.id)).toBe(1)
  expect(await windowsOn(one.client, two.id)).toBe(2)
  expect(await windowsOn(one.client, start)).toBe(0)
})

test("switches replaced before they went out never go", async () => {
  w = await world()
  await chatted(w)
  const one = await otherWindow(w)
  const two = await otherWindow(w)
  const three = await otherWindow(w)
  const all = [w.app.openSession(one.id), w.app.openSession(two.id), w.app.openSession(three.id)]
  await Promise.all(all)
  expect(w.app.session!.session_id).toBe(three.id)
  expect(sent(w, "session.attach").map((m) => m.session_id)).toEqual([three.id])
})

/** An app on a server whose `session.open` and `session.attach` replies the test gives. */
function held() {
  let toEvent: (m: EventMessage) => void = () => {}
  let toUi: (m: UiMessage) => void = () => {}
  const replies: ((result: unknown) => void)[] = []
  const requests: Record<string, unknown>[] = []
  const answers: Record<string, unknown> = { "ui.load": { pieces: [] }, "commands.list": { commands: [] }, "chats.list": { chats: [] } }
  const server: Server = {
    request: ((r: { type: string }) => {
      requests.push(r)
      if (r.type === "session.open" || r.type === "session.attach") return new Promise((resolve) => replies.push(resolve as (result: unknown) => void))
      return Promise.resolve(answers[r.type] ?? {})
    }) as Server["request"],
    onEvent: (h) => void (toEvent = h),
    onUi: (h) => void (toUi = h),
  }
  const app = new App(server, { cwd: "/w", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
  const info = (id: string, change: Partial<SessionInfo> = {}): SessionInfo => ({ session_id: id, rev: 1, aliases: [], title: "", pinned: false, cwd: "/w", mode: "default", busy: true, waiting: false, attached_clients: 1, chat_id: `c-${id}`, ...change })
  const event = (session_id: string, seq: number, event: Event) => toEvent({ type: "event", session_id, seq, event })
  const piece = (session_id: string, key: string) => toUi({ type: "ui", ui_id: key, session_id, piece: { kind: "status", key, text: key } })
  /** Answers the oldest open or attach still waiting. */
  const reply = async (id: string, transcript: Event[], seq: number, change: Partial<SessionInfo> = {}) => {
    while (replies.length === 0) await Bun.sleep(1)
    replies.shift()!({ session: info(id, change), transcript, more: false, seq })
  }
  return { app, event, piece, reply, requests }
}

const user = (text: string): Event => ({ kind: "user", text })
const texts = (app: App) => app.transcript.items.flatMap((i) => (i.kind === "user" ? [i.text] : []))

// F4-2: live events the transcript already held were shown twice.
test("events the transcript already held are dropped, by seq; later ones are taken", async () => {
  const h = held()
  const opening = h.app.open("c-s1")
  await Bun.sleep(5)
  // Before the reply is taken in: some the transcript has, one it has not.
  h.event("s1", 2, user("two"))
  h.event("s1", 3, user("three"))
  h.piece("s1", "seg")
  await h.reply("s1", [user("one"), user("two")], 2)
  await opening
  expect(texts(h.app)).toEqual(["one", "two", "three"])
  expect(h.app.segments.has("seg")).toBe(true)
  // Live: a repeat is dropped, the next is taken.
  h.event("s1", 3, user("three"))
  h.event("s1", 4, user("four"))
  expect(texts(h.app)).toEqual(["one", "two", "three", "four"])
})

// F5-3: events of the session left came after the switch and were replayed
// on top of its transcript when the window came back to it.
test("events of a session left are dropped, not kept for a return", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const second = h.app.openSession("s2")
  await h.reply("s2", [user("other")], 5)
  await second
  // s1's events still on their way after the switch.
  h.event("s1", 2, user("late"))
  h.piece("s1", "late")
  const back = h.app.openSession("s1")
  await h.reply("s1", [user("one"), user("late")], 2)
  await back
  expect(texts(h.app)).toEqual(["one", "late"])
  expect(h.app.segments.has("late")).toBe(false)
})

test("a switch replaced while its reply came lets the session it opened go", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const toTwo = h.app.openSession("s2")
  await Bun.sleep(5)
  const toThree = h.app.openSession("s3")
  // s2's events come while s3's switch waits: never shown, never kept.
  await h.reply("s2", [user("two")], 1)
  h.event("s2", 2, user("two more"))
  await h.reply("s3", [user("three")], 1)
  await Promise.all([toTwo, toThree])
  expect(h.app.session!.session_id).toBe("s3")
  expect(texts(h.app)).toEqual(["three"])
  expect(h.requests.filter((r) => r.type === "session.close")).toEqual([{ type: "session.close", session_id: "s2", if_unused: true }])
  expect(h.requests.filter((r) => r.type === "session.detach").map((d) => d.session_id)).toEqual(["s1"])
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

// T4a-10: the first of two switches to the same fresh thread was replaced
// while its reply came, and let go of it with `close if_unused`: it was
// closed, and the second switch found nothing.
test("two switches to the same fresh thread end on it, never closing it", async () => {
  w = await world()
  const { client, id } = await otherWindow(w)
  await client.request({ type: "session.detach", session_id: id })
  w.server.slow.set("session.attach", 150)
  const first = w.app.openSession(id)
  // The first's request is out when the second comes.
  await waitFor(() => sent(w!, "session.attach").length === 1, "the first attach")
  const second = w.app.openSession(id)
  await Promise.all([first, second])
  expect(w.app.session!.session_id).toBe(id)
  expect(sent(w, "session.close").filter((m) => m.session_id === id)).toEqual([])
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
