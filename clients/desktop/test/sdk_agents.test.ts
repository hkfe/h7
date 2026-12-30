// What subagents ask (src/connection/sdk/agents.ts): their cards come from
// their own logs, on the link over the SDK's FakeGateway.

import { afterEach, expect, test } from "bun:test"

import type { Event } from "../src/model"
import { waitFor } from "./helpers"
import { promptClosed, prompts, request, say, sdkApp } from "./sdk_fakes"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

const ask = (request_id: string) => ({ kind: "approval_needed", request_id, tool: "Bash", input: { command: "ls" } }) as Event
const answered = (request_id: string) => ({ kind: "approval_resolved", request_id }) as Event

async function world() {
  const { gw, app, server, calls, threads, close } = await sdkApp({ title: "one", status: "running" }, "two")
  closers.push(close)
  const [one, two] = threads as [string, string]
  const agent = `${one}/agent/a1`
  const status = (to: string, at = agent, thread = one) => gw.set(at, "Agent", "status", to, thread)
  const open = async (thread: string) => {
    await app.session.open({ session_id: thread, cwd: "/work", title: "" })
    await waitFor(() => app.session.info?.session_id === thread, "the thread shown")
  }
  await waitFor(() => app.threads.get(two) !== undefined, "the threads listed")
  const cards = () => app.session.cards.map((card) => `${card.requestId} ${card.agentId}`)
  return { gw, app, server, calls, one, two, agent, status, open, cards }
}

test("a waiting subagent's approval comes up in its thread, is answered there and goes once answered", async () => {
  const { gw, server, calls, one, agent, status, open, cards } = await world()
  status("running")
  await open(one)
  say(gw, ask("r1"), agent)
  status("waiting")
  await waitFor(() => cards().length === 1, "the card")
  expect(cards()).toEqual(["r1 a1"])
  // A second one, while it still waits for the first.
  say(gw, ask("r2"), agent)
  await waitFor(() => cards().length === 2, "the second card")
  await server.request({ type: "session.approve", session_id: one, request_id: "r1", decision: "allow" })
  expect(calls).toContain("approve r1 allow")
  say(gw, answered("r1"), agent)
  await waitFor(() => cards().length === 1, "the first card gone")
  expect(cards()).toEqual(["r2 a1"])
  // It goes on, or ends, with no answer in its log yet.
  status("running")
  await waitFor(() => cards().length === 0, "no card left")
})

test("a thread opened while a subagent below another waits shows only what is still open", async () => {
  const { gw, one, agent, status, open, cards } = await world()
  const below = `${agent}/agent/b2`
  say(gw, ask("old"), below)
  say(gw, answered("old"), below)
  say(gw, ask("new"), below)
  status("running")
  status("waiting", below)
  await open(one)
  await waitFor(() => cards().length > 0, "the card")
  expect(cards()).toEqual(["new b2"])
})

test("another thread's subagent shows no card, and a thread shown again has its card again", async () => {
  const { gw, one, two, agent, status, open, cards } = await world()
  say(gw, ask("r1"), agent)
  status("waiting")
  await open(two)
  await new Promise((resolve) => setTimeout(resolve, 30))
  expect(cards()).toEqual([])
  await open(one)
  await waitFor(() => cards().length === 1, "the card")
  await open(two)
  expect(cards()).toEqual([])
  await open(one)
  await waitFor(() => cards().length === 1, "the card again")
  // The subagent is gone from the tree: nothing waits any more.
  gw.remove(agent, "Agent", one)
  await waitFor(() => cards().length === 0, "the card gone")
})

const settle = () => new Promise((resolve) => setTimeout(resolve, 30))

test("an approval a kept rule answers never comes up; one a person has to answer does", async () => {
  const { gw, app, one, agent, status, open, cards } = await world()
  const seen: string[] = []
  await open(one)
  const stop = app.session.watch.on(() => seen.push(...cards()))
  // The thread's own, and a subagent's.
  request(gw, ask("kept"), one)
  request(gw, ask("kept below"), agent)
  status("waiting")
  await settle()
  expect(cards()).toEqual([])
  request(gw, answered("kept"), one)
  request(gw, answered("kept below"), agent)
  status("running")
  await settle()
  expect(seen).toEqual([])
  // The prompt comes after the request, or before it: the server writes them side by side.
  request(gw, ask("r1"), one)
  prompts(gw, "p1", one)
  await waitFor(() => cards().length === 1, "the first card")
  promptClosed(gw, "p1", one)
  request(gw, answered("r1"), one)
  await waitFor(() => cards().length === 0, "the first card gone")
  prompts(gw, "p2", one)
  request(gw, ask("r2"), one)
  await waitFor(() => cards().length === 1, "the second card")
  expect(cards()).toEqual(["r2 undefined"])
  stop()
})

test("a thread opened while it waits for a person shows its approval, and none the server still looks at", async () => {
  const { gw, one, two, open, cards } = await world()
  request(gw, ask("r1"), one)
  await open(one)
  await settle()
  expect(cards()).toEqual([])
  await open(two)
  prompts(gw, "p1", one)
  await open(one)
  await waitFor(() => cards().length === 1, "the card")
  expect(cards()).toEqual(["r1 undefined"])
})
