// Switching chats while events and replies are on their way: each window
// ends on the chat asked for last, attached to it alone, with each event
// once.

import { afterEach, expect, test } from "bun:test"

import type { MockClient as Client } from "../mock/client"
import type { Attached, EventMessage, SessionsChangedMessage, UiMessage } from "../src/connection/port"
import type { ClientMessage, Event, SessionInfo, SessionResult } from "../src/model"
import { App, GUARD_MS, type Server } from "../src/state/app"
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
  const client = await w.server.connect()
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
  let toSessions: (m: SessionsChangedMessage) => void = () => {}
  const replies: { answer: (result: SessionResult) => void; refuse: (error: Error) => void }[] = []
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
            answer: (result) => {
              attached?.(result)
              resolve(result as never)
            },
            refuse: reject,
          }),
        )
      }
      return (gates[r.type] ?? Promise.resolve()).then(() => answers[r.type] ?? {})
    }) as Server["request"],
    onEvent: (h) => void (toEvent = h),
    onUi: (h) => void (toUi = h),
    onSessions: (h) => void (toSessions = h),
    caps: [],
  }
  const app = new App(server, { cwd: "/w", version: "0.1.0", now, clipboard: async () => undefined })
  const info = (id: string, change: Partial<SessionInfo> = {}): SessionInfo => ({ session_id: id, rev: 1, title: "", pinned: false, cwd: "/w", mode: "default", busy: true, waiting: false, attached_clients: 1, chat_id: `c-${id}`, ...change })
  const event = (session_id: string, seq: number, event: Event) => toEvent({ type: "event", session_id, seq, event })
  const piece = (session_id: string, key: string) => toUi({ type: "ui", ui_id: key, session_id, piece: { kind: "status", key, text: key } })
  const label = (session_id: string, target: string, text: string) => toUi({ type: "ui", ui_id: `l-${target}`, session_id, piece: { kind: "label", target, text } })
  /** Another window closed thread `id`. */
  const removed = (id: string) => toSessions({ type: "sessions_changed", sessions: [], removed: [id] } as SessionsChangedMessage)
  /** The server's record of thread `id` changed, as a 0.6 server tells it. */
  const changed = (id: string, change: Partial<SessionInfo>) => toSessions({ type: "sessions_changed", sessions: [info(id, change)] } as SessionsChangedMessage)
  /** A script closed view `key`, named after thread `session_id`. */
  const close = (session_id: string, key: string) => toUi({ type: "ui", ui_id: `c-${key}`, session_id, piece: { kind: "close", key } as UiMessage["piece"] })
  const screen = (session_id: string, key: string, agent_id: string) =>
    toUi({ type: "ui", ui_id: key, session_id, piece: { kind: "screen", key, lines: [], view: { agent_id } } as UiMessage["piece"] })
  /** Answers the oldest open or attach still waiting. */
  const reply = async (id: string, transcript: Event[], seq: number, change: Partial<SessionInfo> = {}) => {
    while (replies.length === 0) await Bun.sleep(1)
    replies.shift()!.answer({ session: info(id, change), transcript, more: false, seq })
  }
  /** Fails the oldest open or attach still waiting. */
  const refuse = async (message: string) => {
    while (replies.length === 0) await Bun.sleep(1)
    replies.shift()!.refuse(new Error(message))
  }
  /** Fails the oldest open or attach still waiting, as `refuse` does. */
  const fail = refuse
  /** A piece of thread `session_id` (none: global). */
  const ui = (piece: UiMessage["piece"], session_id?: string) => toUi({ type: "ui", ui_id: `u-${piece.kind}`, ...(session_id ? { session_id } : {}), piece } as UiMessage)
  return { app, event, piece, label, removed, changed, close, screen, ui, reply, refuse, fail, requests, answers, gates, info, server }
}

const user = (text: string): Event => ({ kind: "user", text })

