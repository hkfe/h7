// The user's answers on their way: what is sent, what a refusal does to the
// card, and what is kept meanwhile. The TUI's approval tests
// (clients/tui/test/app.test.ts and reconnect.test.ts), without its keys.
// The refusals are the Rust core's own words: src-tauri/src/wire/.

import { expect, test } from "bun:test"

import { type ErrorCode, ServerError } from "../src/connection/errors"
import type { Event, SessionInfo } from "../src/model"
import { App } from "../src/state/app"
import { GUARD_MS, refusal } from "../src/state/asks"
import type { Approval, Asking } from "../src/state/cards"
import { approvalOptions } from "../src/state/cards"
import { modeSays } from "../src/ui/says"
import { FakeLink, type Sent } from "./fake_link"
import { sessionInfo } from "./helpers"
import { noNative } from "./sdk_fakes"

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

/** What the user's answers are sent as. */
const ANSWERS: readonly string[] = ["session.approve", "session.answer", "catalog.select", "ui.reply"]

/** A window on thread s1 of a link that keeps each answer waiting until the test replies. */
async function window(...events: Event[]) {
  const link = new FakeLink()
  const threads = new Map<string, { info: SessionInfo; log: Event[] }>()
  for (const id of ["s1", "s2"]) threads.set(id, { info: sessionInfo(id, { busy: true, waiting: true }), log: [] })
  threads.get("s1")!.log = events
  const infos = () => [...threads.values()].map((t) => t.info)
  link.answers.set("sessions.list", () => ({ sessions: infos() }))
  link.answers.set("session.interrupt", () => ({}))
  const reply = ({ session_id }: { session_id?: string }) => {
    const { info, log } = threads.get(session_id!)!
    return { session: info, transcript: [...log], more: false, seq: 1 }
  }
  let opens = true
  /** Answers the opens that wait. */
  const answerOpens = () => {
    if (opens) for (const one of link.waits()) if (one.type === "session.open") link.answer(one.id, reply(one))
  }
  let time = 1_000_000
  const app = new App(link.link, noNative, () => time)
  /** Everything sent both ways so far has come. */
  const sync = async () => {
    await Bun.sleep(0)
    answerOpens()
    await Bun.sleep(0)
  }
  await app.list()
  const open = async (id: string) => {
    const opened = app.session.open({ session_id: id, cwd: "/w", title: id })
    await sync()
    return opened
  }
  await open("s1")
  /** The answers on their way, oldest first. */
  const held = () => link.waits().filter((m) => ANSWERS.includes(m.type))
  const next = async (): Promise<Sent> => {
    await sync()
    return held()[0]!
  }
  const w = {
    app,
    link,
    asks: app.asks,
    session: app.session,
    held,
    open,
    opening: (id: string) => app.session.open({ session_id: id, cwd: "/w", title: id }),
    threads,
    advance: (ms: number) => void (time += ms),
    /** Opens wait until the function returned is called. */
    holdOpens: () => {
      opens = false
      return () => {
        opens = true
        answerOpens()
      }
    },
    sync,
    /** Something happens in thread `id`. */
    play: async (id: string, ...events: Event[]) => {
      threads.get(id)!.log.push(...events)
      for (const event of events) link.event(id, event)
      await sync()
    },
    /** The server asks something that is no thread's. */
    prompt: async (ui_id: string, title = "Install notes 1.0?", labels = ["install", "cancel"]) => {
      link.ui({ ui_id, piece: { kind: "pick", title, options: labels.map((label) => ({ label })) } })
      await sync()
    },
    /** The answers sent, without their ids. */
    sent: async (): Promise<Record<string, unknown>[]> => {
      await sync()
      return link.sent.filter((m) => ANSWERS.includes(m.type)).map(({ id: _, ...rest }) => rest)
    },
    next,
    take: async () => {
      link.answer((await next()).id, {})
      await sync()
    },
    refuse: async (message: string, code: ErrorCode = "forbidden") => {
      link.fail((await next()).id, new ServerError(code, message))
      await sync()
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

test("a question is answered with its text and the label chosen, and cannot be dismissed", async () => {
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
  ])
  expect(w.asks.of(two)).toMatchObject({ stage: "open", said: { text: expect.stringContaining("cannot dismiss") } })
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
  w.link.lose()
  await w.sync()
  expect(w.asks.of(card).stage).toBe("open")
  expect(w.asks.of(card)).toMatchObject({ reason: "use make", said: { kind: "link" } })
  const before = w.asks.of(card).said
  // Back, but not on the thread yet: the core would say that nothing waits.
  w.link.back()
  await w.sync()
  expect(w.link.requests("session.open")).toHaveLength(2)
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
  await w.sync()
  expect(w.session.followed).toBe(true)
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
  const link = new FakeLink()
  link.answers.set("sessions.list", () => ({ sessions: [old.threads.get("s1")!.info] }))
  link.answers.set("session.open", () => ({ session: old.threads.get("s1")!.info, transcript: old.threads.get("s1")!.log, more: false, seq: 1 }))
  const app = new App(link.link, noNative)
  app.session.takeOver(old.session)
  app.asks.takeOver(old.asks)
  await app.enter()
  expect(app.session.followed).toBe(true)
  const [one, two] = app.session.cards as Approval[]
  expect(app.asks.of(one!)).toMatchObject({ shows: "reason", reason: "use make" })
  // Its answer was the old connection's: it can be given again.
  expect(app.asks.of(two!).stage).toBe("open")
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
  await w.prompt("u1")
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  w.advance(GUARD_MS)
  w.asks.answerPrompt(w.asks.prompts[0]!, 1)
  await w.take()
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  w.advance(GUARD_MS)
  // The same card of a thread opened again.
  await w.open("s2")
  w.advance(GUARD_MS)
  await w.open("s1")
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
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
  expect(w.asks.modes()!.current).toBe("default")
  w.link.mode("s1", "plan")
  expect(w.asks.modes()!.current).toBe("plan")
  for (const to of ["acceptEdits", "auto"] as const) {
    w.asks.setMode(to)
    expect(w.asks.mode).toMatchObject({ to, stage: "dialog" })
    await w.refuse(DECLINED)
    expect(w.asks.mode).toMatchObject({ to, stage: "open", said: { kind: "declined" } })
  }
  expect(await w.sent()).toEqual(["plan", "acceptEdits", "auto"].map((mode) => ({ type: "catalog.select", thread: "s1", options: { mode } })))
  w.asks.dismissMode()
  expect(w.asks.mode).toEqual({ stage: "open" })
  // Never the one without approvals, which the server lists too.
  expect(w.asks.modes()!.choices.map((c) => c.value)).toEqual(["default", "plan", "acceptEdits", "auto"])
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
  const opening = w.opening("s2")
  expect(w.asks.leaving).toBe(true)
  expect(rang).toBeGreaterThan(0)
  w.asks.choose(w.approval(), approvalOptions(w.approval())[0]!)
  w.asks.deny(w.approval())
  w.asks.step(w.asking(1), () => "cancel")
  expect(await w.sent()).toEqual([])
  expect(w.asks.of(w.approval()).stage).toBe("open")
  expect(w.asks.of(w.approval()).said).toBeUndefined()
  // Back to the one shown before the other came.
  const back = w.opening("s1")
  expect(w.asks.leaving).toBe(false)
  expect(w.asks.guardLeft()).toBe(GUARD_MS)
  go()
  await w.sync()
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

test("the server's prompts that are no thread's ask are answered by their choice", async () => {
  const w = await window(ask("r1"))
  await w.prompt("p1")
  await w.prompt("p1")
  // A thread's prompt is its card.
  w.link.ui({ ui_id: "p2", session_id: "s1", piece: { kind: "pick", title: "Bash: ls", options: [{ label: "allow" }, { label: "deny" }] } })
  await w.sync()
  expect(w.asks.prompts.map((p) => p.uiId)).toEqual(["p1"])
  expect(w.app.cardWaits).toBe(true)
  // An install is asked again in the system's dialog: a no there leaves it open, with why.
  w.asks.answerPrompt(w.asks.prompts[0]!, 0)
  expect(w.asks.prompts[0]!.stage).toBe("dialog")
  const held = await w.next()
  expect(held).toMatchObject({ type: "ui.reply", ui_id: "p1", value: 0 })
  await w.refuse(DECLINED)
  expect(w.asks.prompts[0]).toMatchObject({ stage: "open", said: { kind: "declined" } })
  w.asks.answerPrompt(w.asks.prompts[0]!, 1)
  expect(w.asks.prompts[0]!.stage).toBe("sending")
  await w.take()
  expect(w.asks.prompts).toEqual([])
  // Answered in another window, it goes.
  await w.prompt("p4", "Install todo 2.0?")
  expect(w.asks.prompts).toHaveLength(1)
  w.link.ui({ ui_id: "p4", piece: { kind: "answered", ui_id: "p4" } })
  expect(w.asks.prompts).toEqual([])
  // So does what the connection asked, once it is gone.
  await w.prompt("p5")
  w.link.lose()
  expect(w.asks.prompts).toEqual([])
})

test("an answer on its way is not let go, however many others are begun", async () => {
  const w = await window(...Array.from({ length: 70 }, (_, i) => ask(`r${i}`)))
  w.asks.choose(w.approval(0), approvalOptions(w.approval(0))[0]!)
  for (let i = 1; i < 70; i++) w.asks.change(w.approval(i), { reason: `no ${i}` })
  expect(w.asks.of(w.approval(0)).stage).toBe("sending")
})
