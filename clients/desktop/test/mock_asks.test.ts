// The mock's answers: it takes and refuses them as h7-server and the Rust
// core do, and the sample threads that wait can all be answered. The page's
// own state is on it here, so this also plays `src/state/asks.ts` as a
// window does.

import { expect, test } from "bun:test"

import { ANSWERS, fill } from "../dev/scenes"
import type { Request } from "../src/connection/messages"
import type { Event } from "../src/model"
import { App } from "../src/state/app"
import { GUARD_MS } from "../src/state/asks"
import { type Approval, approvalOptions, type Asking } from "../src/state/cards"
import { waitFor } from "./helpers"
import { type Answered, MockServer, type Played } from "./mock"
import { noNative } from "./sdk_fakes"

const user = (text: string): Event => ({ kind: "user", text })
const busy: Played = { kind: "status", mode: "default", busy: true }
const bash = (request_id: string, more: object = {}): Event => ({ kind: "approval_needed", request_id, tool: "Bash", input: { command: "ls", timeout: 5 }, ...more })
const ALL = { always: "ls", always_scopes: ["session", "folder", "global"] }
const question = (request_id: string, more: object = {}): Event => ({
  kind: "question",
  request_id,
  questions: [
    { question: "One?", header: "", multi_select: false, options: [{ label: "a", description: "" }] },
    { question: "Many?", header: "", multi_select: true, options: [{ label: "x, y", description: "" }, { label: "z", description: "" }] },
  ],
  ...more,
})

/** A refusal in the core's words. */
const saysNo = (e: Error) => e.message.replace("refused by the desktop app: ", "")

/** A mock whose clock the test moves, with a thread that asks `events`, open in a client. */
async function asking(...events: Played[]) {
  let now = 1_000_000
  const mock = new MockServer({ now: () => now })
  const id = mock.thread({ session_id: "s1", title: "one" }, [user("go"), busy, ...events])
  const client = await mock.connect()
  await client.request({ type: "sessions.list" })
  await client.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true })
  const why = (request: Request) => client.request(request).then(() => "ok", saysNo)
  const approve = (request_id: string, more: object = {}) => why({ type: "session.approve", session_id: id, request_id, decision: "allow", ...more })
  const answer = (answers: Record<string, string>, request_id = "q") => why({ type: "session.answer", session_id: id, request_id, answers })
  return { mock, id, client, why, approve, answer, wait: (ms: number) => void (now += ms) }
}

test("an ask takes no answer in its first second, nor in the one after it came to the front", async () => {
  const { mock, approve, wait } = await asking(bash("r1"), bash("r2"))
  expect(await approve("r1")).toContain("less than a second")
  wait(GUARD_MS)
  expect(await approve("r1")).toBe("ok")
  expect(await approve("r2")).toContain("less than a second")
  wait(GUARD_MS)
  expect(await approve("r2")).toBe("ok")
  expect(await approve("r2")).toBe("nothing waits for this answer: it was answered or withdrawn")
  expect(mock.log("s1").some((e) => e.kind === "approval_needed")).toBe(false)
})

test("the answer reaches every window before its reply, and Claude", async () => {
  const { mock, id, client, approve, wait } = await asking(bash("r1"))
  const heard: Answered[] = []
  mock.onAnswer = (answered) => heard.push(answered)
  const order: string[] = []
  client.onEvent((m) => m.event.kind === "approval_resolved" && order.push("resolved"))
  wait(GUARD_MS)
  await approve("r1", { decision: "deny", reason: "not now" }).then((r) => order.push(r))
  expect(order).toEqual(["resolved", "ok"])
  await waitFor(() => heard.length > 0, "what the agent hears")
  expect(heard).toMatchObject([{ session_id: id, ask: { request_id: "r1" }, decision: "deny", reason: "not now" }])
  expect(mock.record(id).waiting).toBe(false)
})

test("a rule too long for the dialog to show whole is kept for the session only", async () => {
  const { mock, approve, wait } = await asking(bash("r1", { ...ALL, always: "x".repeat(301) }))
  wait(GUARD_MS)
  for (const scope of ["folder", "global"]) expect(await approve("r1", { decision: "always", scope })).toContain("the rule is too long")
  expect(mock.asked).toEqual([])
  expect(await approve("r1", { decision: "always" })).toBe("ok")
})