// The held-reply rounds below were written for this branch's way of
// holding an overtaken attach's reply (`onThread`). v2 holds it its own
// way (`behind`, `backToShown`), with per-thread drafts built on it, and
// the merge kept v2's: these wait for that design to be settled, not for
// a fix to the code under them. They answer opens in staging's order: v2
// sends no second open for a thread already asked for, and after a failed
// switch it asks for the shown thread again rather than show the one the
// connection is on. The rounds whose requests are the same on both run
// as plain tests; drafts.test.ts and agents.test.ts cover v2's model.
const heldReply = test.skip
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

// R5 on v2's server queue: the server keeps a queued message across a
// restart (and lists it), so the window does not give it back as well:
// sent again, it would go twice.
test("a message queued before a restart stays queued on a rejoin, not back in the input", async () => {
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
  expect(h.app.composer.isEmpty()).toBe(true)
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

const ask = (id: string): Event => ({ kind: "approval_needed", request_id: id, tool: "Bash", input: { command: "ls" } })
const asks = (app: App) => app.cards.map((c) => (c.kind === "approval" ? c.requestId : c.questions.requestId))
const leaves = (h: ReturnType<typeof held>) => h.requests.filter((r) => r.type === "session.close" || r.type === "session.detach")

// Round 16: B twice from A, the first reply overtaken. The window left B
// with detach and opened it again: a detach ends a thread no other window
// is on, so the second open made a new chat.
heldReply("the same thread twice from another shows it from the first reply, and never leaves it", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const moves = [h.app.openSession("s2"), h.app.openSession("s2")]
  await h.reply("s2", [user("two"), ask("r1")], 2)
  // The server sends s2's status pieces once, after that reply.
  h.piece("s2", "two")
  h.event("s2", 3, user("two more"))
  // The connection is on s2 already: no transcript, and no pieces.
  await h.reply("s2", [], 3)
  await Promise.all(moves)
  expect(h.app.session!.session_id).toBe("s2")
  expect(texts(h.app)).toEqual(["two", "two more"])
  expect(asks(h.app)).toEqual(["r1"])
  expect(h.app.segments.has("two")).toBe(true)
  expect(leaves(h)).toEqual([])
  expect(h.requests.filter((r) => r.type === "session.open")).toHaveLength(3)
})

// Round 16: B, B, then a chat that cannot open. The window stayed on A
// while the connection was on B: A's events never came.
heldReply("a failed switch after overtaken ones shows the thread the connection is on", async () => {
  const h = held()
  // Opened by chat: the scripts' look is loaded, so the later opens go out at once.
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const moves = [h.app.openSession("s2"), h.app.openSession("s2"), h.app.open("nope")]
  await h.reply("s2", [user("two")], 1)
  h.piece("s2", "two")
  h.label("s2", "t1", "pondering")
  await h.reply("s2", [], 1)
  h.event("s2", 2, ask("r1"))
  expect(h.app.session!.session_id).toBe("s1")
  await h.refuse("no chat nope")
  const results = await Promise.allSettled(moves)
  expect(results.map((r) => r.status)).toEqual(["fulfilled", "fulfilled", "rejected"])
  expect(h.app.session!.session_id).toBe("s2")
  expect(texts(h.app)).toEqual(["two"])
  expect(asks(h.app)).toEqual(["r1"])
  expect(h.app.segments.has("two")).toBe(true)
  expect(h.app.transcript.labels.get("t1")?.text).toBe("pondering")
  // Its events go on showing.
  h.event("s2", 3, user("later"))
  expect(texts(h.app)).toEqual(["two", "later"])
  expect(leaves(h)).toEqual([])
})

// Round 16: from A, B then A twice. The full reply for A (with an approval
// raised while the connection was on B) was overtaken, and the last one,
// with no transcript, kept A as it was: the card never showed.
heldReply("going back to the shown thread through another shows what it missed", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const moves = [h.app.openSession("s2"), h.app.openSession("s1"), h.app.openSession("s1")]
  await h.reply("s2", [user("two")], 1)
  await h.reply("s1", [user("one"), ask("r1")], 2)
  // Sent once, after that reply, while s1 still shows.
  h.piece("s1", "one")
  h.label("s1", "t1", "pondering")
  h.event("s1", 3, ask("r2"))
  await h.reply("s1", [], 3)
  await Promise.all(moves)
  expect(h.app.session!.session_id).toBe("s1")
  expect(texts(h.app)).toEqual(["one"])
  expect(asks(h.app)).toEqual(["r1", "r2"])
  expect(h.app.segments.has("one")).toBe(true)
  expect(h.app.transcript.labels.get("t1")?.text).toBe("pondering")
  expect(leaves(h)).toEqual([])
})

