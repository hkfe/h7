// The rows of the agents' sidebar.

import { expect, test } from "bun:test"

import type { Agent } from "../src/protocol"
import { type Swarm, swarmOf } from "../src/state/swarm"
import { endsSay } from "../src/state/tasks"

let n = 0
const agent = (id: string, parent?: string, state: Agent["state"] = "running"): Agent => ({
  id, n: ++n, name: id, kind: "", state, started_at: 0, tools: 0, tokens: 0, todos: [], ...(parent === undefined ? {} : { parent }),
})
/** `a`, `  b` one level in, `+c` closed, `3 done`. */
const lines = ({ rows }: Swarm) =>
  rows.map((row) => `${"  ".repeat(row.depth)}${row.kind === "done" ? `${row.open ? "" : "+"}${endsSay(row)}` : `${row.under && !row.open ? "+" : ""}${row.agent.id}`}`)

test("each agent is under the one that started it, however deep, in the order they started", () => {
  const agents = [agent("a"), agent("b"), agent("a1", "a"), agent("b1", "b"), agent("a1x", "a1"), agent("a2", "a")]
  expect(lines(swarmOf(agents.toReversed()))).toEqual(["a", "  a1", "    a1x", "  a2", "b", "  b1"])
})

test("one whose starter is not known, or came after it, is the main agent's", () => {
  const [late, early] = [agent("late", "early"), agent("early")]
  expect(lines(swarmOf([late, early, agent("x", "gone"), agent("self", "self")]))).toEqual(["late", "early", "x", "self"])
})

test("many finished ones fold into one line, which opens; a failed one keeps its row", () => {
  const agents = [agent("works"), ...Array.from({ length: 6 }, (_, i) => agent(`d${i}`, undefined, "done")), agent("bad", undefined, "failed")]
  expect(lines(swarmOf(agents))).toEqual(["works", "bad", "+6 done"])
  expect(lines(swarmOf(agents, new Map([["done:", true]])))).toEqual(["works", "bad", "6 done", "d0", "d1", "d2", "d3", "d4", "d5"])
  // Five have their rows, in their places.
  expect(lines(swarmOf(agents.slice(0, 6)))).toEqual(["works", "d0", "d1", "d2", "d3", "d4"])
  const { working, waiting, failed, done } = swarmOf(agents)
  expect([working, waiting, failed, done]).toEqual([1, 0, 1, 6])
})

test("one that is done with all its own is closed; with one of them at work it is open and never folds away", () => {
  const over = [agent("p", undefined, "done"), agent("c", "p", "done")]
  expect(lines(swarmOf(over))).toEqual(["+p"])
  expect(lines(swarmOf(over, new Map([["p", true]])))).toEqual(["p", "  c"])
  const many = Array.from({ length: 6 }, (_, i) => agent(`d${i}`, undefined, "done"))
  expect(lines(swarmOf([...many, agent("q", undefined, "done"), agent("w", "q")]))).toEqual(["q", "  w", "+6 done"])
})

test("one that is done but has a failed one under it, however deep, never folds away", () => {
  const many = Array.from({ length: 6 }, (_, i) => agent(`d${i}`, undefined, "done"))
  const swarm = [agent("q", undefined, "done"), agent("r", "q", "done"), agent("bad", "r", "failed")]
  const { rows } = swarmOf([...many, ...swarm])
  expect(lines({ ...swarmOf([]), rows })).toEqual(["+q", "+6 done"])
  expect(rows[0]).toMatchObject({ under: { all: 2, failed: 1, stopped: 0 } })
})

test("those that failed or were stopped before the last message fold with the finished ones", () => {
  const stopped = (id: string, parent?: string): Agent => ({ ...agent(id, parent, "failed"), result: "stopped" })
  const old = [...Array.from({ length: 4 }, (_, i) => agent(`d${i}`, undefined, "done")), agent("bad", undefined, "failed"), stopped("cut"), agent("over", undefined, "done"), agent("under", "over", "failed")]
  const agents = [...old, agent("new", undefined, "failed"), stopped("newcut")]
  const past = new Set(old.map(({ id }) => id))
  expect(lines(swarmOf(agents, undefined, undefined, past))).toEqual(["new", "newcut", "+5 done, 1 failed, 1 stopped"])
  // Before the message each keeps its row.
  expect(lines(swarmOf(agents))).toEqual(["d0", "d1", "d2", "d3", "bad", "cut", "+over", "new", "newcut"])
  // One that has one at work under it stays in sight.
  expect(lines(swarmOf([...agents, agent("w", "bad")], undefined, undefined, past))).toEqual(["bad", "  w", "new", "newcut", "+5 done, 1 stopped"])
  const { failed, stopped: cut, done, rows } = swarmOf(agents, undefined, undefined, past)
  expect([failed, cut, done]).toEqual([3, 2, 5])
  expect(rows[1]).toMatchObject({ mark: "stopped" })
})

test("the one whose page shows is never hidden", () => {
  const agents = [...Array.from({ length: 6 }, (_, i) => agent(`d${i}`, undefined, "done")), agent("c", "d2", "done")]
  const shut = new Map([["done:", false], ["d2", false]])
  expect(lines(swarmOf(agents, shut))).toEqual(["+6 done"])
  expect(lines(swarmOf(agents, shut, "c"))).toEqual(["6 done", "d0", "d1", "d2", "  c", "d3", "d4", "d5"])
})

test("a closed row says that one under it waits for the user, and counts them all", () => {
  const agents = [agent("p"), agent("c", "p"), agent("w", "c", "waiting"), agent("f", "c", "failed"), agent("d", "p", "done")]
  const row = (chosen?: Map<string, boolean>) => {
    const first = swarmOf(agents, chosen).rows[0]!
    return first.kind === "agent" ? [first.mark, first.under] : []
  }
  const under = { all: 4, left: 2, waits: 1, failed: 1, stopped: 0 }
  expect(row()).toEqual(["working", under])
  expect(row(new Map([["p", false]]))).toEqual(["needs", under])
})

test("two thousand agents in a chain and in one level take no time to speak of", () => {
  const chain = [agent("0")]
  for (let i = 1; i < 2000; i++) chain.push(agent(`${i}`, `${i - 1}`))
  const started = performance.now()
  expect(swarmOf(chain).rows).toHaveLength(2000)
  expect(performance.now() - started).toBeLessThan(500)
})
