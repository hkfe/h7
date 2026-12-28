// The user's answers on their way: what is sent, what a refusal does to the
// card, and what is kept meanwhile. The TUI's approval tests
// (clients/tui/test/app.test.ts and reconnect.test.ts), without its keys.
// The refusals are the Rust core's own words: src-tauri/src/bridge.rs and
// src-tauri/src/gate/asks.rs.

import { afterEach, expect, test } from "bun:test"

import { Client, ServerError } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { ClientMessage, ErrorCode, Event, SessionInfo } from "../src/protocol"
import { App } from "../src/state/app"
import { GUARD_MS, MODES, refusal } from "../src/state/asks"
import type { Approval, Asking } from "../src/state/cards"
import { approvalOptions } from "../src/state/cards"
import { modeSays } from "../src/ui/says"
import { freshHome, type Reply, sessionInfo, TestServer, waitFor } from "./helpers"
import { trustPick } from "./mock_gate"
import { noNative } from "./mock"
import { socketTransport } from "./socket"

type Asked = Exclude<ClientMessage, { type: "hello" }>

const GONE = "nothing waits for this answer: it was answered or withdrawn"
const DECLINED = "declined in the system's dialog"

const ask = (request_id: string, more: Record<string, unknown> = {}) => ({ kind: "approval_needed", request_id, tool: "Bash", input: { command: "ls", timeout: 5 }, ...more }) as Event
const question = (request_id: string, more: Record<string, unknown> = {}) =>
  ({
    kind: "question",
    request_id,
    questions: [{ question: "Which colour?", header: "Colour", multi_select: false, options: ["Red", "Blue"].map((label) => ({ label, description: "" })) }],
    ...more,
  }) as Event
const resolved = (request_id: string): Event => ({ kind: "approval_resolved", request_id }) as Event

let end: (() => Promise<void>) | undefined
afterEach(async () => {
  await end?.()
  end = undefined
})

/** A window on thread s1 of a server that keeps each answer waiting until the test replies. */
async function window(...events: Event[]) {
  /** The answers on their way, oldest first. */
  const held: { message: Asked; reply: Reply }[] = []
  const threads = new Map<string, { info: SessionInfo; log: Event[] }>()
  for (const id of ["s1", "s2"]) threads.set(id, { info: sessionInfo(id, { chat_id: `c-${id}`, busy: true, waiting: true }), log: [] })
  threads.get("s1")!.log = events
  /** An open is answered only once this is over. */
  let opens: Promise<void> = Promise.resolve()
  const infos = () => [...threads.values()].map((t) => t.info)
  const server = await new TestServer(freshHome(), {
    answer: (message, reply) => {
      if (message.type === "sessions.list") return reply({ type: "ok", result: { sessions: infos() } })
      if (message.type === "session.open") {
        const { info, log } = threads.get(message.session_id!)!
        return void opens.then(() => reply({ type: "ok", result: { session: info, transcript: log, more: false, seq: 1 } }))
      }
      if (["session.approve", "session.answer", "session.set_mode", "ui.reply"].includes(message.type)) return void held.push({ message, reply })
      reply({ type: "ok", result: {} })
    },
  }).listen()
  const connect = () => Client.connect(socketTransport(server.home))
  const link = new Link(await connect(), { connect, sleep: () => Bun.sleep(1) })
  let time = 1_000_000
  const app = new App(link, noNative, () => time)
  end = async () => {
    link.close()
    await server.close()
  }
  await app.list()
  const open = (id: string) => app.session.open({ session_id: id, chat_id: `c-${id}`, cwd: "/w", title: id })
  await open("s1")
  const w = {
    app,
    link,
    asks: app.asks,
    session: app.session,
    server,
    held,
    open,
    threads,
    advance: (ms: number) => void (time += ms),
    /** Opens wait until the function returned is called. */
    holdOpens: () => {
      let go = () => {}
      opens = new Promise((resolve) => (go = resolve))
      return go
    },
    /** Everything sent both ways so far has come. */
    sync: async () => {
      await link.request({ type: "sessions.list" })
      await Bun.sleep(0)
    },
    /** Something happens in thread `id`. */
    play: async (id: string, ...events: Event[]) => {
      threads.get(id)!.log.push(...events)
      server.say(...events.map((event) => ({ type: "event" as const, session_id: id, seq: 2, event })))
      await w.sync()
    },
    pick: async (ui_id: string, folder = "/w", more: Record<string, unknown> = {}) => {
      server.say({ type: "ui", ui_id, piece: { ...trustPick(folder), ...more } } as never)
      await w.sync()
    },
    /** The answers sent, without their ids. */
    sent: async (): Promise<Record<string, unknown>[]> => {
      await w.sync()
      return server.received.filter((m) => ["session.approve", "session.answer", "session.set_mode", "ui.reply"].includes(m.type)).map(({ id: _, ...rest }) => rest)
    },
    next: async () => {
      await waitFor(() => held.length > 0, "an answer")
      return held.shift()!
    },
    take: async () => {
      ;(await w.next()).reply({ type: "ok", result: {} })
      await w.sync()
    },
    refuse: async (message: string, code: ErrorCode = "forbidden") => {
      ;(await w.next()).reply({ type: "error", code, message })
      await w.sync()
    },
    approval: (at = 0) => app.session.cards[at] as Approval,
    asking: (at = 0) => app.session.cards[at] as Asking,
    ids: () => app.session.cards.map((card) => card.requestId),
    notices: () => app.session.page!.transcript.items.flatMap((item) => (item.kind === "notice" ? [item.text] : [])),
  }
  return w
}

