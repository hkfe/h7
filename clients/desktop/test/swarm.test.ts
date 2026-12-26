// The rows of the agents' sidebar and of their page, and what they say.

import { expect, test } from "bun:test"

import type { Agent } from "../src/protocol"
import type { Card } from "../src/state/cards"
import { activeOf, type SwarmRow, swarmOf, tableOf } from "../src/state/swarm"
import { amount, doing, noteOf, span } from "../src/ui/agent_words"

let n = 0
const agent = (id: string, parent?: string, state: Agent["state"] = "running", more: Partial<Agent> = {}): Agent => ({
  id, n: ++n, name: id, kind: "", state, started_at: 0, tools: 0, tokens: 0, todos: [], ...(parent === undefined ? {} : { parent }), ...more,
})
const done = (id: string, parent?: string) => agent(id, parent, "done")
const stopped = (id: string, parent?: string) => agent(id, parent, "failed", { result: "stopped" })
const times = (count: number, make: (i: number) => Agent) => Array.from({ length: count }, (_, i) => make(i))
/** `# working 3`, `a`, `  b` one level in, `+c` closed, `q: 3` the finished ones of `q`. */
const lines = (rows: readonly SwarmRow[]) =>
  rows.map((row) => {
    const shut = row.open === false ? "+" : ""
    return row.kind === "head" ? `${shut}# ${row.place} ${row.count}` : row.kind === "group" ? `${shut}${row.of.id}: ${row.count}` : `${"  ".repeat(row.depth)}${shut}${row.agent.id}`
  })
const side = (...of: Parameters<typeof swarmOf>) => lines(swarmOf(...of).rows)
const FINISHED: [string, boolean] = ["in:finished", true]
const opened = new Map([FINISHED])

test("each that works is under the one that started it, however deep, in the order they started", () => {
  const agents = [agent("a"), agent("b"), agent("a1", "a"), agent("b1", "b"), agent("a1x", "a1"), agent("a2", "a")]
  expect(side(agents.toReversed())).toEqual(["# working 6", "a", "  a1", "    a1x", "  a2", "b", "  b1"])
})

test("one whose starter is not known, or came after it, is the main agent's", () => {
  const [late, early] = [agent("late", "early"), agent("early")]
  expect(side([late, early, agent("x", "gone"), agent("self", "self")])).toEqual(["# working 4", "late", "early", "x", "self"])
})

test("what needs the user is first, then what works, what failed, and what is finished, closed; an empty section is not there", () => {
  const agents = [done("d"), agent("f", undefined, "failed"), agent("w"), agent("q", undefined, "waiting"), stopped("s")]
  expect(side(agents)).toEqual(["# needs 1", "q", "# working 1", "w", "# failed 1", "f", "+# finished 2"])
  expect(side(agents, opened).slice(-3)).toEqual(["# finished 2", "d", "s"])
  expect(side([])).toEqual([])
  expect(swarmOf(agents).totals).toMatchObject({ all: 5, needs: 1, working: 1, failed: 1, finished: 2 })
})

test("one that waits or failed inside a swarm is in no closed row: it is listed by itself", () => {
  const agents = [agent("p"), agent("c", "p"), agent("w", "c", "waiting"), agent("f", "c", "failed"), done("d", "p")]
  expect(side(agents, new Map([["p", false]]))).toEqual(["# needs 1", "w", "# working 2", "+p", "# failed 1", "f", "+# finished 1"])
})

test("failures from before the user's last message are finished, and grey; so is what was stopped", () => {
  const agents = [agent("bad", undefined, "failed"), stopped("cut"), agent("new", undefined, "failed")]
  const past = new Set(["bad", "cut"])
  expect(side(agents, opened, undefined, past)).toEqual(["# failed 1", "new", "# finished 2", "bad", "cut"])
  expect(swarmOf(agents, opened, undefined, past).rows.flatMap((row) => (row.kind === "agent" ? row.mark : []))).toEqual(["failed", "stopped", "stopped"])
})

test("the finished ones of a swarm that still works are under its name, a finished swarm is closed", () => {
  const agents = [agent("p"), done("a", "p"), done("b", "p"), done("q"), done("c", "q"), agent("w", "p")]
  expect(side(agents, opened)).toEqual(["# working 2", "p", "  w", "# finished 4", "p: 2", "  a", "  b", "+q"])
  expect(side(agents, new Map([FINISHED, ["done:p", false], ["q", true]])).slice(4)).toEqual(["+p: 2", "q", "  c"])
})

