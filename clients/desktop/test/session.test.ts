// The thread the window shows, on a server whose replies the test gives:
// opens that overtake each other, threads that go, and coming back after a
// drop. The TUI's switch, stranded and reconnect tests, without the input.

import { expect, test } from "bun:test"

import { ServerError } from "../src/connection/client"
import type { Agent, Chat, Event, SessionInfo, UiPiece } from "../src/protocol"
import { App } from "../src/state/app"
import type { Target } from "../src/state/session"
import { FakeLink, type Sent } from "./fake_link"
import { waitFor } from "./helpers"
import { noNative } from "./sdk_fakes"

type Open = Extract<Sent, { type: "session.open" }>

const info = (id: string, change: Partial<SessionInfo> = {}): SessionInfo => ({
  session_id: id,
  rev: 1,
  title: id,
  pinned: false,
  cwd: "/w",
  mode: "default",
  busy: true,
  waiting: false,
  attached_clients: 1,
  chat_id: `c-${id}`,
  ...change,
})
const chat = (id: string): Chat => ({ id, title: id, cwd: "/w", updated_at: 0, pinned: false })
const thread = (id: string): Target => ({ session_id: id, chat_id: `c-${id}`, cwd: "/w", title: id })
const user = (text: string): Event => ({ kind: "user", text })
const ask = (id: string, command = "ls", agent_id?: string): Event => ({ kind: "approval_needed", request_id: id, tool: "Bash", input: { command }, ...(agent_id ? { agent_id } : {}) })
const ended: Event = { kind: "turn_ended", usage: {}, cost_usd: 0.5, duration_ms: 1, context_used: 10, context_window: 200 }
const agent = (id: string, n: number, change: Partial<Agent> = {}): Agent => ({ id, n, name: id, kind: "general-purpose", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [], ...change })

/** An app on a server that holds `sessions` and answers an open, and a fetch of a subagent, only when told to. */
async function held(sessions = [info("s1"), info("s2"), info("s3")]) {
  let time = 1_000_000
  const fake = new FakeLink()
  const { sent } = fake
  /** The opens without an answer. */
  const opens = () => sent.filter((m): m is Open => m.type === "session.open" && !done.has(m.id))
  const done = new Set<number>()
  const answers: Record<string, unknown> = { "chats.list": { chats: [] } }
  const refusals: Record<string, string> = {}
  let live = sessions
  for (const type of ["chats.list", "sessions.list", "session.detach"] as const) {
    fake.answers.set(type, () => {
      if (refusals[type]) throw new ServerError("forbidden", refusals[type])
      return type === "sessions.list" ? { sessions: live } : (answers[type] ?? {})
    })
  }
  const app = new App(fake.link, noNative, () => time)
  fake.sessions(live, { full: true })
  await app.list()

  const oldest = async () => {
    await waitFor(() => opens().length > 0, "an open")
    const [open] = opens()
    done.add(open!.id)
    return open!
  }
  const h = {
    app,
    session: app.session,
    sent,
    answers,
    refusals,
    /** The fetches of subagents since the last drop. */
    fetches: () => sent.filter((m) => m.type === "session.agent" && !done.has(m.id)),
    answer: (id: number, result: unknown) => fake.answer(id, result),
    ui: (ui_id: string, piece: UiPiece, session_id?: string) => fake.ui({ ui_id, piece, ...(session_id ? { session_id } : {}) }),
    fail: (id: number, message: string) => fake.fail(id, new ServerError("not_found", message)),
    listed: (...changed: SessionInfo[]) => fake.sessions(changed),
    advance: (ms: number) => (time += ms),
    /** The opens sent so far, without id and folder. */
    asked: () => sent.flatMap((m) => (m.type === "session.open" ? [{ session_id: m.session_id, chat_id: m.chat_id, full: m.full }] : [])),
    /** The folder of each. */
    folders: () => sent.flatMap((m) => (m.type === "session.open" ? [m.cwd] : [])),
    detached: () => sent.flatMap((m) => (m.type === "session.detach" ? [m.session_id] : [])),
    /** Answers the oldest open; `next`: in the same chunk, right after it. */
    reply: async (id: string, transcript: Event[], change: Partial<SessionInfo> = {}, ...next: Event[]) => {
      const { id: request } = await oldest()
      fake.answer(request, { session: info(id, change), transcript, more: false, seq: 0 })
      for (const event of next) h.event(id, event)
      await Bun.sleep(1)
    },
    refuse: async (message: string) => {
      const { id } = await oldest()
      fake.fail(id, new ServerError("not_found", message))
      await Bun.sleep(1)
    },
    event: (session_id: string, event: Event) => fake.event(session_id, event),
    /** Another window closed thread `id`. */
    removed: (id: string) => {
      live = live.filter((s) => s.session_id !== id)
      fake.sessions([], { removed: [id] })
    },
    /** Drops the connection; the next one is a server with these threads, back when `until` is. */
    drop: (next: { sessions?: SessionInfo[]; until?: Promise<void> } = {}) => {
      live = next.sessions ?? live
      for (const { id } of sent) done.add(id)
      fake.lose()
      void (next.until ?? Bun.sleep(1)).then(() => {
        fake.back()
        fake.sessions(live, { full: true })
      })
    },
    /** Opens thread `id` and gives its transcript. */
    show: async (id: string, transcript: Event[], change: Partial<SessionInfo> = {}) => {
      const done = app.session.open(thread(id))
      await h.reply(id, transcript, change)
      await done
    },
    texts: () => app.session.page?.transcript.items.flatMap((i) => (i.kind === "user" || i.kind === "notice" ? [i.text] : [])),
    shown: () => app.session.info?.session_id,
    cards: () => app.session.cards.map((c) => c.requestId),
  }
  return h
}