const ended: Event = { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 1, context_used: 1, context_window: 2 }

// Round 3: the same way back, while an approval's input was being edited.
// The replay's earlier `turn_ended` found no card yet and ended the edit.
heldReply("going back to the shown thread through another keeps an approval edit", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one"), ended, user("two"), ask("r1")], 4)
  await first
  h.app.editing = "r1"
  h.app.composer.set('{"command":"pwd"}')
  const moves = [h.app.openSession("s2"), h.app.openSession("s1"), h.app.openSession("s1")]
  await h.reply("s2", [user("other")], 1)
  // s1 went on while the window was on s2: the reply is replayed.
  await h.reply("s1", [user("one"), ended, user("two"), ask("r1"), user("more")], 5)
  await h.reply("s1", [], 5)
  await Promise.all(moves)
  expect(texts(h.app)).toEqual(["one", "two", "more"])
  expect(asks(h.app)).toEqual(["r1"])
  expect(h.app.editing).toBe("r1")
  expect(h.app.composer.text()).toBe('{"command":"pwd"}')
})

// Round 3: a screen showing a subagent stays through the way back, but
// its transcript was cleared and never fetched again.
heldReply("going back to the shown thread through another fetches a kept screen's subagent again", async () => {
  const h = held()
  h.answers["session.agent"] = { agent: undefined, events: [], next: 0 }
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  h.screen("s1", "watch", "a1")
  const fetches = () => h.requests.filter((r) => r.type === "session.agent").length
  await waitFor(() => fetches() === 1, "the first fetch")
  const moves = [h.app.openSession("s2"), h.app.openSession("s1"), h.app.openSession("s1")]
  await h.reply("s2", [user("two")], 1)
  // s1 went on while the window was on s2: it is shown again from this reply.
  await h.reply("s1", [user("one"), user("more")], 2)
  await h.reply("s1", [], 2)
  await Promise.all(moves)
  expect(texts(h.app)).toEqual(["one", "more"])
  expect(h.app.screens.has("watch")).toBe(true)
  expect(fetches()).toBe(2)
})

// Round 18: A, B, A, A from A, before any reply, with nothing new on A.
// The last reply rebuilt A: the user's own notices, its scroll and its
// unfolded items went.
heldReply("going to another thread and back before anything happened changes nothing shown", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  h.app.transcript.notice("the help text", "info")
  const transcript = h.app.transcript
  const moves = [h.app.openSession("s1"), h.app.openSession("s2"), h.app.openSession("s1"), h.app.openSession("s1")]
  await h.reply("s1", [], 1)
  await h.reply("s2", [user("two")], 1)
  await h.reply("s1", [user("one")], 1)
  h.piece("s1", "one")
  await h.reply("s1", [], 1)
  await Promise.all(moves)
  expect(h.app.session!.session_id).toBe("s1")
  expect(h.app.transcript).toBe(transcript)
  expect(h.app.transcript.items.some((i) => i.kind === "notice" && i.text === "the help text")).toBe(true)
  expect(h.app.segments.has("one")).toBe(true)
  // Its events go on showing.
  h.event("s1", 2, user("later"))
  expect(texts(h.app)).toEqual(["one", "later"])
  expect(leaves(h)).toEqual([])
})