const YES = { type: "session.approve", session_id: "s1", request_id: "r1", decision: "allow" }

test("yes allows, and the card stays until the server says it was answered", async () => {
  const w = await window(ask("r1"))
  const card = w.approval()
  expect(w.asks.of(card)).toMatchObject({ stage: "open", shows: "options", choice: 0 })
  w.asks.choose(card, approvalOptions(card)[0]!)
  expect(w.asks.of(card).stage).toBe("sending")
  expect(await w.sent()).toEqual([YES])
  await w.take()
  expect(w.ids()).toEqual(["r1"])
  expect(w.asks.of(card).stage).toBe("sending")
  await w.play("s1", resolved("r1"))
  expect(w.ids()).toEqual([])
  expect(w.notices()).toEqual([])
})

test("an ask takes one answer at a time, and what is written then changes nothing", async () => {
  const w = await window(ask("r1"), ask("r2"))
  const [one, two] = [w.approval(0), w.approval(1)]
  const yes = approvalOptions(one)[0]!
  w.asks.choose(one, yes)
  w.asks.choose(one, yes)
  w.asks.deny(one)
  w.asks.change(one, { choice: 1, reason: "late" })
  expect(w.asks.of(one)).toMatchObject({ choice: 0, reason: "" })
  // Another ask has an answer of its own.
  w.asks.choose(two, yes)
  expect(await w.sent()).toEqual([YES, { ...YES, request_id: "r2" }])
  // Each refusal is for its own card.
  await w.refuse(DECLINED)
  expect(w.asks.of(one).said?.kind).toBe("declined")
  expect(w.asks.of(two)).toMatchObject({ stage: "sending", said: undefined })
})

test("don't ask again: the session's goes without a scope, the others with theirs and a dialog", async () => {
  const w = await window(ask("r1", { always: "ls", always_scopes: ["session", "folder", "global"] }))
  const card = w.approval()
  const options = approvalOptions(card)
  for (const [at, stage] of [[1, "sending"], [2, "dialog"], [3, "dialog"]] as const) {
    w.asks.choose(card, options[at]!)
    expect(w.asks.of(card).stage).toBe(stage)
    await w.refuse(DECLINED)
  }
  const always = { ...YES, decision: "always" }
  expect(await w.sent()).toEqual([always, { ...always, scope: "folder" }, { ...always, scope: "global" }])
})

test("no asks for a reason first, and sends what was written or that Claude is to stop", async () => {
  const w = await window(ask("r1"), ask("r2"))
  for (const [at, reason, said] of [[0, " use make ", "The user said no, and what to do instead: use make"], [1, " ", "The user said no. Stop here: they will say what to do instead."]] as const) {
    const card = w.approval(at)
    w.asks.choose(card, approvalOptions(card).at(-1)!)
    expect(w.asks.of(card)).toMatchObject({ stage: "open", shows: "reason" })
    w.asks.change(card, { reason })
    w.asks.deny(card)
    expect((await w.sent()).at(-1)).toEqual({ ...YES, request_id: card.requestId, decision: "deny", reason: said })
  }
})