test("an opened thread shows its whole transcript, then its live events, each once", async () => {
  const h = await held()
  const opened = h.session.open(thread("s1"))
  expect(h.session.opening?.session_id).toBe("s1")
  expect(h.session.page).toBeUndefined()
  // The live event comes in the reply's chunk.
  await h.reply("s1", [user("one")], {}, user("right after"))
  await opened
  h.event("s1", user("later"))
  h.event("s2", user("another thread's"))
  expect(h.texts()).toEqual(["one", "right after", "later"])
  expect(h.session.opening).toBeUndefined()
  expect(h.asked()).toEqual([{ session_id: "s1", chat_id: "c-s1", full: true }])
})

test("asking again for the thread being opened, or the one shown, sends nothing", async () => {
  const h = await held()
  const opens = [h.session.open(thread("s1")), h.session.open({ chat_id: "c-s1", cwd: "/w", title: "" })]
  await h.reply("s1", [user("one"), { kind: "agent", agent: agent("a1", 1) }])
  await Promise.all(opens)
  const page = h.session.page
  h.session.view("a1")
  await h.session.open(thread("s1"))
  // A click on the thread goes back from its subagent.
  expect(h.session.viewing).toBeUndefined()
  expect(h.session.page).toBe(page)
  expect(h.asked()).toHaveLength(1)
})

test("a click on the thread goes back from its subagent also while it opens again, and its folder is the one worked in", async () => {
  const h = await held()
  await h.show("s1", [{ kind: "agent", agent: agent("a1", 1) }])
  expect(h.app.threads.folder).toBe(h.session.info!.cwd)
  h.session.view("a1")
  h.drop()
  await waitFor(() => h.session.opening !== undefined, "the thread to open again")
  expect(h.session.viewing).toBe("a1")
  // It is not drawn as a switch.
  expect(h.session.switching).toBeUndefined()
  void h.session.open(thread("s1"))
  expect(h.session.viewing).toBeUndefined()
  expect(h.asked()).toHaveLength(2)
  void h.session.open(thread("s2"))
  expect(h.session.switching?.session_id).toBe("s2")
})

test("a stale reply is ignored and its events are not shown", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  const moves = [h.session.open(thread("s2")), h.session.open(thread("s3"))]
  await h.reply("s2", [user("two")], {}, user("two more"))
  expect(h.shown()).toBe("s1")
  expect(h.texts()).toEqual(["one"])
  await h.reply("s3", [user("three")])
  await Promise.all(moves)
  expect(h.shown()).toBe("s3")
  expect(h.texts()).toEqual(["three"])
  // The server moved the window each time: it leaves none itself.
  expect(h.detached()).toEqual([])
})