test("what lasts is asked in a dialog, and only as it was offered", async () => {
  const { mock, approve, wait } = await asking(bash("plain"), bash("all", ALL), bash("other", ALL))
  wait(GUARD_MS)
  expect(await approve("plain", { decision: "always" })).toContain("not offered")
  expect(await approve("plain", { scope: "session" })).toContain("a scope with always")
  await approve("plain")
  wait(GUARD_MS)
  mock.confirm = () => "no"
  expect(await approve("all", { decision: "always", scope: "folder" })).toBe("declined in the system's dialog")
  mock.confirm = () => "early"
  expect(await approve("all", { decision: "always", scope: "folder" })).toContain("less than a second")
  mock.confirm = () => "yes"
  // Two in a row were no yes: the next dialog waits.
  expect(await approve("all", { decision: "always", scope: "folder" })).toBe("too many dialogs were declined: wait a moment")
  wait(1000)
  expect(await approve("all", { decision: "always", scope: "folder" })).toBe("ok")
  expect(mock.asked.map((d) => d.yes)).toEqual(Array(3).fill("Always allow"))
})

test("an edit changes only what was asked for, after a yes to it, and one dialog is up at a time", async () => {
  const { mock, id, approve, answer, wait } = await asking(bash("r1", ALL), bash("cut", { cut: true }), question("q"))
  wait(GUARD_MS)
  expect(await approve("r1", { input: { command: "ls", more: 1 } })).toContain("only the fields")
  expect(await approve("r1", { input: "ls" })).toContain("named fields")
  expect(await approve("r1", { input: { command: "x".repeat(5000), timeout: 5 } })).toContain("more than can be shown")
  expect(await approve("cut", { input: { command: "pwd" } })).toContain("cannot be edited")
  let say = (_: "yes" | "no") => {}
  mock.confirm = () => new Promise((resolve) => (say = resolve))
  const edited = approve("r1", { input: { command: "ls -l", timeout: 5 } })
  await waitFor(() => mock.asked.length === 1, "the dialog")
  expect(mock.asked[0]!.text).toContain("ls -l")
  expect(await approve("r1", { decision: "always", scope: "global" })).toBe("another dialog waits for an answer already")
  // Answered elsewhere while the dialog is up: the yes comes to nothing.
  mock.answer(id, "r1")
  say("yes")
  expect(await edited).toMatch(/nothing waits for this answer|no such request/)
  // The same input is no edit.
  wait(GUARD_MS)
  expect(await approve("cut")).toBe("ok")
  wait(GUARD_MS)
  expect(await answer({ "One?": "a" })).toContain("for each question asked")
  expect(await answer({ "One?": "a", "Many?": " " })).toContain("empty")
  expect(await approve("q")).toContain("not how that ask is answered")
  expect(await answer({ "One?": "my own", "Many?": "x, y, z" })).toBe("ok")
})

test("cut questions take their options only, and a question can be dismissed", async () => {
  const { answer, approve, wait } = await asking(question("q", { cut: true }))
  wait(GUARD_MS)
  expect(await answer({ "One?": "my own", "Many?": "z" })).toContain("takes only its options")
  expect(await approve("q", { decision: "deny", reason: "dismissed" })).toBe("ok")
})

test("the mode: never bypass, a dialog for what asks less, and it is another only once the record says so", async () => {
  const { mock, id, client } = await asking()
  const mode = (mode: string) => client.select(id, { options: { mode } }).then(() => "ok", saysNo)
  expect(await mode("bypassPermissions")).toBe("approvals cannot be turned off from the app")
  expect(await mode("dontAsk")).toBe("the app may not set this mode")
  expect(await mode("plan")).toBe("ok")
  expect(mock.asked).toHaveLength(0)
  await waitFor(() => mock.record(id).mode === "plan", "the mode")
  expect(await mode("auto")).toBe("ok")
  expect(mock.asked.map((d) => d.title)).toEqual(["Turn on auto mode?"])
})

test("a thread this connection did not open is not answered, and a new connection starts its second anew", async () => {
  const { mock, id, wait } = await asking(bash("r1"))
  wait(GUARD_MS)
  const second = await mock.connect()
  const why = () => second.request({ type: "session.approve", session_id: id, request_id: "r1", decision: "allow" }).then(() => "ok", saysNo)
  await second.request({ type: "sessions.list" })
  expect(await why()).toContain("nothing waits for this answer")
  await second.request({ type: "session.open", session_id: id, cwd: "/work/demo", full: true })
  expect(await why()).toContain("less than a second")
  wait(GUARD_MS)
  expect(await why()).toBe("ok")
})

/** The sample threads, with a window on thread `id`, and a clock the test moves. */
async function sample(id: string) {
  let now = Date.now()
  const clock = () => now
  const mock = new MockServer({ now: clock })
  fill(mock)
  const app = new App(await mock.connect(), noNative, clock)
  await waitFor(() => app.sessions.length === mock.ids().length, "the threads")
  const { session_id, cwd, title } = mock.record(id)
  await app.session.open({ session_id, cwd, title })
  return { mock, app, wait: (ms = GUARD_MS) => void (now += ms) }
}