test("an edited input goes whole and with a dialog; one left as it was is a plain yes", async () => {
  const w = await window(ask("r1"))
  const card = w.approval()
  w.asks.change(card, { shows: "edit", edits: new Map([["command", "ls"]]) })
  w.asks.allowEdited(card)
  expect(w.asks.of(card).stage).toBe("sending")
  await w.refuse(DECLINED)
  w.asks.change(card, { edits: new Map([["command", "ls -l"]]) })
  w.asks.allowEdited(card)
  expect(w.asks.of(card).stage).toBe("dialog")
  expect(await w.sent()).toEqual([YES, { ...YES, input: { command: "ls -l", timeout: 5 } }])
  // Too long for the dialog: what was written stays, to be made shorter.
  await w.refuse("the edited input changes more than can be shown")
  expect(w.asks.of(card)).toMatchObject({ stage: "open", shows: "edit", said: { kind: "large" } })
  expect(w.asks.of(card).edits.get("command")).toBe("ls -l")
})

test("a yes to an input that was cut waits for allow to be typed", async () => {
  const w = await window(ask("r1", { cut: true, always: "ls" }))
  const card = w.approval()
  w.asks.choose(card, approvalOptions(card)[1]!)
  expect(w.asks.of(card)).toMatchObject({ stage: "open", shows: "allow", allow: { typed: "" } })
  expect(w.asks.confirm(card)).toBe(false)
  w.asks.change(card, { allow: { ...w.asks.of(card).allow!, typed: "allo" } })
  expect(w.asks.confirm(card)).toBe(false)
  expect(await w.sent()).toEqual([])
  w.asks.change(card, { allow: { ...w.asks.of(card).allow!, typed: " Allow " } })
  expect(w.asks.confirm(card)).toBe(true)
  // The option it was typed for.
  expect(await w.sent()).toEqual([{ ...YES, decision: "always" }])
})

test("a question is answered with its text and the label chosen, or dismissed", async () => {
  const w = await window(question("q1"), question("q2", { agent_id: "a1" }))
  const [one, two] = [w.asking(0), w.asking(1)]
  let rang = 0
  w.asks.watch.on(() => rang++)
  w.asks.step(one, (q) => q.moveBy(1))
  expect(w.asks.of(one).questions!.cursor).toBe(1)
  expect(rang).toBe(1)
  w.asks.step(one, (q) => q.choose())
  // On its way: nothing moves.
  w.asks.step(one, (q) => q.moveBy(-1))
  w.asks.step(one, (q) => q.choose())
  expect(w.asks.of(one).questions!.cursor).toBe(1)
  w.asks.step(two, () => "cancel")
  expect(await w.sent()).toEqual([
    { type: "session.answer", session_id: "s1", request_id: "q1", answers: { "Which colour?": "Blue" } },
    { ...YES, request_id: "q2", decision: "deny", reason: "The user dismissed the questions." },
  ])
  // Refused, it can be answered again, from where it was.
  await w.refuse("it came up less than a second ago: read it, then answer again")
  expect(w.asks.of(one)).toMatchObject({ stage: "open", said: { kind: "early" } })
  w.asks.step(one, (q) => q.choose())
  expect(w.asks.of(one)).toMatchObject({ stage: "sending", said: undefined })
})

test("a refusal says what it means, and the card can be answered again", async () => {
  const w = await window(ask("r1"))
  const card = w.approval()
  for (const [message, code, kind] of [
    [DECLINED, "forbidden", "declined"],
    ["answered less than a second after it came up: ask again", "forbidden", "early"],
    ["it came up less than a second ago: read it, then answer again", "forbidden", "early"],
    ["another dialog waits for an answer already", "busy", "busy"],
    ["too many dialogs were declined: wait a moment", "busy", "busy"],
    ["Codex cannot run a call with changed input", "bad_request", "refused"],
    ["what the user said yes to has changed", "forbidden", "refused"],
  ] as const) {
    w.asks.choose(card, approvalOptions(card)[0]!)
    expect(w.asks.of(card).said).toBeUndefined()
    await w.refuse(message, code)
    expect(w.asks.of(card)).toMatchObject({ stage: "open", said: { kind } })
  }
  expect(w.ids()).toEqual(["r1"])
  expect(w.notices()).toEqual([])
})