test("back on the shown thread through another, what it missed shows, once and in order", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.ui("n1", { kind: "notice", text: "from a plugin", level: "info" }, "s1")
  h.session.page!.toggle("user:1")
  h.session.page!.place = { at: "block", key: "user:1", offset: 7 }
  const moves = ["s2", "s1", "s2", "s1"].map((id) => h.session.open(thread(id)))
  await h.reply("s2", [user("two")])
  // An overtaken reply for it: what follows is not shown on a page with a gap.
  await h.reply("s1", [user("one"), user("missed"), ask("r1")], {}, user("live"))
  expect(h.texts()).toEqual(["one", "from a plugin"])
  await h.reply("s2", [user("two")])
  await h.reply("s1", [user("one"), user("missed"), ask("r1"), user("live")])
  await Promise.all(moves)
  expect(h.shown()).toBe("s1")
  // The window's own notice stays where it was, and so does what the user did.
  expect(h.texts()).toEqual(["one", "from a plugin", "missed", "live"])
  expect(h.cards()).toEqual(["r1"])
  expect(h.session.page!.isOpen("user:1")).toBe(true)
  expect(h.session.page!.place).toEqual({ at: "block", key: "user:1", offset: 7 })
})

test("a failed open leaves the shown thread, still followed, and says why", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  const page = h.session.page
  const move = h.session.open({ chat_id: "nope", cwd: "/w", title: "Old chat" })
  await waitFor(() => h.session.opening === undefined, "the refusal")
  await move
  // Not among the chats this connection named: nothing was sent.
  expect(h.session.problem).toBe("Could not open Old chat: h7-server no longer has it")
  const again = h.session.open(thread("s2"))
  expect(h.session.problem).toBeUndefined()
  await h.refuse("it broke")
  await again
  expect(h.session.problem).toBe("Could not open s2: it broke")
  h.event("s1", user("later"))
  expect(h.session.page).toBe(page)
  expect(h.texts()).toEqual(["one", "later"])
  expect(h.asked()).toHaveLength(2)
})

test("a failed open after an overtaken one goes back to the shown thread, and still says why", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  const moves = [h.session.open(thread("s2")), h.session.open(thread("s3"))]
  await h.reply("s2", [user("two")])
  await h.refuse("it broke")
  expect(h.asked().at(-1)).toEqual({ session_id: "s1", chat_id: "c-s1", full: true })
  await h.reply("s1", [user("one"), user("missed")])
  await Promise.all(moves)
  expect(h.texts()).toEqual(["one", "missed"])
  expect(h.session.problem).toContain("it broke")
  h.event("s1", user("later"))
  expect(h.texts()).toEqual(["one", "missed", "later"])
  expect(h.asked()).toHaveLength(4)
})

test("a thread that cannot be gone back to gives way to the home screen, tried once", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  const moves = [h.session.open(thread("s2")), h.session.open(thread("s3"))]
  await h.reply("s2", [user("two")])
  await h.refuse("it broke")
  await h.refuse("this one too")
  await Promise.all(moves)
  expect(h.session.page).toBeUndefined()
  expect(h.session.problem).toBe("Could not open s1: this one too")
  expect(h.asked()).toHaveLength(4)
  // The connection was on s2: it leaves it.
  expect(h.detached()).toEqual(["s2"])
})

test("the shown thread closed while another opens: the other shows", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  const move = h.session.open(thread("s2"))
  h.removed("s1")
  expect(h.shown()).toBe("s1")
  await h.reply("s2", [user("two")])
  await move
  expect(h.shown()).toBe("s2")
  expect(h.session.problem).toBeUndefined()
  expect(h.asked()).toHaveLength(2)
})

test("the shown thread closed while another fails to open: the home screen, no new chat", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  const moves = [h.session.open(thread("s2")), h.session.open(thread("s3"))]
  await h.reply("s2", [user("two")])
  h.removed("s1")
  h.removed("s2")
  await h.refuse("it broke")
  await Promise.all(moves)
  expect(h.session.page).toBeUndefined()
  expect(h.session.problem).toContain("it broke")
  expect(h.asked()).toHaveLength(3)
  expect(h.detached()).toEqual([])
})