test("one that is done stays with what works as long as one it started does, or waits", () => {
  expect(side([done("q"), agent("w", "q")])).toEqual(["# working 2", "q", "  w"])
  expect(side([done("q"), agent("w", "q", "waiting")])).toEqual(["# needs 1", "w", "# working 1", "q"])
  expect(activeOf([done("q"), agent("w", "q", "waiting"), done("d")])).toBe(2)
})

test("swarms are open while few work, closed when many do, and as the user left them", () => {
  const swarm = (count: number) => [agent("p"), ...times(count - 1, (i) => agent(`w${i}`, "p"))]
  expect(side(swarm(8))).toHaveLength(9)
  expect(side(swarm(9))).toEqual(["# working 9", "+p"])
  expect(side(swarm(9), new Map([["p", true]]))).toHaveLength(10)
  expect(side(swarm(2), new Map([["p", false]]))).toEqual(["# working 2", "+p"])
})

test("the one whose page shows is never hidden", () => {
  const agents = [agent("p"), ...times(9, (i) => done(`d${i}`, "p")), done("x", "d2"), ...times(9, (i) => agent(`w${i}`, "p"))]
  const shut = new Map([["in:finished", false], ["done:p", false], ["d2", false], ["p", false]])
  expect(side(agents, shut)).toEqual(["# working 10", "+p", "+# finished 10"])
  expect(side(agents, shut, "w3")).toContain("  w3")
  const shown = side(agents, shut, "x")
  expect(shown).toContain("    x")
  expect(shown).toContain("+p")
})

test("a swarm's row counts all under it, and has its own state's mark, open or closed", () => {
  const agents = [agent("p", undefined, "running", { tokens: 5 }), agent("c", "p", "running", { tools: 2, tokens: 10 }), agent("w", "c", "waiting", { tokens: 100 }), agent("f", "c", "failed"), done("d", "p")]
  const row = (chosen?: Map<string, boolean>) => {
    const found = swarmOf(agents, chosen).rows.find((row) => row.key === "p")!
    return found.kind === "agent" ? [found.mark, found.under] : []
  }
  const under = { all: 4, done: 1, works: 1, waits: 1, tools: 2, tokens: 110 }
  expect(row()).toEqual(["working", under])
  expect(row(new Map([["p", false]]))).toEqual(["working", under])
  expect(swarmOf(agents).totals).toMatchObject({ tools: 2, tokens: 115 })
})

test("two thousand agents in a chain take no time to speak of", () => {
  const chain = times(2000, (i) => agent(`${i}`, i > 0 ? `${i - 1}` : undefined))
  const all = new Map(chain.map(({ id }) => [id, true]))
  const started = performance.now()
  expect(swarmOf(chain, all).rows).toHaveLength(2001)
  expect(tableOf(chain).rows).toHaveLength(2000)
  expect(performance.now() - started).toBeLessThan(500)
})

test("the page has one tree, what needs the user first, and among many a swarm that is all over is closed", () => {
  const agents = [done("q"), done("q1", "q"), agent("p"), done("a", "p"), agent("w", "p", "waiting"), ...times(4, (i) => done(`d${i}`))]
  const table = (of: Parameters<typeof tableOf>[1] = {}, from = agents) => lines(tableOf(from, of).rows)
  expect(table()).toEqual(["p", "  w", "  a", "+q", "d0", "d1", "d2", "d3"])
  expect(table({}, agents.slice(0, 5))).toEqual(["p", "  w", "  a", "q", "  q1"])
  // A failure in one that is over is in sight.
  expect(table({}, [...agents, agent("bad", "q", "failed")]).slice(3, 6)).toEqual(["q", "  bad", "  q1"])
  expect(table({ chosen: new Map([["p", false], ["q", true]]) })).toEqual(["+p", "q", "  q1", "d0", "d1", "d2", "d3"])
})