// Round 18: from A, B then a chat that cannot open; B was closed between
// the two replies. The window showed A on a connection that was on no thread.
test("a failed switch whose overtaken thread was closed meanwhile opens the shown thread again", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const moves = [h.app.openSession("s2"), h.app.open("nope")]
  // Taken now: the failed one is refused before the checks below wait on them.
  for (const m of moves) m.catch(() => {})
  await h.reply("s2", [user("two")], 1)
  h.removed("s2")
  await h.refuse("no chat nope")
  // The window asks for its thread again.
  await waitFor(() => h.requests.filter((r) => r.type === "session.open").length === 4, "the rejoin")
  expect(h.requests.at(-1)).toMatchObject({ type: "session.open", session_id: "s1" })
  await h.reply("s1", [user("one")], 1)
  const results = await Promise.allSettled(moves)
  expect(results.map((r) => r.status)).toEqual(["fulfilled", "rejected"])
  expect(h.app.session!.session_id).toBe("s1")
  expect(texts(h.app)).toEqual(["one"])
  h.event("s1", 2, user("later"))
  expect(texts(h.app)).toEqual(["one", "later"])
  expect(leaves(h)).toEqual([])
})

// Round 18: an approval's input being edited, under a screen, through a
// reconnect. The screen went and the edit came back in front at once: a
// reflex Enter approved the tool.
test("an approval edit back in front after a reconnect waits out the guard, and no dropped screen is fetched", async () => {
  let t = 1_000_000
  const h = held(() => t)
  h.answers["session.agent"] = { agent: undefined, events: [], next: 0 }
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one"), ask("r1")], 2)
  await first
  t += GUARD_MS
  type(h.app, "e")
  expect(h.app.editing).toBe("r1")
  h.screen("s1", "watch", "a1")
  const fetches = () => h.requests.filter((r) => r.type === "session.agent").length
  await waitFor(() => fetches() === 1, "the first fetch")
  t += 10_000
  h.app.lost()
  const back = h.app.reconnected()
  await h.reply("s1", [user("one"), ask("r1")], 2)
  await back
  expect(h.app.screens.has("watch")).toBe(false)
  expect(h.app.editing).toBe("r1")
  expect(fetches()).toBe(1)
  const approvals = () => h.requests.filter((r) => r.type === "session.approve").length
  press(h.app, "enter")
  expect(approvals()).toBe(0)
  t += GUARD_MS
  press(h.app, "enter")
  expect(approvals()).toBe(1)
})