test("a thread closed in another window shows the home screen, with the reason", async () => {
  const h = await held()
  await h.show("s1", [user("one"), ask("r1")])
  h.event("s1", { kind: "ended", reason: "closed" })
  expect(h.cards()).toEqual([])
  h.removed("s2")
  expect(h.shown()).toBe("s1")
  h.removed("s1")
  expect(h.shown()).toBeUndefined()
  expect(h.session.page).toBeUndefined()
  expect(h.session.problem).toBe("s1 was closed.")
  await Bun.sleep(1)
  expect(h.detached()).toEqual([])
  // Another opens as ever.
  await h.show("s3", [user("three")])
  expect(h.session.problem).toBeUndefined()
})

test("a thread that is not listed yet is not taken for closed", async () => {
  const h = await held()
  h.answers["chats.list"] = { chats: [chat("c-old")] }
  const move = h.session.open({ chat_id: "c-old", cwd: "/w", title: "Old" })
  await h.reply("s9", [user("old")], { chat_id: "c-old" })
  await move
  h.listed(info("s2", { rev: 5 }))
  expect(h.shown()).toBe("s9")
})

// The server makes a new chat for an id it no longer has: nobody asked for it.
test("a thread that went as it was asked for opens nothing in its place", async () => {
  const h = await held([info("s1"), info("s2", { chat_id: undefined })])
  await h.show("s1", [user("one")])
  const move = h.session.open({ session_id: "s2", cwd: "/w", title: "s2" })
  expect(h.asked().at(-1)).toEqual({ session_id: "s2", chat_id: undefined, full: true })
  await h.reply("s7", [], { chat_id: undefined })
  await h.reply("s1", [user("one")])
  await move
  expect(h.shown()).toBe("s1")
  expect(h.session.problem).toBe("Could not open s2: it was closed")
  // One known to be gone, with no chat, is not even asked for.
  h.removed("s2")
  const opens = h.asked().length
  await h.session.open({ session_id: "s2", cwd: "/w", title: "s2" })
  expect(h.asked()).toHaveLength(opens)
  expect(h.session.problem).toContain("closed")
})

test("home leaves the thread, and an open on its way does not show", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.session.home()
  expect(h.session.info).toBeUndefined()
  expect(h.session.page).toBeUndefined()
  expect(h.detached()).toEqual(["s1"])
  h.event("s1", user("late"))
  const move = h.session.open(thread("s2"))
  h.session.home()
  expect(h.session.opening).toBeUndefined()
  // Which thread to leave is known once the reply is there.
  expect(h.detached()).toEqual(["s1"])
  await h.reply("s2", [user("two")])
  await move
  expect(h.session.page).toBeUndefined()
  expect(h.detached()).toEqual(["s1", "s2"])
  // And back.
  await h.show("s1", [user("one")])
  expect(h.shown()).toBe("s1")
})

test("home, then the same thread before the first reply: it shows and is not left", async () => {
  const h = await held()
  const moves = [h.session.open(thread("s1"))]
  h.session.home()
  moves.push(h.session.open(thread("s1")))
  await h.reply("s1", [user("one")])
  expect(h.session.page).toBeUndefined()
  await h.reply("s1", [user("one")])
  await Promise.all(moves)
  expect(h.texts()).toEqual(["one"])
  expect(h.detached()).toEqual([])
})

test("cards come, are replaced in place, and go when answered or withdrawn", async () => {
  const h = await held()
  await h.show("s1", [user("one"), ask("r1")])
  expect(h.session.cards[0]).toMatchObject({ kind: "approval", tool: "Bash", input: { command: "ls" } })
  // It was waiting already: when it came is not known.
  expect(h.session.cards[0]!.at).toBeUndefined()
  h.event("s1", { kind: "question", request_id: "q1", questions: [{ question: "Which?", header: "Pick", multi_select: false, options: [] }] })
  h.event("s1", ask("r2", "ls", "a1"))
  const before = h.session.cards
  h.event("s1", ask("r1", "rm -rf build"))
  expect(h.cards()).toEqual(["r1", "q1", "r2"])
  expect(h.session.cards[0]).toMatchObject({ input: { command: "rm -rf build" }, at: 1_000_000 })
  // Replaced, never changed in place.
  expect(before[0]).toMatchObject({ input: { command: "ls" } })
  h.event("s1", { kind: "approval_resolved", request_id: "r1" })
  expect(h.cards()).toEqual(["q1", "r2"])
  // A subagent may still ask after the main turn ends.
  h.event("s1", ended)
  expect(h.cards()).toEqual(["r2"])
  h.event("s1", { kind: "approval_cancelled", request_id: "r2" })
  expect(h.cards()).toEqual([])
})