test("a filter keeps what an agent is under", () => {
  const agents = [agent("p"), done("c", "p"), agent("bad", "c", "failed"), agent("w", "p"), done("d")]
  const filtered = (filter: "working" | "failed" | "finished") => lines(tableOf(agents, { filter }).rows)
  expect(filtered("failed")).toEqual(["p", "  c", "    bad"])
  expect(filtered("working")).toEqual(["p", "  w"])
  expect(filtered("finished")).toEqual(["p", "  c", "d"])
  const waits = [agent("p"), agent("w", "p", "waiting")]
  expect(["needs", "working"].map((filter) => lines(tableOf(waits, { filter: filter as "needs" | "working" }).rows))).toEqual([["p", "  w"], ["p"]])
})

test("a column sorts each swarm in itself, a swarm by all that is under it", () => {
  const agents = [agent("b", undefined, "running", { tokens: 1 }), agent("b1", "b", "running", { tokens: 5 }), agent("b2", "b", "running", { tokens: 9 }), agent("a", undefined, "done", { tokens: 10, ended_at: 7 })]
  const sorted = (by: "agent" | "tokens" | "time", down: boolean) => lines(tableOf(agents, { sort: { by, down }, now: 3 }).rows)
  expect(sorted("tokens", true)).toEqual(["b", "  b2", "  b1", "a"])
  expect(sorted("tokens", false)).toEqual(["a", "b", "  b1", "  b2"])
  expect(sorted("agent", false)).toEqual(["a", "b", "  b1", "  b2"])
  expect(sorted("time", true)[0]).toBe("a")
})

test("what one does is said without the folder it does it in", () => {
  expect(doing("Run cd /Users/ada/work/shop && cargo test")).toBe("Run cargo test")
  expect(doing(`Run cd "/Users/ada/my work" && cd api; ls`)).toBe("Run ls")
  expect(doing("Run cd C:\\Users\\ada\\shop && dir")).toBe("Run dir")
  expect(doing("Edit /home/ada/shop/src/a.rs", "/home/ada/shop")).toBe("Edit src/a.rs")
  expect(doing("Edit /Users/ada/shop/src/a.rs")).toBe("Edit shop/src/a.rs")
  expect(doing("Read C:\\Users\\ada\\shop\\a.rs")).toBe("Read shop\\a.rs")
  for (const said of ["Read src/pages/home/index/view.tsx", "Read app/home/widgets/a.ts", "Fetch https://x.com/home/a/b", "Fetch file:///home/ada/b"]) expect(doing(said)).toBe(said)
  expect(doing(`Run diff "/home/ada/a" /Users/ada/b --to=/home/ada/c`)).toBe(`Run diff "a" b --to=c`)
  expect(doing("Run abcd /etc && ls")).toBe("Run abcd /etc && ls")
})

test("one that waits says what for, one without a word of its own what it is at", () => {
  const card = { kind: "approval", requestId: "r", tool: "Bash", input: {}, view: { kind: "run", verb: "Run", target: "ls", summary: "Run ls" } } as Card
  const waits = agent("w", undefined, "waiting")
  expect([noteOf(waits, undefined, card), noteOf(waits, undefined)]).toEqual(["Run ls", "Waits for your answer"])
  expect(noteOf(agent("s"), undefined)).toBe("Starting")
  expect(noteOf(agent("t", undefined, "running", { tools: 1 }), undefined)).toBe("Thinking")
  expect(noteOf(agent("f", undefined, "running", { kind: "workflow" }), undefined)).toBe("")
  expect(noteOf(stopped("x"), undefined)).toBe("Stopped")
  // The row of a swarm says how many itself.
  const leads = agent("l", undefined, "running", { action: "Wait for 3 agents" })
  expect([noteOf(leads, undefined), noteOf(leads, undefined, undefined, { all: 3, done: 1, works: 2, waits: 0, tools: 0, tokens: 0 })]).toEqual(["Wait for 3 agents", ""])
})

test("tokens and times fit their columns", () => {
  expect([0, 900, 3000, 9100, 9960, 48_200, 999_600, 1_240_000, 12_400_000].map(amount)).toEqual(["", "900", "3k", "9.1k", "10k", "48k", "1.0M", "1.2M", "12M"])
  const [minute, hour] = [60_000, 3_600_000]
  expect([589_000, hour - 1, hour, 3 * hour + 16 * minute, 23 * hour, 49 * hour].map(span)).toEqual(["9:49", "59:59", "1h 0m", "3h 16m", "23h 0m", "2d 1h"])
})