// Round 3: a failed switch showed the thread the connection is on from its
// reply's record, not the newer one its events brought.
heldReply("a failed switch shows the newest record of the thread the connection is on", async () => {
  const cases: [boolean, boolean][] = [
    [false, true],
    [true, false],
  ]
  for (const [from, to] of cases) {
    const h = held()
    const first = h.app.open("c-s1")
    await h.reply("s1", [user("one")], 1)
    await first
    const moves = [h.app.openSession("s2"), h.app.open("nope")]
    await h.reply("s2", [user("two")], 1, { busy: from, waiting: false })
    if (to) h.event("s2", 2, ask("r1"))
    h.event("s2", 3, { kind: "session_updated", session: h.info("s2", { rev: 2, busy: to, waiting: to }) })
    await h.refuse("no chat nope")
    await Promise.allSettled(moves)
    expect(h.app.session!.session_id).toBe("s2")
    expect(h.app.session!.busy).toBe(to)
    expect(asks(h.app)).toEqual(to ? ["r1"] : [])
    expect(h.app.workingFor() !== undefined).toBe(to)
  }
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

// A 0.6 server sends no `status` event: the working line stayed on
// "Thinking" after the reply, until the window was closed.
test("the working line ends when the thread's record says its turn ended", async () => {
  let t = 1_000_000
  const h = held(() => t)
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("hey")], 1)
  await first
  expect(h.app.workingFor()).toBe(0)
  t += 3_000
  h.changed("s1", { rev: 2, busy: false })
  expect(h.app.session!.busy).toBe(false)
  expect(h.app.workingFor()).toBeUndefined()
  expect(h.app.worked?.ms).toBe(3_000)
  // The next turn starts its clock again from the record.
  t += 1_000
  h.changed("s1", { rev: 3, busy: true })
  expect(h.app.workingFor()).toBe(0)
  // An older record changes nothing.
  h.changed("s1", { rev: 2, busy: false })
  expect(h.app.workingFor()).toBe(0)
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

// Round 5: from A, B, A, B, A. The overtaken A reply was held, then a live
// A event moved the shown thread's place on: the last A reply looked like
// nothing new, and the approval it had never showed.
test("a live event while the shown thread's reply is held does not hide what it missed", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const moves = [h.app.openSession("s2"), h.app.openSession("s1"), h.app.openSession("s2"), h.app.openSession("s1")]
  await h.reply("s2", [user("two")], 1)
  await h.reply("s1", [user("one"), ask("r1")], 2)
  h.event("s1", 3, user("live"))
  await h.reply("s2", [user("two")], 1)
  await h.reply("s1", [user("one"), ask("r1"), user("live")], 3)
  await Promise.all(moves)
  expect(h.app.session!.session_id).toBe("s1")
  expect(texts(h.app)).toEqual(["one", "live"])
  expect(asks(h.app)).toEqual(["r1"])
})

// Round 5: from an empty A, B then a chat that cannot open; A and B were
// both closed meanwhile. The window stayed on the deleted A.
test("a failed switch with the shown and the overtaken thread both closed opens a new chat", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [], 0)
  await first
  const moves = [h.app.openSession("s2"), h.app.open("nope")]
  // Taken now: the failed one is refused before the checks below wait on them.
  for (const m of moves) m.catch(() => {})
  await h.reply("s2", [user("two")], 1)
  h.removed("s1")
  h.removed("s2")
  await h.refuse("no chat nope")
  await waitFor(() => h.requests.filter((r) => r.type === "session.open").length === 4, "the new chat")
  const last = h.requests.at(-1) as Record<string, unknown>
  expect(last).toMatchObject({ type: "session.open", cwd: "/w" })
  expect(last.session_id).toBeUndefined()
  expect(last.chat_id).toBeUndefined()
  await h.reply("s3", [], 0)
  await waitFor(() => h.app.session?.session_id === "s3", "the new chat shown")
  await Promise.allSettled(moves)
  expect(leaves(h)).toEqual([])
})

// Round 5: the rejoin after a failed switch was refused, and its own
// failure started another rejoin, with no end.
test("a refused rejoin is not tried again", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const moves = [h.app.openSession("s2"), h.app.open("nope")]
  // Taken now: the failed one is refused before the checks below wait on them.
  for (const m of moves) m.catch(() => {})
  await h.reply("s2", [user("two")], 1)
  h.removed("s2")
  await h.refuse("no chat nope")
  const opens = () => h.requests.filter((r) => r.type === "session.open").length
  await waitFor(() => opens() === 4, "the rejoin")
  await h.refuse("bad request")
  await Promise.allSettled(moves)
  await Bun.sleep(30)
  expect(opens()).toBe(4)
  expect(h.app.session!.session_id).toBe("s1")
})

// Round 5: back on the shown thread with nothing missed, a thought label
// removed meanwhile stayed: the server sends only the labels that exist.
test("going to another thread and back drops thought labels removed meanwhile", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  h.label("s1", "t1", "pondering")
  h.label("s1", "t2", "musing")
  expect(h.app.transcript.labels.get("t1")?.text).toBe("pondering")
  const moves = [h.app.openSession("s2"), h.app.openSession("s1")]
  await h.reply("s2", [user("two")], 1)
  await h.reply("s1", [user("one")], 1)
  // The server sends again the one that still exists.
  h.label("s1", "t2", "musing")
  await Promise.all(moves)
  expect(h.app.transcript.labels.has("t1")).toBe(false)
  expect(h.app.transcript.labels.get("t2")?.text).toBe("musing")
})

// Round 5: a close for this window comes named after the thread the
// connection is on. While the shown thread was still the old one, it was
// dropped, and the screen stayed after the switch with no script behind it.
heldReply("a close for this window sent while an overtaken attach's thread does not show yet is taken", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  h.answers["session.agent"] = { agent: undefined, events: [], next: 0 }
  h.screen("s1", "watch", "a1")
  expect(h.app.screens.has("watch")).toBe(true)
  const moves = [h.app.openSession("s2"), h.app.openSession("s2")]
  await h.reply("s2", [user("two")], 1)
  h.close("s2", "watch")
  await h.reply("s2", [], 1)
  await Promise.all(moves)
  expect(h.app.session!.session_id).toBe("s2")
  expect(h.app.screens.has("watch")).toBe(false)
})