test("opening a thread keeps the asks its subagents still wait on, and no stale one", async () => {
  const h = await held()
  await h.show("s1", [user("split the work"), ended, ask("r1", "ls", "a1"), ask("r2")], { busy: false, waiting: true })
  expect(h.cards()).toEqual(["r1", "r2"])
  await h.show("s2", [user("hi"), ask("r3"), ask("r4", "ls", "a1")], { busy: false, waiting: false })
  expect(h.cards()).toEqual(["r4"])
})

test("the turn's clock and tokens, the context and the cost follow the thread", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.event("s1", { kind: "usage", output_tokens: 500 })
  h.advance(60_000)
  expect(h.session.turn).toEqual({ started: 1_000_000, tokens: 500 })
  // Another busy thread has a clock of its own.
  await h.show("s2", [user("two"), ended, user("more")])
  expect(h.session.turn).toEqual({ started: 1_060_000, tokens: 0 })
  expect(h.session.context).toEqual({ used: 10, window: 200 })
  expect(h.session.cost).toBe(0.5)
  h.event("s2", { kind: "usage", output_tokens: 20 })
  h.advance(5000)
  h.event("s2", { kind: "status", mode: "plan", model: "opus", busy: false })
  expect(h.session.turn).toEqual({ tokens: 20, worked: 5000 })
  expect(h.session.info).toMatchObject({ mode: "plan", model: "opus", busy: false })
  // How long a turn that ended out of sight took is not said.
  await h.show("s3", [user("three")], { busy: false })
  expect(h.session.turn).toEqual({ tokens: 0 })
  expect(h.session.context).toEqual({ used: 0, window: 0 })
})

test("a turn over within a second has no time to say", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.advance(900)
  h.event("s1", { kind: "status", mode: "default", model: "opus", busy: false })
  expect(h.session.turn).toEqual({ tokens: 0 })
})

test("the newest record of the thread wins", async () => {
  const h = await held()
  await h.show("s1", [{ kind: "status", mode: "old", model: "old", busy: false }], { rev: 3, model: "opus" })
  expect(h.session.info).toMatchObject({ model: "opus", mode: "default", busy: true })
  h.listed(info("s1", { rev: 5, title: "five" }))
  h.listed(info("s1", { rev: 4, title: "four" }))
  expect(h.session.info!.title).toBe("five")
  h.listed(info("s1", { rev: 6, title: "six" }))
  expect(h.session.info!.title).toBe("six")
})

test("a streamed word does not tell the whole window", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.event("s1", { kind: "text_delta", text: "Hel" })
  let told = 0
  h.session.watch.on(() => told++)
  h.event("s1", { kind: "text_delta", text: "lo" })
  h.event("s1", { kind: "agent_event", agent_id: "a1", index: 0, event: user("go") })
  expect(told).toBe(0)
  h.event("s1", { kind: "usage", output_tokens: 1 })
  expect(told).toBe(1)
})

test("a plugin's notice shows in its thread's chat only", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  const notice = (text: string, session_id?: string) => h.ui(text, { kind: "notice", text, level: "warn" }, session_id)
  notice("mine", "s1")
  notice("another's", "s2")
  notice("everyone's")
  expect(h.texts()).toEqual(["one", "mine", "everyone's"])
})

test("what the server says to every window on the home screen waits for a thread, each once", async () => {
  const h = await held()
  const notice = (text: string, session_id?: string) => h.ui(text, { kind: "notice", text, level: "warn" }, session_id)
  notice("could not reopen x")
  notice("could not reopen x")
  notice("a rule is dead")
  notice("of a thread not shown", "s2")
  expect(h.session.notices.map((n) => n.text)).toEqual(["could not reopen x", "a rule is dead"])
  await h.show("s1", [user("one")])
  expect(h.texts()).toEqual(["one", "could not reopen x", "a rule is dead"])
  expect(h.session.notices).toEqual([])
  // Said once: another thread does not say it again.
  await h.show("s2", [user("two")])
  expect(h.texts()).toEqual(["two"])
})