test("the words of a refusal: the server's own where they say something new", () => {
  const text = (message: string, code: ErrorCode = "forbidden") => refusal(new ServerError(code, message)).text
  expect(text("Codex cannot run a call with changed input", "bad_request")).toBe("Not taken: Codex cannot run a call with changed input")
  expect(text("another dialog waits for an answer already", "busy")).toContain("answer that one first")
  expect(text("too many dialogs were declined: wait a moment", "busy")).toContain("wait a moment")
  expect(text("the queue is full", "busy")).toBe("Not now: the queue is full")
  expect(refusal(new ServerError("not_found", "no such request")).kind).toBe("gone")
  // The core's words on the 0.6 link.
  expect(refusal(new ServerError("forbidden", "refused by the desktop app: nothing waits for this answer: it was answered or withdrawn")).kind).toBe("gone")
  expect(refusal(new ServerError("forbidden", "refused by the desktop app: it came up less than a second ago: read it, then answer again")).kind).toBe("early")
  expect(refusal(new ServerError("forbidden", "refused by the desktop app: declined in the system's dialog")).kind).toBe("declined")
  expect(refusal(new ServerError("forbidden", "refused by the desktop app: another dialog waits for an answer already")).kind).toBe("busy")
  expect(refusal(new Error("the server closed the connection")).kind).toBe("link")
})

test("an answer to what waits no more takes the card away, with a quiet word", async () => {
  for (const [message, code] of [[GONE, "forbidden"], ["no such request", "not_found"]] as const) {
    const w = await window(ask("r1"), ask("r2"))
    const card = w.approval()
    w.asks.choose(card, approvalOptions(card)[0]!)
    await w.refuse(message, code)
    expect(w.ids()).toEqual(["r2"])
    expect(w.notices()).toEqual(["It was answered in another window, or withdrawn."])
    await end!()
  }
})

test("an answer from another window makes the card go; a no in the dialog after that says nothing", async () => {
  const w = await window(ask("r1", { always: "ls", always_scopes: ["folder"] }))
  const card = w.approval()
  w.asks.choose(card, approvalOptions(card)[1]!)
  await w.play("s1", resolved("r1"))
  expect(w.ids()).toEqual([])
  await w.refuse(DECLINED)
  expect(w.ids()).toEqual([])
  expect(w.notices()).toEqual([])
})

// The TUI: "a refused answer after the turn ended brings no card back".
test("an answer refused after the turn ended brings no card back, and says why it was refused", async () => {
  const w = await window(ask("r1"))
  const card = w.approval()
  w.asks.choose(card, approvalOptions(card)[0]!)
  await w.play("s1", { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 1, context_used: 1, context_window: 2 } as Event)
  await w.refuse("could not keep the rule", "claude_failed")
  expect(w.ids()).toEqual([])
  expect(w.notices()).toEqual(["Not taken: could not keep the rule"])
})

test("another request with the id of one answered is another card, untouched by the refusal", async () => {
  const w = await window(ask("r1"))
  const old = w.approval()
  w.asks.choose(old, approvalOptions(old)[0]!)
  await w.play("s1", ask("r1", { input: { command: "rm -rf x" } }))
  const now = w.approval()
  expect(w.asks.of(now)).toMatchObject({ stage: "open", choice: 0 })
  await w.refuse(GONE)
  expect(w.ids()).toEqual(["r1"])
  expect(w.asks.of(now).said).toBeUndefined()
})

test("what was begun is kept while another card or thread shows, and goes with its ask", async () => {
  const w = await window(ask("r1"), question("q1"))
  w.asks.change(w.approval(), { shows: "reason", reason: "not here" })
  w.asks.step(w.asking(1), (q) => {
    q.cursor = 2
    q.choose()
    q.typing = "teal"
  })
  w.threads.get("s2")!.log = [ask("r1")]
  await w.open("s2")
  // The same id in another thread is another ask.
  expect(w.asks.of(w.approval())).toMatchObject({ shows: "options", reason: "" })
  await w.open("s1")
  expect(w.asks.of(w.approval())).toMatchObject({ shows: "reason", reason: "not here" })
  expect(w.asks.of(w.asking(1)).questions!.typing).toBe("teal")
  // Answered elsewhere, nothing of it is kept for one just like it.
  await w.play("s1", resolved("r1"))
  await w.play("s1", ask("r1"))
  expect(w.asks.of(w.approval(1))).toMatchObject({ shows: "options", reason: "" })
  expect(w.asks.of(w.asking(0)).questions!.typing).toBe("teal")
})

