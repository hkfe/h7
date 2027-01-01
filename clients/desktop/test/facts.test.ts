// What stands around a chat (src/connection/sdk/facts.ts,
// src/state/facts.ts): the cost, the tokens and the context in the line
// under the message box, the plan's limits, the context chips, the todos,
// the server's notices, and its questions that want words. The window over
// the adapter over the SDK's FakeGateway.

import { afterEach, expect, test } from "bun:test"
import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { CODES, H7Error } from "@h7/client"
import { BackendSwappedEventSchema, RouteChange, RouteChangedEventSchema, LimitsEventSchema, ToolCallEventSchema } from "@h7/client/pb/h7/svc/thread_pb"
import type { FakeGateway } from "@h7/client/testing"

import type { Facts, PlanLimits } from "../src/connection/sdk/facts"
import { logDecoders } from "../src/connection/sdk/decode"
import type { Event } from "../src/model"
import { limitParts } from "../src/state/facts"
import { clearable, clearNotice } from "../src/state/notices"
import { waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"
import { NODE, say } from "./sdk_fakes"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

/** `open`: the thread shown, from 1; 0: the home screen. */
async function world(open = 1) {
  const clock = new Clock()
  const w = await openSdkWindow(clock, ["one", "two"], open || undefined)
  closers.push(w.end)
  return w
}

const limits = (gw: FakeGateway, thread: string, said: MessageInitShape<typeof LimitsEventSchema>) => gw.append(thread, "thread.limits", toBinary(LimitsEventSchema, create(LimitsEventSchema, said)))
const thread = (gw: FakeGateway, at: string, props: Record<string, number>) => {
  for (const [prop, value] of Object.entries(props)) gw.set(at, "Thread", prop, value, at)
}

test("the line under the box has the thread's context, tokens and cost as the server sums them, live", async () => {
  const w = await world()
  const [one, two] = w.threads as [string, string]
  expect(w.text(".own")).toBe("")
  thread(w.gw, one, { context_tokens: 42_000, context_window: 200_000, tokens: 61_500, cost_micro_usd: 1_840_000 })
  await waitFor(() => w.text(".own").includes("$1.84"), "the cost")
  expect(w.text(".own")).toBe("21%61.5k tokens$1.84")
  thread(w.gw, one, { context_tokens: 100_000, cost_micro_usd: 2_500_000 })
  await waitFor(() => w.text(".own").includes("$2.50"), "the next turn")
  expect(w.text(".own")).toBe("50%61.5k tokens$2.50")
  // Another thread has its own.
  await w.open(two)
  expect(w.text(".own")).toBe("")
})

test("the plan's limits show as they are reported, and a limited thread says until when", async () => {
  const w = await world()
  const [one, two] = w.threads as [string, string]
  limits(w.gw, one, { session: 0.42, weekly: 0.96, limited: false })
  await waitFor(() => w.has(".usage"), "the limits")
  expect(w.text(".usage")).toBe("5h 42%week 96%")
  expect(w.get('.usage [data-level="full"]').textContent).toBe("week 96%")
  limits(w.gw, one, { session: 1, limited: true, resetsAtMs: BigInt(Date.now() + 60_000) })
  await waitFor(() => w.text(".usage").startsWith("limited"), "the limit")
  expect(w.text(".usage")).toMatch(/^limited · resets \d\d:\d\d$/)
  await w.open(two)
  expect(w.has(".usage")).toBe(false)
  // Opened again, its log comes from the start: the last word counts.
  await w.open(one)
  expect(w.text(".usage")).toMatch(/^limited/)
  // Nothing was asked of the server: no agent is changed for the user.
  expect(w.calls.filter((call) => /^(swap|select|send)/.test(call))).toEqual([])
  // Another agent has its own limits.
  w.gw.append(one, "thread.backend_swapped", toBinary(BackendSwappedEventSchema, create(BackendSwappedEventSchema, { backend: "codex" })))
  await waitFor(() => !w.has(".usage"), "the other agent")
  // As the server writes a move now; another model alone keeps them.
  limits(w.gw, one, { session: 0.5, limited: false })
  await waitFor(() => w.has(".usage"), "the new agent's limits")
  const changed = (kind: RouteChange) => w.gw.append(one, "thread.route_changed", toBinary(RouteChangedEventSchema, create(RouteChangedEventSchema, { route: { backend: "claude" }, from: { backend: "codex" }, kind, by: "person" })))
  changed(RouteChange.MODEL)
  await Bun.sleep(50)
  expect(w.has(".usage")).toBe(true)
  changed(RouteChange.SESSION)
  await waitFor(() => !w.has(".usage"), "the agent moved to")
})

test("the limits belong to the login: a chat shows what another one on it was told, and a moved one those of its new login", async () => {
  const w = await world()
  const [one] = w.threads as [string, string]
  const facts = w.app.link.facts as Facts
  w.gw.set(one, "Thread", "backend", "claude", one)
  await facts.learn(async () => new Map([["claude", { session: 0.42, limited: false }], ["codex", { weekly: 0.18, limited: false }]]))
  await waitFor(() => w.text(".usage") === "5h 42%", "the login's limits")
  // Its log said less, before.
  limits(w.gw, one, { session: 0.3, limited: false })
  await Bun.sleep(50)
  expect(w.text(".usage")).toBe("5h 42%")
  w.gw.set(one, "Thread", "backend", "codex", one)
  await waitFor(() => w.text(".usage") === "week 18%", "the other login's")
  // An answer that comes late is older; a server that cannot say leaves what was known.
  let late = (_: Map<string, PlanLimits>) => {}
  const slow = facts.learn(() => new Promise((resolve) => (late = resolve)))
  await facts.learn(async () => new Map([["codex", { weekly: 0.2, limited: false }]]))
  late(new Map())
  await slow
  await facts.learn(() => Promise.reject(new Error("no such call")))
  await waitFor(() => w.text(".usage") === "week 20%", "the newest")
})

test("a limit whose reset has passed holds nothing up; one days off has its day", () => {
  const now = new Date(2026, 0, 5, 12).getTime()
  const limited = (resetsAt?: number) => limitParts({ limited: true, ...(resetsAt === undefined ? {} : { resetsAt }) }, now).map((part) => part.text)
  expect(limited()).toEqual(["limited"])
  expect(limited(now)).toEqual([])
  expect(limited(new Date(2026, 0, 5, 14, 5).getTime())).toEqual(["limited · resets 14:05"])
  expect(limited(new Date(2026, 0, 8, 9, 30).getTime())[0]).toMatch(/resets Thu.* 8 Jan 09:30$/)
  expect(limitParts({ limited: false, session: 0.8 }, now)).toEqual([{ text: "5h 80%", level: "near" }])
  expect(limitParts({ limited: false }, now)).toEqual([])
})

test("what waits on the server's limits is counted, and goes at 0", async () => {
  const w = await world()
  const at = `${NODE}/limits/main`
  w.gw.set(at, "Limits", "rate_waiting", 2)
  w.gw.set(at, "Limits", "spawns_waiting", 1)
  await waitFor(() => w.text(".usage") === "3 waiting on limits", "the count")
  w.gw.set(at, "Limits", "rate_waiting", 0)
  w.gw.set(at, "Limits", "spawns_waiting", 0)
  await waitFor(() => !w.has(".usage"), "none waits")
})

test("context chips stand over the box, show what is in them, and are taken off", async () => {
  const w = await world()
  const [one, two] = w.threads as [string, string]
  const chip = (id: number, title: string, body: string, thread = one) => {
    for (const [prop, value] of Object.entries({ title, kind: "text", body })) w.gw.set(`${thread}/context/${id}`, "Context", prop, value, thread)
  }
  chip(10, "PR #212", "2 failing checks")
  chip(9, "notes", "remember")
  chip(1, "elsewhere", "x", two)
  const names = () => w.all(".chip-open").map((e) => e.textContent)
  await waitFor(() => names().length === 2 && names()[1] === "PR #212", "the chips")
  expect(names()).toEqual(["notes", "PR #212"])
  w.all(".chip-open")[1]!.click()
  expect(w.text(".chip-body")).toBe("2 failing checks")
  const cross = (name: string) => w.all(".chip button").find((e) => e.attributes.get("aria-label") === `Remove ${name}`)!
  cross("PR #212").click()
  await w.settle()
  expect(w.calls.filter((call) => call.startsWith("chip"))).toEqual([`chip ${one} 10`])
  // It goes when the server says so.
  expect(names()).toHaveLength(2)
  w.gw.remove(`${one}/context/10`, "Context", one)
  await waitFor(() => names().length === 1, "the chip gone")
  expect(w.has(".chip-body")).toBe(false)
  w.ports.chipRemove = async () => {
    throw new Error("no")
  }
  cross("notes").click()
  await waitFor(() => w.app.tells.now !== undefined, "why not")
  expect(w.app.tells.now!.text).toBe("Could not remove notes: no")
  expect(names()).toEqual(["notes"])
})

test("a TodoWrite call sets the thread's todos; another call sets none", () => {
  const { decode } = logDecoders()
  const call = (name: string, input: unknown) =>
    decode({ thread: "t", seq: 1n, kind: "thread.tool_call", actor: "", timeMs: 0n, payload: toBinary(ToolCallEventSchema, create(ToolCallEventSchema, { id: "c1", name, inputJson: JSON.stringify(input) })) })
  const todos = [{ content: "Read", status: "completed", activeForm: "Reading" }, { content: "Fix" }, { status: "pending" }, null]
  expect(call("TodoWrite", { todos }).map((event) => event.kind)).toEqual(["tool_call", "todos"])
  expect(call("TodoWrite", { todos })[1]).toEqual({
    kind: "todos",
    todos: [
      { content: "Read", status: "completed", active_form: "Reading" },
      { content: "Fix", status: "pending" },
    ],
  })
  for (const [name, input] of [["Bash", { todos }], ["TodoWrite", {}], ["TodoWrite", null]] as const) expect(call(name, input).map((event) => event.kind)).toEqual(["tool_call"])
})

const raise = (gw: FakeGateway, at: string, message: string) => {
  gw.set(at, "Notice", "level", "warn")
  gw.set(at, "Notice", "message", message)
}

test("a notice the server takes back leaves the chat, also of a chat opened again; what the chat says stays", async () => {
  const w = await world()
  // The small page has no height, so it draws no rows: the chat as data.
  const said = () => (w.app.session.page?.transcript.blocks() ?? []).flatMap(({ items }) => items.map((item) => (item.kind === "notice" ? item.text : item.kind)))
  const cleared = `${NODE}/svc/notices/notice/n1`
  raise(w.gw, cleared, "disk almost full")
  await waitFor(() => said().length === 1, "the first")
  say(w.gw, { kind: "text", text: "hello" } as Event)
  raise(w.gw, `${NODE}/limits/main/notice/n2`, "a bad rule")
  await waitFor(() => said().length === 3, "the second")
  expect(said()).toEqual(["disk almost full", "assistant", "a bad rule"])
  // Only the notices service clears one.
  expect([cleared, `${NODE}/limits/main/notice/n2`, `${w.threads[0]}/notice/n3`, "h7:waiting", undefined].map(clearable)).toEqual([true, false, false, false, false])
  await clearNotice(w.app, cleared)
  expect(w.calls).toContain(`clear ${cleared}`)
  // Gone at the server's yes, also while its node is still there.
  expect(said()).toEqual(["assistant", "a bad rule"])
  w.gw.set(cleared, "Notice", "level", "error")
  w.gw.remove(cleared, "Notice")
  await w.gw.drop()
  await waitFor(() => !w.app.link.up, "the drop")
  await waitFor(() => w.app.link.up && w.app.session.followed, "the thread again")
  expect(said()).toEqual(["assistant", "a bad rule"])
  w.gw.remove(`${NODE}/limits/main/notice/n2`, "Notice")
  await waitFor(() => said().length === 1, "the other gone")
})

test("what the server keeps twice shows once, as the one that can be cleared, whichever comes first", async () => {
  const w = await world(0)
  const texts = () => w.app.session.notices.map(({ text, id }) => [text, id])
  const both = (n: number, message: string) => {
    const [service, limits] = [`${NODE}/svc/notices/notice/n${n}`, `${NODE}/limits/main/notice/n${n}`]
    for (const at of [service, limits]) w.gw.set(at, "Notice", "code", "h7/account_list_changed")
    return { service: () => raise(w.gw, service, message), limits: () => raise(w.gw, limits, `${NODE}/svc/accounts: ${message}`), at: service, twin: limits }
  }
  const shown = (message: string) => `${message} [h7/account_list_changed]\n${CODES["h7/account_list_changed"].next}`
  const one = both(1, "an account was added")
  one.limits()
  await waitFor(() => texts().length === 1, "the first")
  one.service()
  await waitFor(() => texts()[0]?.[1] === one.at, "the one that can be cleared")
  expect(texts()).toEqual([[shown("an account was added"), one.at]])
  const two = both(2, "the default was changed")
  two.service()
  two.limits()
  await waitFor(() => texts().length === 2, "the second")
  // Only in the limits, or of a part that says something else: it shows.
  raise(w.gw, `${NODE}/limits/main/notice/n3`, `${NODE}/svc/exec: the default was changed`)
  await waitFor(() => texts().length === 3, "one of its own")
  expect(texts().slice(0, 2)).toEqual([[shown("an account was added"), one.at], [shown("the default was changed"), two.at]])
})

test("one that comes again with other words changes in place", async () => {
  const w = await world()
  const transcript = w.app.session.page!.transcript
  transcript.notice("2 waiting", "info", "h7:waiting")
  transcript.notice("3 waiting", "info", "h7:waiting")
  transcript.notice("3 waiting")
  expect(transcript.items.map((item) => item.kind === "notice" && item.text)).toEqual(["3 waiting", "3 waiting"])
  transcript.dropNotice("h7:waiting")
  expect(transcript.items).toHaveLength(1)
})

test("on the home screen too, and one taken back before a chat opens does not come up in it", async () => {
  const w = await world(0)
  const raised = `${NODE}/svc/notices/notice/n1`
  raise(w.gw, raised, "disk almost full")
  await waitFor(() => w.has(".home .notice-clear"), "the notice")
  w.ports.clearNotice = async () => false
  w.get(".notice-clear").click()
  await waitFor(() => w.app.tells.now !== undefined, "why not")
  expect(w.app.tells.now!.text).toBe("This notice cannot be cleared")
  w.gw.remove(raised, "Notice")
  await waitFor(() => !w.has(".notice-clear"), "the notice gone")
  await w.open(w.threads[0]!)
  expect(w.app.session.page!.transcript.items).toEqual([])
})

const asks = (gw: FakeGateway, at: string, question: string, choices: string[]) => {
  for (const [prop, value] of Object.entries({ question, choices, status: "open" })) gw.set(at, "Prompt", prop, value)
}

test("a question of the server's without choices takes typed words, not in its first second", async () => {
  const w = await world()
  const at = `${NODE}/svc/notes/prompt/p1`
  asks(w.gw, at, "What is the branch called?", [])
  await waitFor(() => w.has('.card[data-kind="prompt"] textarea'), "the box")
  expect(w.text(".card-question")).toBe("What is the branch called?")
  w.get('.card[data-kind="prompt"] textarea').focus()
  // Nothing written: nothing sent.
  w.pass()
  w.press("Enter")
  w.app.asks.shown()
  w.write("fix/limits")
  w.press("Enter")
  await w.settle()
  expect(w.gw.answers).toEqual([])
  w.pass()
  w.press("Enter")
  await waitFor(() => w.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: at, answer: "fix/limits" })
  await waitFor(() => !w.has(".card"), "the card gone")
})