test("a problem goes when the user dismisses it, and the thread stays", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  await h.session.open({ chat_id: "nope", cwd: "/w", title: "Old chat" })
  h.event("s1", user("later"))
  expect(h.session.problem).toContain("Old chat")
  let told = 0
  h.session.watch.on(() => told++)
  h.session.dismiss()
  expect([h.session.problem, told, h.shown()]).toEqual([undefined, 1, "s1"])
})

// Subagents.

test("the subagents that had ended when the user last wrote are the past ones, live and in a replay", async () => {
  const h = await held()
  const said = (id: string, n: number, state: "running" | "failed" | "done"): Event => ({ kind: "agent", agent: agent(id, n, { state }) })
  await h.show("s1", [user("one"), said("a1", 1, "failed"), said("a2", 2, "running"), user("two"), said("a3", 3, "failed")])
  expect([...h.session.past]).toEqual(["a1"])
  h.event("s1", said("a2", 2, "done"))
  expect([...h.session.past]).toEqual(["a1"])
  h.event("s1", user("three"))
  expect([...h.session.past]).toEqual(["a1", "a2", "a3"])
  h.event("s1", said("a1", 1, "running"))
  expect([...h.session.past]).toEqual(["a2", "a3"])
  await h.show("s2", [user("other")])
  expect([...h.session.past]).toEqual([])
})

const task: Event = { kind: "tool_call", id: "a1", name: "Task", input: { prompt: "Look for the bug" } }

test("a subagent's page is fetched when it did not all come live, and what comes meanwhile is after it", async () => {
  const h = await held()
  await h.show("s1", [task, { kind: "agent", agent: agent("a2", 2) }, { kind: "agent", agent: agent("a1", 1) }])
  expect(h.session.agents.map((a) => a.id)).toEqual(["a1", "a2"])
  expect(h.session.agentBrief("a1")).toBe("Look for the bug")
  expect(h.session.agentBrief("a2")).toBe("")
  h.session.view("nobody")
  expect(h.session.viewing).toBeUndefined()
  h.session.view("a1")
  expect(h.session.viewing).toBe("a1")
  const empty = h.session.agentPage("a1")!
  empty.toggle("user:1")
  expect(h.session.agentPage("a1")).toBe(empty)
  expect(h.fetches()).toMatchObject([{ type: "session.agent", session_id: "s1", agent_id: "a1" }])
  // The copy has the first of these already.
  h.event("s1", { kind: "agent_event", agent_id: "a1", index: 1, event: user("two") })
  h.event("s1", { kind: "agent_event", agent_id: "a1", index: 2, event: user("three") })
  h.answer(h.fetches()[0]!.id, { agent: agent("a1", 1, { tools: 4 }), events: [user("one"), user("two")], more: false, next: 2 })
  await Bun.sleep(1)
  const page = h.session.agentPage("a1")!
  expect(page).not.toBe(empty)
  expect(page.isOpen("user:1")).toBe(true)
  expect(page.transcript.items.map((i) => i.kind === "user" && i.text)).toEqual(["one", "two", "three"])
  expect(h.session.agents[0]!.tools).toBe(4)
  // Whole now: not asked for again.
  h.session.view(undefined)
  h.session.view("a1")
  expect(h.fetches()).toHaveLength(1)
})

test("a subagent seen from its first event is not fetched; one that cannot be says so", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.event("s1", { kind: "agent", agent: agent("a1", 1) })
  h.event("s1", { kind: "agent_event", agent_id: "a1", index: 0, event: user("go") })
  h.session.view("a1")
  expect(h.fetches()).toHaveLength(0)
  h.event("s1", { kind: "agent", agent: agent("a2", 2) })
  h.session.view("a2")
  h.fail(h.fetches()[0]!.id, "no such agent")
  await Bun.sleep(1)
  // On its page, where the user looks, and not in the main chat.
  expect(h.session.agentProblem("a2")).toBe("Could not load this agent's messages: no such agent")
  expect(h.session.agentProblem("a1")).toBeUndefined()
  expect(h.texts()).toEqual(["one"])
  // Tried again.
  h.session.view("a2")
  expect(h.fetches()).toHaveLength(2)
  expect(h.session.agentProblem("a2")).toBeUndefined()
  h.answer(h.fetches()[1]!.id, { agent: agent("a2", 2), events: [user("look")], more: false, next: 1 })
  await Bun.sleep(1)
  expect(h.session.agentProblem("a2")).toBeUndefined()
  expect(h.session.agentPage("a2")!.transcript.items).toHaveLength(1)
})