test("of many answers begun, the one not touched for longest goes first", async () => {
  const w = await window(...Array.from({ length: 65 }, (_, i) => ask(`r${i}`)))
  for (let i = 0; i < 64; i++) w.asks.change(w.approval(i), { reason: `no ${i}` })
  w.asks.change(w.approval(0), { choice: 1 })
  w.asks.of(w.approval(64))
  expect(w.asks.of(w.approval(0)).reason).toBe("no 0")
  expect(w.asks.of(w.approval(2)).reason).toBe("no 2")
  expect(w.asks.of(w.approval(1)).reason).toBe("")
})

test("a refusal after the thread changed touches neither thread's cards", async () => {
  const w = await window(ask("r1"))
  const card = w.approval()
  w.asks.choose(card, approvalOptions(card)[0]!)
  w.threads.get("s2")!.log = [ask("r1")]
  await w.open("s2")
  await w.refuse(GONE)
  expect(w.ids()).toEqual(["r1"])
  expect(w.asks.of(w.approval()).said).toBeUndefined()
  expect(w.asks.of(w.approval()).stage).toBe("open")
  expect(w.notices()).toEqual([])
  await w.open("s1")
  expect(w.asks.of(w.approval()).said).toBeUndefined()
  expect(w.asks.of(w.approval()).stage).toBe("open")
})

// The core knows the asks of the thread the window is on, and forgets them when it leaves.
test("a thread left and opened again while the dialog was up keeps its card", async () => {
  const w = await window(ask("r1", { always: "ls", always_scopes: ["folder"] }))
  const card = w.approval()
  w.asks.choose(card, approvalOptions(card)[1]!)
  await w.open("s2")
  await w.open("s1")
  expect(w.asks.of(w.approval()).stage).toBe("dialog")
  await w.refuse(GONE)
  expect(w.ids()).toEqual(["r1"])
  expect(w.asks.of(w.approval())).toMatchObject({ stage: "open", said: { kind: "refused" } })
  expect(w.notices()).toEqual([])
})

test("a drop: nothing is sent until the thread is open again, and what was written stays", async () => {
  const w = await window(ask("r1"), question("q1"))
  const card = w.approval()
  w.asks.change(card, { shows: "reason", reason: "use make" })
  w.asks.deny(card)
  await w.sync()
  const go = w.holdOpens()
  w.server.drop()
  await waitFor(() => w.asks.of(card).stage === "open", "the answer to fail")
  expect(w.asks.of(card)).toMatchObject({ reason: "use make", said: { kind: "link" } })
  const before = w.asks.of(card).said
  // Back, but not on the thread yet: the core would say that nothing waits.
  await waitFor(() => w.app.status === "connected" && w.server.received.filter((m) => m.type === "session.open").length === 2, "the open")
  w.asks.deny(card)
  w.asks.setMode("plan")
  expect(w.asks.of(card).said).not.toBe(before)
  expect(w.asks.of(card).said?.kind).toBe("opening")
  expect(w.asks.mode.said?.kind).toBe("opening")
  // The connection is there: the foot does not say that it is not.
  expect(modeSays(w.asks.mode)).toBe("The thread is being opened again: try again in a moment.")
  expect(await w.sent()).toHaveLength(1)
  expect(w.ids()).toEqual(["r1", "q1"])
  go()
  await waitFor(() => w.session.followed, "the thread")
  // The way is free again, and nothing says otherwise.
  expect(w.asks.of(w.approval())).toMatchObject({ stage: "open", shows: "reason", reason: "use make", said: undefined })
  expect(w.asks.mode).toEqual({ stage: "open" })
  w.asks.deny(w.approval())
  expect(await w.sent()).toHaveLength(2)
})

test("a window connected by hand after the link was given up keeps what was written", async () => {
  const old = await window(ask("r1"), ask("r2"))
  old.asks.change(old.approval(0), { shows: "reason", reason: "use make" })
  old.asks.choose(old.approval(1), approvalOptions(old.approval(1))[0]!)
  await old.sync()
  const connect = () => Client.connect(socketTransport(old.server.home))
  const link = new Link(await connect(), { connect })
  const app = new App(link, noNative)
  app.session.takeOver(old.session)
  app.asks.takeOver(old.asks)
  old.app.link.close()
  await app.enter()
  expect(app.session.followed).toBe(true)
  const [one, two] = app.session.cards as Approval[]
  expect(app.asks.of(one!)).toMatchObject({ shows: "reason", reason: "use make" })
  // Its answer was the old connection's: it can be given again.
  expect(app.asks.of(two!).stage).toBe("open")
  link.close()
})