test("words the core refuses stay in the box with why, and the question goes once answered elsewhere", async () => {
  const w = await world()
  const at = `${NODE}/svc/notes/prompt/p1`
  asks(w.gw, at, "Name?", [])
  await waitFor(() => w.has(".card textarea"), "the box")
  const refuse = (why: string) => {
    w.app.link.replyText = async () => {
      const { toServerError } = await import("../src/connection/sdk/errors")
      throw toServerError(new H7Error("h7/denied", `refused by the desktop app: ${why}`))
    }
  }
  refuse("only a plugin's install prompt is answered install")
  w.get(".card textarea").focus()
  w.write("install")
  w.pass()
  w.press("Enter")
  await waitFor(() => w.text(".answer-said") !== "" && !w.text(".answer-said").startsWith("Sending"), "why")
  expect(w.text(".answer-said")).toBe("Not taken: only a plugin's install prompt is answered install")
  expect(w.app.asks.prompts[0]).toMatchObject({ text: "install", stage: "open" })
  w.gw.set(at, "Prompt", "status", "answered")
  await waitFor(() => !w.has(".card"), "the card gone")
})

test("a choice the core refuses leaves the question open, and a thread's own question is its card only", async () => {
  const w = await world()
  const at = `${NODE}/svc/plugins/prompt/consent-1-1`
  asks(w.gw, at, "git asks for your permission.", ["allow", "deny"])
  asks(w.gw, `${w.threads[0]}/prompt/p2`, "Which?", [])
  await waitFor(() => w.app.asks.prompts.length === 1, "the question")
  const { client } = w.app.link as unknown as { client: { answerPrompt: unknown } }
  client.answerPrompt = async () => {
    throw new H7Error("h7/denied", "refused by the desktop app: declined")
  }
  const { asks: state } = w.app
  state.answerPrompt(state.prompts[0]!, 0)
  // The core asks about it in a system dialog.
  expect(state.prompts[0]!.stage).toBe("dialog")
  await waitFor(() => state.prompts[0]?.stage === "open", "the no")
  expect(state.prompts.map(({ uiId, said }) => [uiId, said?.kind])).toEqual([[at, "declined"]])
})