const front = (app: App) => app.session.cards[0]

for (const id of ["approval", "question", "agents", "scopes", "several", "write", "fixed", "cut", "plan", "question-one", "question-many", "question-cut", "mixed"]) {
  test(`every ask of the sample thread "${id}" can be answered, one after another`, async () => {
    const { mock, app, wait } = await sample(id)
    expect(front(app)).toBeDefined()
    for (let left = app.session.cards.length; left > 0; left = app.session.cards.length) {
      wait()
      const card = front(app)!
      if (card.kind === "approval") {
        app.asks.choose(card, approvalOptions(card)[0]!)
        if (card.cut) {
          app.asks.change(card, { allow: { ...app.asks.of(card).allow!, typed: "allow" } })
          expect(app.asks.confirm(card)).toBe(true)
        }
      } else {
        for (const _ of card.questions) app.asks.step(card, (q) => q.choose())
        if (card.questions.length > 1) app.asks.step(card, (q) => q.choose())
      }
      await waitFor(() => app.session.cards.length < left || app.asks.of(card).said !== undefined, "the answer")
      expect(app.asks.of(card).said).toBeUndefined()
    }
    // One subagent of "agents" still works.
    await waitFor(() => mock.record(id).busy === (id === "agents"), "the end of the turn")
  })
}

const SAID: Partial<Record<keyof typeof ANSWERS, string>> = { declined: "declined", early: "early", busy: "busy", large: "large", refused: "refused" }

for (const state of Object.keys(ANSWERS) as (keyof typeof ANSWERS)[]) {
  test(`the sample state "${state}" is what it says`, async () => {
    const { mock, app, wait } = await sample(state === "review" || state === "other" ? "question" : "scopes")
    if (state !== "early") wait()
    const card = front(app)!
    const lost = app.link.epoch
    ANSWERS[state](mock, app)
    const now = () => app.asks.of(card)
    if (state in SAID) {
      await waitFor(() => now().said !== undefined, "the refusal")
      expect(now()).toMatchObject({ stage: "open", said: { kind: SAID[state]! } })
      expect(front(app)).toBe(card)
    } else if (state === "reason" || state === "edit") expect(now().shows).toBe(state)
    else if (state === "sending" || state === "dialog") expect(now().stage).toBe(state)
    else if (state === "review") expect(now().questions!.reviewing()).toBe(true)
    else if (state === "other") expect(now().questions!.typing).toContain("PayPal")
    else if (state === "gone") await waitFor(() => front(app) === undefined, "the card to go")
    else if (state === "prompt") await waitFor(() => app.asks.prompts.length === 1, "the question")
    else if (state === "mode-dialog") expect(app.asks.mode).toMatchObject({ to: "auto", stage: "dialog" })
    else if (state === "mode-declined") {
      await waitFor(() => app.asks.mode.said !== undefined, "the no")
      expect(app.asks.mode.said!.kind).toBe("declined")
      expect(app.session.info!.mode).toBe("default")
    } else {
      // The link drops and is back, with the card, which says that it may not have counted.
      await waitFor(() => app.link.epoch >= lost && now().said?.kind === "link", "the drop")
      await waitFor(() => app.status === "connected" && front(app)?.requestId === card.requestId && now().stage === "open", "the card again")
    }
    app.link.close()
  })
}

test("in a thread that may be without approvals the page's own words ask, an answer or a no as well", async () => {
  const { mock, id, why, approve, answer, wait } = await asking(question("q"), bash("r1"), bash("r2"))
  mock.update(id, { mode: "bypassPermissions" })
  mock.confirm = () => "no"
  wait(GUARD_MS)
  expect(await answer({ "One?": "my own", "Many?": "z" })).toContain("declined")
  expect(await answer({ "One?": "a", "Many?": "z" })).toBe("ok")
  wait(GUARD_MS)
  expect(await approve("r1", { decision: "deny", reason: "do this" })).toContain("declined")
  expect(await approve("r1", { decision: "deny" })).toBe("ok")
  expect(mock.asked).toHaveLength(2)
  mock.confirm = () => "yes"
  wait(120_000)
  expect(await approve("r2", { decision: "deny", reason: "do this" })).toBe("ok")
  expect(await why({ type: "session.send", session_id: id, text: "go on", send_id: "s1" })).toBe("ok")
  expect(mock.asked).toHaveLength(3)
})

test("a thread in bypass can be taken out of it", async () => {
  const { mock, app } = await sample("bypass")
  expect(app.session.info!.mode).toBe("bypassPermissions")
  app.asks.setMode("default")
  await waitFor(() => app.session.info!.mode === "default", "the mode")
  app.link.close()
})