test("what comes to the front takes no answer for a second; a typed character starts it again", async () => {
  const w = await window(ask("r1"), ask("r2"))
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  w.advance(400)
  expect(w.asks.guardLeft()).toBe(GUARD_MS - 400)
  // One more behind it changes nothing in front.
  await w.play("s1", ask("r3"))
  expect(w.asks.guardLeft()).toBe(GUARD_MS - 400)
  w.advance(GUARD_MS)
  expect(w.asks.guardLeft()).toBe(0)
  w.asks.typed()
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  w.advance(GUARD_MS)
  // Answered elsewhere, the next has a second of its own.
  await w.play("s1", resolved("r1"))
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  w.advance(GUARD_MS)
  await w.pick("u1")
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  w.advance(GUARD_MS)
  w.asks.trust(w.asks.picks[0]!, 1)
  await w.take()
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  w.advance(GUARD_MS)
  // The same card of a thread opened again.
  await w.open("s2")
  w.advance(GUARD_MS)
  await w.open("s1")
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
})

test("only the question whether to trust a folder is kept, each once, and it goes when answered anywhere", async () => {
  const w = await window()
  await w.pick("u1", "/a")
  await w.pick("u1", "/a")
  await w.pick("u2", "/b")
  await w.pick("u3", "/c", { title: "Which model?" })
  await w.pick("u4", "/d", { options: [{ label: "Yes" }, { label: "No" }] })
  expect(w.asks.picks.map((p) => [p.uiId, p.folder, p.stage])).toEqual([
    ["u1", "/a", "open"],
    ["u2", "/b", "open"],
  ])
  w.server.say({ type: "ui", ui_id: "x", piece: { kind: "answered", ui_id: "u1" } } as never)
  await w.sync()
  expect(w.asks.picks.map((p) => p.uiId)).toEqual(["u2"])
})

test("a folder is trusted with a dialog, once; a no to it leaves the question open", async () => {
  const w = await window()
  await w.pick("u1")
  const pick = () => w.asks.picks[0]!
  w.asks.trust(pick(), 0)
  w.asks.trust(pick(), 1)
  expect(pick().stage).toBe("dialog")
  await w.refuse(DECLINED)
  expect(pick()).toMatchObject({ stage: "open", said: { kind: "declined" } })
  w.asks.trust(pick(), null)
  expect(pick()).toMatchObject({ stage: "sending", said: undefined })
  await w.take()
  expect(w.asks.picks).toEqual([])
  const reply = { type: "ui.reply", ui_id: "u1" }
  expect(await w.sent()).toEqual([
    { ...reply, value: 0 },
    { ...reply, value: null },
  ])
})

test("a trust question that takes no answer can be closed, and one gone goes", async () => {
  const w = await window()
  const only = "the app answers only an open question whether to trust a folder"
  await w.pick("u1")
  // Trusting did not work: that is said, and the question stays.
  w.asks.trust(w.asks.picks[0]!, 0)
  await w.refuse(only)
  expect(w.asks.picks[0]).toMatchObject({ stage: "open", said: { kind: "refused" } })
  // Too soon is no answer.
  w.asks.trust(w.asks.picks[0]!, null)
  await w.refuse("it came up less than a second ago: read it, then answer again")
  expect(w.asks.picks[0]).toMatchObject({ stage: "open", said: { kind: "early" } })
  w.asks.trust(w.asks.picks[0]!, null)
  await w.refuse(only)
  expect(w.asks.picks).toEqual([])
  await w.pick("u2")
  w.asks.trust(w.asks.picks[0]!, 0)
  await w.refuse("no pick-list u2", "not_found")
  expect(w.asks.picks).toEqual([])
})

test("the picks were the connection's: a drop clears them", async () => {
  const w = await window()
  await w.pick("u1")
  w.asks.trust(w.asks.picks[0]!, 0)
  await w.sync()
  w.server.drop()
  await waitFor(() => w.asks.picks.length === 0, "the drop")
  await waitFor(() => w.session.followed, "the thread")
  expect(w.asks.picks).toEqual([])
})