/** From s1, s2 then s1 twice; s1 went on while the window was on s2. What `meanwhile` sends comes between the two s1 replies. */
async function backThroughAnother(h: ReturnType<typeof held>, start: Event[], meanwhile: () => number, change: Partial<SessionInfo> = {}) {
  const moves = [h.app.openSession("s2"), h.app.openSession("s1"), h.app.openSession("s1")]
  await h.reply("s2", [user("two")], 1)
  await h.reply("s1", [...start, user("more")], start.length + 1, change)
  const seq = meanwhile()
  await h.reply("s1", [], seq, change)
  await Promise.all(moves)
}

// Round 20: the held events withdrew r1 and asked a new r1 (ids are
// reused). The replay brought back the old card and its edit: Enter
// approved the new request with the old input.
heldReply("an approval withdrawn and asked again with the same id while the reply is held ends its edit", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one"), ask("r1")], 2)
  await first
  h.app.editing = "r1"
  h.app.composer.set('{"command":"pwd"}')
  await backThroughAnother(h, [user("one"), ask("r1")], () => {
    h.event("s1", 4, { kind: "approval_cancelled", request_id: "r1" })
    h.event("s1", 5, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "rm -rf build" } })
    return 5
  })
  expect(asks(h.app)).toEqual(["r1"])
  expect(h.app.cards[0]).toMatchObject({ kind: "approval", input: { command: "rm -rf build" } })
  expect(h.app.editing).toBeUndefined()
  expect(h.app.composer.text()).toBe("")
})

// Round 20: a box that came while the reply was held was replayed as
// history, under the screensaver, which stayed.
heldReply("an approval and a question held behind a reply close the screensaver", async () => {
  let t = 1_000_000
  const h = held(() => t)
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1, { busy: false })
  await first
  h.app.bindings = [{ key: "idle", description: "screensaver", after_ms: 1000 }]
  h.app.timers(t)
  t += 2000
  h.app.timers(t)
  h.ui({ kind: "screen", key: "saver", lines: [] } as UiMessage["piece"], "s1")
  expect(h.app.screens.has("saver")).toBe(true)
  await backThroughAnother(
    h,
    [user("one")],
    () => {
      h.event("s1", 3, ask("r1"))
      h.event("s1", 4, { kind: "question", request_id: "q1", questions: [{ question: "Which?", header: "Pick", multi_select: false, options: [{ label: "A", description: "" }] }] })
      return 4
    },
    { busy: false },
  )
  expect(asks(h.app)).toEqual(["r1", "q1"])
  expect(h.app.screens.has("saver")).toBe(false)
  expect(h.requests.some((r) => r.type === "ui.key" && r.key === "close" && r.view === "saver")).toBe(true)
})

// Round 20: a script's open_agent came right after the agent event, while
// both were held. It ran at once and found no agent; the view never opened.
heldReply("a script's action held behind a reply runs after the events before it", async () => {
  const h = held()
  h.answers["session.agent"] = { agent: undefined, events: [], next: 0 }
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const agent = { id: "a1", n: 1, name: "helper", kind: "general-purpose", state: "running" as const, started_at: 1000, tools: 0, tokens: 0, todos: [] }
  await backThroughAnother(h, [user("one")], () => {
    h.event("s1", 3, { kind: "agent", agent })
    h.ui({ kind: "action", name: "open_agent", arg: "a1" } as UiMessage["piece"], "s1")
    return 3
  })
  expect(h.app.agents.has("a1")).toBe(true)
  expect(h.app.viewing).toBe("a1")
})