test("a subagent's reply after a switch changes nothing", async () => {
  const h = await held()
  await h.show("s1", [{ kind: "agent", agent: agent("a1", 1) }])
  h.session.view("a1")
  const late = h.fetches()[0]!.id
  await h.show("s2", [user("two")])
  expect(h.session.viewing).toBeUndefined()
  h.answer(late, { agent: agent("a1", 1), events: [user("late")], more: false, next: 1 })
  await Bun.sleep(1)
  expect(h.session.agents).toEqual([])
  expect(h.session.agentPage("a1")!.transcript.items).toEqual([])
})

// Coming back after a drop.

const back = (h: Awaited<ReturnType<typeof held>>) => waitFor(() => h.app.status === "connected" && h.app.listed, "the reconnect")

test("after a drop the thread opens again, shown until then, with what it missed once", async () => {
  const h = await held()
  await h.show("s1", [user("one"), ask("r1")])
  const card = h.session.cards[0]
  h.session.page!.toggle("user:1")
  const page = h.session.page
  h.drop()
  expect(h.session.page).toBe(page)
  expect(h.shown()).toBe("s1")
  await back(h)
  await h.reply("s1", [user("one"), user("while away"), ask("r1")], {}, user("and now"))
  expect(h.texts()).toEqual(["one", "while away", "and now"])
  expect(h.session.page).not.toBe(page)
  expect(h.session.page!.isOpen("user:1")).toBe(true)
  // Still the same request: the same card.
  expect(h.session.cards).toEqual([card!])
  expect(h.session.cards[0]).toBe(card!)
  expect(h.asked()).toEqual([
    { session_id: "s1", chat_id: "c-s1", full: true },
    { session_id: "s1", chat_id: "c-s1", full: true },
  ])
})

test("a subagent's page stays through a drop, and is fetched again", async () => {
  const h = await held()
  await h.show("s1", [{ kind: "agent", agent: agent("a1", 1) }])
  h.session.view("a1")
  h.session.agentPage("a1")!.toggle("user:1")
  h.drop()
  await back(h)
  await h.reply("s1", [{ kind: "agent", agent: agent("a1", 1) }])
  expect(h.session.viewing).toBe("a1")
  expect(h.fetches()).toHaveLength(1)
  // The fetch that the drop ended is not a failure to tell.
  expect(h.texts()).toEqual([])
  expect(h.session.agentPage("a1")!.isOpen("user:1")).toBe(true)
})

// The connection is not on the thread then: each click added an error to the main chat.
test("a subagent opened while the link is down, or before the thread is open again, is fetched once after it", async () => {
  const h = await held()
  const log: Event[] = [{ kind: "agent", agent: agent("a1", 1) }]
  await h.show("s1", log)
  h.drop()
  h.session.view("a1")
  h.session.view(undefined)
  await back(h)
  await waitFor(() => h.asked().length === 2, "the open")
  h.session.view("a1")
  await Bun.sleep(1)
  expect(h.fetches()).toHaveLength(0)
  await h.reply("s1", log)
  expect(h.session.viewing).toBe("a1")
  expect(h.fetches()).toHaveLength(1)
  expect(h.texts()).toEqual([])
})

// The Rust core knows a thread's folder and its chat's as the server wrote
// each, and Claude writes a chat's with its links followed.
test("a thread is opened in the folder this connection named it by, not the one it had before", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.drop({ sessions: [info("s1", { cwd: "/moved", rev: 9 })] })
  await h.reply("s1", [user("one")], { cwd: "/moved", rev: 9 })
  h.answers["chats.list"] = { chats: [{ ...chat("c-s1"), cwd: "/private/w" }, { ...chat("c-none"), cwd: "" }] }
  h.drop({ sessions: [] })
  await h.reply("s8", [user("one")], { chat_id: "c-s1", cwd: "/private/w" })
  expect(h.shown()).toBe("s8")
  const move = h.session.open({ chat_id: "c-none", cwd: "/w", title: "none" })
  await h.reply("s9", [], { chat_id: "c-none", cwd: "" })
  await move
  expect(h.folders()).toEqual(["/w", "/moved", "/private/w", ""])
})