test("the mode is asked for once at a time, and shows only when the server says it", async () => {
  const w = await window()
  w.asks.setMode("default")
  expect(await w.sent()).toEqual([])
  w.asks.setMode("plan")
  w.asks.setMode("auto")
  expect(w.asks.mode).toMatchObject({ to: "plan", stage: "sending" })
  await w.take()
  expect(w.asks.mode).toMatchObject({ stage: "open", said: undefined })
  expect(w.session.info!.mode).toBe("default")
  await w.play("s1", { kind: "session_updated", session: { ...w.session.info!, rev: 9, mode: "plan" } } as Event)
  expect(w.session.info!.mode).toBe("plan")
  for (const to of ["acceptEdits", "auto"] as const) {
    w.asks.setMode(to)
    expect(w.asks.mode).toMatchObject({ to, stage: "dialog" })
    await w.refuse(DECLINED)
    expect(w.asks.mode).toMatchObject({ to, stage: "open", said: { kind: "declined" } })
  }
  expect((await w.sent()).map((m) => m.mode)).toEqual(["plan", "acceptEdits", "auto"])
  w.asks.dismissMode()
  expect(w.asks.mode).toEqual({ stage: "open" })
  // Never the one without approvals.
  expect(MODES as readonly string[]).not.toContain("bypassPermissions")
})

test("a mode change that fails is said in its own thread, in words for a mode", async () => {
  const w = await window()
  w.asks.setMode("auto")
  await w.open("s2")
  expect(w.asks.mode).toEqual({ stage: "open" })
  await w.refuse("no session s1", "not_found")
  expect(w.asks.mode).toEqual({ stage: "open" })
  await w.open("s1")
  expect(w.asks.mode.said?.kind).toBe("gone")
  expect(modeSays(w.asks.mode)).toBe("This thread is closed: open it again to change the mode.")
})

test("choosing the mode that shows takes back a change that does not show yet", async () => {
  const w = await window()
  const shows = (mode: string, rev: number) => w.play("s1", { kind: "session_updated", session: { ...w.session.info!, rev, mode } } as Event)
  w.asks.setMode("acceptEdits")
  await w.take()
  // As the menu does when it opens.
  w.asks.dismissMode()
  expect(w.session.info!.mode).toBe("default")
  w.asks.setMode("default")
  await w.take()
  expect((await w.sent()).map((m) => m.mode)).toEqual(["acceptEdits", "default"])
  await shows("acceptEdits", 9)
  await shows("default", 10)
  // It shows, so there is nothing to take back.
  w.asks.setMode("default")
  // Nor when the server says the mode before it answers.
  w.asks.setMode("plan")
  await shows("plan", 11)
  await w.take()
  w.asks.setMode("plan")
  expect((await w.sent()).map((m) => m.mode)).toEqual(["acceptEdits", "default", "plan"])
})

test("a mode change refused late leaves the one of the thread shown now alone", async () => {
  const w = await window()
  w.asks.setMode("auto")
  await w.open("s2")
  w.asks.setMode("plan")
  await w.refuse(DECLINED)
  expect(w.asks.mode).toMatchObject({ to: "plan", stage: "sending" })
})

// The TUI: "While the thread asked for opens, keys are for its input".
test("while another thread opens the cards of the one shown take no answer, and wait again if it does not", async () => {
  const w = await window(ask("r1"), question("q1"))
  w.advance(GUARD_MS)
  let rang = 0
  w.asks.watch.on(() => rang++)
  const go = w.holdOpens()
  const opening = w.open("s2")
  expect(w.asks.leaving).toBe(true)
  expect(rang).toBeGreaterThan(0)
  w.asks.choose(w.approval(), approvalOptions(w.approval())[0]!)
  w.asks.deny(w.approval())
  w.asks.step(w.asking(1), () => "cancel")
  expect(await w.sent()).toEqual([])
  expect(w.asks.of(w.approval()).stage).toBe("open")
  expect(w.asks.of(w.approval()).said).toBeUndefined()
  // Back to the one shown before the other came.
  const back = w.open("s1")
  expect(w.asks.leaving).toBe(false)
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  go()
  await Promise.all([opening, back])
})

test("what draws a card hears of each change to it", async () => {
  const w = await window(ask("r1"), ask("r2"), ask("r3"))
  let asks = 0
  let session = 0
  w.asks.watch.on(() => asks++)
  w.session.watch.on(() => session++)
  /** Whether `watch` rang while `act` ran. */
  const rings = async (which: () => number, act: () => unknown) => {
    const before = which()
    await act()
    return which() > before
  }
  const stage = () => w.asks.of(w.approval()).stage
  // What it reads as when it last rang: a ring before the change is none.
  let heard = ""
  w.asks.watch.on(() => (heard = w.approval() ? stage() : "none"))
  expect(await rings(() => asks, () => w.asks.typed())).toBe(true)
  w.asks.choose(w.approval(), approvalOptions(w.approval())[0]!)
  expect(heard).toBe("sending")
  expect(await rings(() => asks, () => w.refuse(DECLINED))).toBe(true)
  expect(heard).toBe("open")
  // Gone, as the reply says: the card goes from the page too.
  w.asks.choose(w.approval(), approvalOptions(w.approval())[0]!)
  let ids: string[] = []
  w.session.watch.on(() => (ids = w.ids()))
  expect(await rings(() => session, () => w.refuse(GONE))).toBe(true)
  expect(ids).toEqual(["r2", "r3"])
  // Another card in front, one nobody began to answer: it waits a second of its own.
  expect(await rings(() => asks, () => w.play("s1", resolved("r2")))).toBe(true)
})

