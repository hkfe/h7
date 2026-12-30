// "Don't ask again" on H7 0.6 (connection/sdk/rules.ts, state/asks.ts): the
// server offers it on the ask's Prompt node, and answering that keeps it.
// An App over the 0.6 adapter over the SDK's FakeGateway.

import { afterEach, expect, test } from "bun:test"

import { questionOf } from "../src/connection/sdk/rules"
import type { Event } from "../src/protocol"
import { approvalOptions, type Approval } from "../src/state/cards"
import { waitFor } from "./helpers"
import { say, sdkApp, T1 } from "./sdk_fakes"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

const ask = (request_id: string, more: object = {}) => ({ kind: "approval_needed", request_id, tool: "Bash", input: { command: "cargo test" }, ...more }) as Event
const ALL = ["allow", "deny", "always:session", "always:folder", "always:global"]

async function world(...asks: Event[]) {
  const w = await sdkApp({ title: "one", status: "waiting", cwd: "/w" })
  closers.push(w.close)
  await w.app.session.open({ session_id: T1, cwd: "/w", title: "one" })
  for (const one of asks) say(w.gw, one)
  const cards = () => w.app.session.cards as readonly Approval[]
  await waitFor(() => cards().length === asks.length, "the cards")
  const prompt = (id: string, choices: string[], question = "Allow Bash: cargo test?") => {
    const address = `${T1}/prompt/${id}`
    for (const [prop, value] of Object.entries({ question, status: "open", choices })) w.gw.set(address, "Prompt", prop, value, T1)
    return address
  }
  const options = (card = cards()[0]!) => approvalOptions(w.app.asks.offered(card))
  return { ...w, cards, prompt, options }
}

test("the server's question of an ask is made as it makes it", () => {
  expect(questionOf({ tool: "Bash", input: { command: "ls", url: "x" } })).toBe("Allow Bash: ls?")
  expect(questionOf({ tool: "Edit", input: { file_path: "/w/a", path: "/w" } })).toBe("Allow Edit: /w/a?")
  expect(questionOf({ tool: "Glob", input: {} })).toBe("Allow Glob?")
  expect(questionOf({ tool: "Bash", input: { command: "", url: "x" } })).toBe("Allow Bash?")
})

test("an ask offers yes and no, and what its prompt offers to keep, each kept by the prompt's answer", async () => {
  for (const [scope, label] of [
    ["session", "Yes, and don't ask again for this command with any arguments, this session"],
    ["folder", "Yes, and don't ask again for this command with any arguments, in this folder"],
    ["global", "Yes, and don't ask again for this command with any arguments, everywhere"],
  ] as const) {
    const w = await world(ask("r1"))
    expect(w.options().map((o) => o.answer)).toEqual(["yes", "no"])
    const prompt = w.prompt("p1", ALL)
    await waitFor(() => w.options().length === 5, "the offer")
    const option = w.options().find((o) => o.scope === scope)!
    expect(option.label).toBe(label)
    w.app.asks.choose(w.cards()[0]!, option)
    // Beyond the thread the core asks in a system dialog.
    expect(w.app.asks.of(w.cards()[0]!).stage).toBe(scope === "session" ? "sending" : "dialog")
    await waitFor(() => w.gw.answers.length === 1, "the answer")
    expect(w.gw.answers[0]).toMatchObject({ prompt, answer: `always:${scope}` })
    // Not a plain yes as well.
    expect(w.calls.filter((call) => call.startsWith("approve"))).toEqual([])
  }
})

test("only what the server offers is offered, also for a subagent's ask", async () => {
  const w = await world(ask("r1", { agent_id: "a1", tool: "Write", input: { file_path: "x.txt" } }))
  w.prompt("p1", ["allow", "deny", "always:session", "always:folder"], "Allow Write: x.txt?")
  await waitFor(() => w.options().length === 4, "the offer")
  expect(w.options().map((o) => o.scope)).toEqual([undefined, "session", "folder", undefined])
  w.app.asks.choose(w.cards()[0]!, w.options()[1]!)
  await waitFor(() => w.gw.answers.length === 1, "the answer")
})

test("an offer that comes late leaves the highlight on its answer and takes no answer at first", async () => {
  const w = await world(ask("r1"))
  const card = w.cards()[0]!
  w.app.asks.change(card, { choice: 1 })
  await waitFor(() => w.app.asks.guardLeft() < 990, "some time gone")
  w.prompt("p1", ALL)
  await waitFor(() => w.options().length === 5, "the offer")
  expect(w.options()[w.app.asks.of(card).choice]!.answer).toBe("no")
  expect(w.app.asks.guardLeft()).toBeGreaterThan(990)
})

test("two asks with one question offer nothing to keep: which prompt is whose is not said", async () => {
  const w = await world(ask("r1"), ask("r2"))
  w.prompt("p1", ALL)
  await Bun.sleep(30)
  expect(w.options()).toHaveLength(2)
  w.prompt("p2", ALL)
  await Bun.sleep(30)
  expect(w.options()).toHaveLength(2)
  // One answered: the other's prompt is known.
  w.gw.set(`${T1}/prompt/p1`, "Prompt", "status", "answered", T1)
  say(w.gw, { kind: "approval_resolved", request_id: "r1" } as Event)
  await waitFor(() => w.cards().length === 1 && w.options().length === 5, "the offer")
})

test("a no in the system's dialog, or an answer from another window first, keeps the card or lets it go", async () => {
  const w = await world(ask("r1"))
  w.prompt("p1", ALL)
  await waitFor(() => w.options().length === 5, "the offer")
  const card = w.cards()[0]!
  w.gw.answerFailure = { code: "h7/denied", message: "refused by the desktop app: declined in the system's dialog" }
  w.app.asks.choose(card, w.options()[3]!)
  await waitFor(() => w.app.asks.of(card).stage === "open", "the refusal")
  expect(w.app.asks.of(card).said?.kind).toBe("declined")
  w.gw.expirePrompt(`${T1}/prompt/p1`)
  w.app.asks.choose(card, w.options()[3]!)
  await waitFor(() => w.cards().length === 0, "the card gone")
})

test("a yes the server takes and does not pass on opens the card again, with a plain yes and no", async () => {
  const w = await world(ask("r1"))
  w.prompt("p1", ALL)
  await waitFor(() => w.options().length === 5, "the offer")
  w.app.asks.keepMs = 30
  const card = w.cards()[0]!
  w.app.asks.choose(card, w.options()[1]!)
  await waitFor(() => w.app.asks.of(card).stage === "open", "the card open again")
  expect(w.app.asks.of(card).said?.text).toContain("Answer Yes or No")
  expect(w.options().map((o) => o.answer)).toEqual(["yes", "no"])
  w.app.asks.choose(card, w.options()[0]!)
  await waitFor(() => w.calls.includes("approve r1 allow"), "the yes")
})