test("a thread the next server does not hold is opened by its chat, named first", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.answers["chats.list"] = { chats: [chat("c-s1")] }
  h.drop({ sessions: [] })
  await h.reply("s8", [user("one")], { chat_id: "c-s1", busy: false })
  expect(h.shown()).toBe("s8")
  expect(h.asked().at(-1)).toEqual({ session_id: undefined, chat_id: "c-s1", full: true })
  const types = h.sent.map((m) => m.type)
  expect(types.lastIndexOf("chats.list")).toBeLessThan(types.lastIndexOf("session.open"))
  h.event("s8", user("next"))
  expect(h.texts()).toEqual(["one", "next"])
})

test("a thread neither listed nor stored any more shows the home screen, and makes no new chat", async () => {
  for (const chat_id of ["c-s1", undefined]) {
    const h = await held([info("s1", { chat_id })])
    const opened = h.session.open({ session_id: "s1", ...(chat_id ? { chat_id } : {}), cwd: "/w", title: "s1" })
    await h.reply("s1", [user("one")], { chat_id })
    await opened
    h.drop({ sessions: [] })
    await waitFor(() => h.session.page === undefined, "the home screen")
    expect(h.session.problem).toContain("Could not open s1")
    expect(h.asked()).toHaveLength(1)
  }
})

test("a thread that cannot be opened again shows the home screen, with the reason", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.drop()
  await back(h)
  await h.refuse("its folder is gone")
  expect(h.session.page).toBeUndefined()
  expect(h.session.problem).toBe("Could not open s1: its folder is gone")
})

test("a thread asked for before or during the drop is the one that opens", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  const before = h.session.open(thread("s2"))
  let up = () => {}
  h.drop({ until: new Promise((resolve) => (up = resolve)) })
  await before
  // The drop is no refusal: it is still on its way.
  expect(h.session.opening?.session_id).toBe("s2")
  expect(h.session.problem).toBeUndefined()
  await h.session.open(thread("s3"))
  expect(h.asked()).toHaveLength(2)
  up()
  await h.reply("s3", [user("three")])
  expect(h.shown()).toBe("s3")
  expect(h.asked()).toHaveLength(3)
})

test("home during a drop stays home", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  let up = () => {}
  h.drop({ until: new Promise((resolve) => (up = resolve)) })
  h.session.home()
  up()
  await back(h)
  await Bun.sleep(5)
  expect(h.session.page).toBeUndefined()
  expect(h.asked()).toHaveLength(1)
  expect(h.detached()).toEqual([])
})

test("a second drop while the thread opens again: the next connection opens it", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.drop()
  await waitFor(() => h.asked().length === 2, "the open")
  h.drop()
  await waitFor(() => h.asked().length === 3, "the next open")
  await h.reply("s1", [user("one"), user("two")])
  expect(h.texts()).toEqual(["one", "two"])
  expect(h.session.opening).toBeUndefined()
})

test("a thread list refused after a drop does not keep the thread from opening again", async () => {
  const h = await held()
  await h.show("s1", [user("one")])
  h.refusals["sessions.list"] = "no"
  h.drop()
  await h.reply("s1", [user("one"), user("two")])
  expect(h.texts()).toEqual(["one", "two"])
})

test("chats known before a drop are asked for again: only named ones open", async () => {
  const h = await held()
  h.answers["chats.list"] = { chats: [chat("c-old")] }
  await h.app.threads.loadChats()
  const lists = () => h.sent.filter((m) => m.type === "chats.list").length
  h.drop()
  await waitFor(() => lists() === 2 && h.app.threads.chatsListed, "the chats again")
  const move = h.session.open({ chat_id: "c-old", cwd: "/w", title: "Old" })
  await h.reply("s9", [user("old")], { chat_id: "c-old" })
  await move
  expect(h.texts()).toEqual(["old"])
  expect(lists()).toBe(2)
})

test("tool output is joined mid-line", async () => {
  const h = await held()
  await h.show("s1", [])
  h.event("s1", { kind: "tool_call", id: "t1", name: "Bash", input: { command: "make" } })
  for (const text of ["working", " 50%"]) h.event("s1", { kind: "tool_output", id: "t1", text })
  expect(h.session.page!.transcript.tool("t1")?.live).toEqual(["working 50%"])
})