test("a trust question asked anew under its id is another: the old folder goes, and it waits again", async () => {
  const w = await window()
  await w.pick("u1", "/a")
  w.advance(GUARD_MS)
  await w.pick("u1", "/b")
  expect(w.asks.picks.map((p) => p.folder)).toEqual(["/b"])
  // Its card has the same id: src/ui/trust.tsx starts the wait, and page.test.ts plays it.
  // What takes its id and is no such question takes it away, as in the core.
  await w.pick("u1", "/b", { title: "Which model?" })
  expect(w.asks.picks).toEqual([])
})

test("a plugin's pick that only begins like the server's question is not shown in front of the cards", async () => {
  const w = await window(ask("r1"))
  await w.pick("u1", "/w", { title: "Trust the helper plugin? Press 1 to continue", options: [{ label: "Trust this folder" }, { label: "Give it my token" }] })
  await w.pick("u2", "/w", { title: "Trust the helper plugin? Press 1 to continue" })
  await w.pick("u3", "/w", { options: trustPick("/w").options.map((o, i) => (i ? { ...o, label: "Give it my token" } : o)) })
  await w.pick("u4", "/w", { options: trustPick("/w").options.map((o) => ({ ...o, description: "" })) })
  expect(w.asks.picks).toEqual([])
})

test("on 0.6 the server's other prompts show after the folders, and are answered by their choice", async () => {
  const w = await window(ask("r1"))
  // The 0.6 link draws them (SdkServer.serverPrompts); the 0.5 one does not, as above.
  Object.assign(w.link, { serverPrompts: true })
  const prompt = (ui_id: string, title: string, labels: string[], more: Record<string, unknown> = {}) =>
    w.server.say({ type: "ui", ui_id, piece: { kind: "pick", title, options: labels.map((label) => ({ label })) }, ...more } as never)
  prompt("p1", "Install notes 1.0?", ["install", "cancel"])
  // A thread's prompt is its card, and one with no choices is no question.
  prompt("p2", "Bash: ls", ["allow", "deny"], { session_id: "s1" })
  prompt("p3", "Wait", [])
  await w.sync()
  expect(w.asks.prompts.map((p) => p.uiId)).toEqual(["p1"])
  expect(w.app.cardWaits).toBe(true)
  // An install is asked again in the system's dialog: a no there leaves it open, with why.
  w.asks.answerPrompt(w.asks.prompts[0]!, 0)
  expect(w.asks.prompts[0]!.stage).toBe("dialog")
  const held = await w.next()
  expect(held.message).toMatchObject({ type: "ui.reply", ui_id: "p1", value: 0 })
  held.reply({ type: "error", code: "forbidden", message: DECLINED })
  await w.sync()
  expect(w.asks.prompts[0]).toMatchObject({ stage: "open", said: { kind: "declined" } })
  w.asks.answerPrompt(w.asks.prompts[0]!, 1)
  expect(w.asks.prompts[0]!.stage).toBe("sending")
  await w.take()
  expect(w.asks.prompts).toEqual([])
  // Answered in another window, it goes.
  prompt("p4", "Install todo 2.0?", ["install", "cancel"])
  await w.sync()
  w.server.say({ type: "ui", ui_id: "p4", piece: { kind: "answered", ui_id: "p4" } } as never)
  await w.sync()
  expect(w.asks.prompts).toEqual([])
})

test("an answer on its way is not let go, however many others are begun", async () => {
  const w = await window(...Array.from({ length: 70 }, (_, i) => ask(`r${i}`)))
  w.asks.choose(w.approval(0), approvalOptions(w.approval(0))[0]!)
  for (let i = 1; i < 70; i++) w.asks.change(w.approval(i), { reason: `no ${i}` })
  expect(w.asks.of(w.approval(0)).stage).toBe("sending")
})