// Round 20: a script's notice for the shown thread, while its reply was
// held, went on the transcript the replay then replaced.
heldReply("a notice held behind a reply shows after it", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  await backThroughAnother(h, [user("one")], () => {
    h.event("s1", 3, user("live"))
    h.ui({ kind: "notice", text: "from a script", level: "info" } as UiMessage["piece"], "s1")
    return 3
  })
  expect(texts(h.app)).toEqual(["one", "more", "live"])
  expect(h.app.transcript.items.at(-1)).toMatchObject({ kind: "notice", text: "from a script" })
})

// Round 20: after a failed switch, the window opened its thread again and
// rebuilt it from the reply: the error said just before went with it.
test("a failed switch says why after the shown thread is opened again", async () => {
  const h = held()
  const first = h.app.open("c-s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const move = h.app.openSession("s2")
  h.ui({ kind: "action", name: "open_chat", arg: "nope" } as UiMessage["piece"])
  await h.reply("s2", [user("two")], 1)
  h.removed("s2")
  await h.refuse("no chat nope")
  await waitFor(() => h.requests.filter((r) => r.type === "session.open").length === 4, "the rejoin")
  // The rejoin's reply takes a while to come.
  await Bun.sleep(10)
  // s1 went on meanwhile: the reply is shown afresh.
  await h.reply("s1", [user("one"), user("later")], 2)
  await move
  await waitFor(() => h.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("no chat nope")), "the error")
  expect(texts(h.app)).toEqual(["one", "later"])
})

// Round 20: the shown thread was closed while a switch waited for its
// reply. The window opened a new chat, which overtook the switch.
test("the shown thread closed while a switch waits for its reply ends on the thread asked for", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  const move = h.app.openSession("s2")
  h.removed("s1")
  await h.reply("s2", [user("two")], 1)
  await move
  await Bun.sleep(20)
  expect(h.app.session!.session_id).toBe("s2")
  expect(texts(h.app)).toEqual(["two"])
  expect(h.requests.filter((r) => r.type === "session.open")).toHaveLength(2)
})

// Round 7: the shown thread's reply was held when the plugin closed its
// screen; a later attach went to another thread and dropped the close.
test("a screen closed while the shown thread's reply is held stays closed when a later attach goes elsewhere", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  h.answers["session.agent"] = { agent: undefined, events: [], next: 0 }
  h.screen("s1", "watch", "a1")
  expect(h.app.screens.has("watch")).toBe(true)
  const moves = [h.app.openSession("s2"), h.app.openSession("s1"), h.app.openSession("s2")]
  await h.reply("s2", [user("two")], 1)
  await h.reply("s1", [user("one"), user("more")], 2)
  h.close("s1", "watch")
  await h.reply("s2", [user("two")], 1)
  await Promise.all(moves)
  expect(h.app.session!.session_id).toBe("s2")
  expect(h.app.screens.has("watch")).toBe(false)
})

// Round 8: the held shown thread was closed while a switch waited; the
// switch failed and the window showed the closed thread from what it held.
test("a held shown thread that is closed is not shown when the switch fails", async () => {
  const h = held()
  const first = h.app.openSession("s1")
  await h.reply("s1", [user("one")], 1)
  await first
  h.answers["session.agent"] = { agent: undefined, events: [], next: 0 }
  h.screen("s1", "watch", "a1")
  expect(h.app.screens.has("watch")).toBe(true)
  const moves = [h.app.openSession("s2"), h.app.openSession("s1"), h.app.openSession("s2")]
  // Taken now: the failed one is refused before the checks below wait on them.
  for (const m of moves) m.catch(() => {})
  await h.reply("s2", [user("two")], 1)
  await h.reply("s1", [user("one"), user("more")], 2)
  h.close("s1", "watch")
  h.removed("s1")
  await h.refuse("no chat nope")
  // The window opens a new chat in the closed thread's folder.
  await h.reply("s3", [], 0)
  await Promise.allSettled(moves)
  await waitFor(() => h.app.session?.session_id === "s3", "the new chat")
  expect(h.app.screens.has("watch")).toBe(false)
  expect(texts(h.app)).toEqual([])
  expect(h.requests.filter((r) => r.type === "session.open")).toHaveLength(5)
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
