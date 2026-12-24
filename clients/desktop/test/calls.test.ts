// What a tool call's row says when its own result does not say it all.

import { describe, expect, test } from "bun:test"

import type { Agent, Event } from "../src/protocol"
import { agentOutcome, batchAtWork, callState, launched, pendingCalls } from "../src/state/calls"
import type { Card } from "../src/state/cards"
import type { Tool } from "../src/view/tools"
import { Transcript } from "../src/view/transcript"

const call = (id: string, name = "Bash"): Event => ({ kind: "tool_call", id, name, input: {} })
const result = (id: string): Event => ({ kind: "tool_result", id, output: "", is_error: false })
const played = (...events: Event[]) => {
  const t = new Transcript()
  for (const event of events) t.apply(event)
  return t
}
const approval = (requestId: string, more: Partial<Card> = {}): Card => ({ kind: "approval", requestId, tool: "Bash", input: {}, ...more }) as Card
const question = (requestId: string): Card => ({ kind: "question", requestId, questions: [] })
const agent = (change: Partial<Agent> = {}): Agent => ({ id: "t", n: 1, name: "audit", kind: "", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [], ...change })
const NOTICE = "Async agent launched successfully.\nagentId: a1"
const task = (output: string | undefined, more: Partial<Tool> = {}): Tool => ({ id: "t", name: "Task", input: {}, ended: false, ...(output === undefined ? {} : { result: { output, isError: false } }), ...more })

describe("the calls that wait for you", () => {
  const named = (cards: Card[], t: Transcript, of?: string) => [...pendingCalls(cards, t, of)].map(([id, card]) => `${id} ${card.requestId}`)

  test("the call a card names, and the Task of the subagent that asks", () => {
    expect(named([approval("r1", { toolUseId: "1" }), approval("r2", { toolUseId: "inner", agentId: "task" })], played(call("1"), call("task", "Task")))).toEqual(["1 r1", "inner r2", "task r2"])
  })

  test("a card that names none is about the newest call of its tool that runs, two such cards about two", () => {
    const t = played(call("1"), call("2"), call("3"), result("3"), call("4", "Read"), call("q", "AskUserQuestion"))
    expect(named([approval("r1")], t)).toEqual(["2 r1"])
    expect(named([approval("r1"), approval("r2"), approval("r3")], t)).toEqual(["2 r1", "1 r2"])
    // One named by its id is not taken, whichever card is first.
    expect(named([approval("r1"), approval("r2", { toolUseId: "2" })], t)).toEqual(["2 r2", "1 r1"])
    expect(named([question("r1")], t)).toEqual(["q r1"])
  })

  test("only in the transcript of who asks", () => {
    const t = played(call("1"))
    expect(named([approval("r1", { agentId: "a" })], t)).toEqual(["a r1"])
    expect(named([approval("r1", { agentId: "a" })], t, "a")).toEqual(["a r1", "1 r1"])
    expect(named([approval("r1")], t, "a")).toEqual([])
  })
})

describe("a Task", () => {
  test("is launched when its result only says that, by the server's rule", () => {
    expect(launched(task(NOTICE))).toBe(true)
    expect(launched(task("Agent launched.", { input: { run_in_background: true } }))).toBe(true)
    expect(launched(task("Agent launched."))).toBe(false)
    expect(launched(task("I launched it", { input: null }))).toBe(false)
    expect(launched(task(undefined))).toBe(false)
    expect(launched(task("", { result: { output: NOTICE, isError: true } }))).toBe(false)
  })

  test("in the background goes as its subagent does", () => {
    for (const state of ["running", "waiting", "done", "failed"] as const) expect(callState(task(NOTICE), agent({ state }), undefined)).toBe(state)
    expect(callState(task(NOTICE), agent(), approval("r"))).toBe("waiting")
    // Its subagent is not known, as from an older server.
    expect(callState(task(NOTICE), undefined, undefined)).toBe("done")
  })

  test("any other call goes by its own result", () => {
    expect(callState(task(undefined), agent(), undefined)).toBe("running")
    expect(callState(task(undefined), undefined, approval("r"))).toBe("waiting")
    expect(callState(task(undefined, { ended: true }), agent(), approval("r"))).toBe("interrupted")
    expect(callState(task("found it"), agent(), undefined)).toBe("done")
    expect(callState(task("", { result: { output: "", isError: true } }), undefined, undefined)).toBe("failed")
  })

  test("says what its subagent did and how long that took", () => {
    expect(agentOutcome(agent({ state: "done", started_at: 1000, ended_at: 66_000, result: "All\u202e fine" }))).toEqual({ right: [{ text: "All fine", tone: "plain" }], time: "1:05" })
    expect(agentOutcome(agent({ state: "failed", ended_at: 2000 }))).toEqual({ right: [{ text: "failed", tone: "err" }], time: "2.0s" })
  })
})

test("a folded batch says what its background subagents still do, and nothing once they are done", () => {
  const tools = ["a", "b", "c"].map((id) => task(NOTICE, { id }))
  const agents = (...states: Agent["state"][]) => states.map((state, i) => agent({ id: "abc"[i]!, state }))
  expect(batchAtWork(tools, agents("running", "waiting", "done"), new Map())).toEqual({ state: "waiting", words: "1 waiting for you, 1 running" })
  expect(batchAtWork(tools, agents("running", "running", "done"), new Map())).toEqual({ state: "running", words: "2 running" })
  expect(batchAtWork(tools, agents("done", "failed", "done"), new Map())).toBeUndefined()
})
