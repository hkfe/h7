// The agents' timeline: the part of the day it shows, its rows, where each
// bar begins and ends, the times over them, and the steps back and on.

import { expect, test } from "bun:test"

import type { Agent } from "../src/model"
import { daysOf, RANGES, type Timeline, timelineOf, timeOf } from "../src/state/timeline"

const [SECOND, MINUTE, HOUR, DAY] = [1000, 60_000, 3_600_000, 86_400_000]
/** Two in the afternoon where the tests run; no clock changes that week. */
const T = new Date(2026, 0, 14, 14).getTime()
const clock = (hour: number, minute = 0, day = 14) => timeOf(new Date(2026, 0, day, hour, minute).getTime())

let n = 0
/** Begins `from` ms after `T` and ends at `to`; without it, it works. */
const agent = (id: string, from: number, to?: number, more: Partial<Agent> = {}): Agent => ({
  id, n: ++n, name: id, kind: "", state: to === undefined ? "running" : "done", started_at: T + from, tools: 0, tokens: 0, todos: [],
  ...(to === undefined ? {} : { ended_at: T + to }), ...more,
})
/** `a 0-50`, `+b 10-100…` closed and at work, `(c)` not in it itself; to the tenth of a percent. */
const bars = ({ rows }: Timeline) =>
  rows.map(({ key, open, depth, inside, bar }) => `${"  ".repeat(depth)}${open === false ? "+" : ""}${inside ? key : `(${key})`} ${Number(bar.left.toFixed(1))}-${Number((bar.left + bar.width).toFixed(1))}${bar.running ? "…" : ""}`)
const labels = ({ ticks }: Timeline) => ticks.map(({ label }) => label)
const keys = ({ rows }: Timeline) => rows.map(({ key }) => key)

test("the line ends at the last end and is as long as its range, each swarm's own by when they began", () => {
  const agents = [agent("late", 6 * MINUTE, 15 * MINUTE), agent("p", 0, 12 * MINUTE), agent("c2", 6 * MINUTE, 9 * MINUTE, { parent: "p" }), agent("c1", 3 * MINUTE, 6 * MINUTE, { parent: "p" })]
  const line = timelineOf(agents, { now: T + DAY })
  expect(bars(line)).toEqual(["p 0-80", "  c1 20-40", "  c2 40-60", "late 40-100"])
  expect(line).toMatchObject({ range: "15m", from: T, to: T + 15 * MINUTE, live: false, earlier: 0, later: 0, totals: { all: 4, finished: 4 } })
})

test("while one works or waits the line goes to now, and its bar with it", () => {
  const agents = [agent("a", 0, 3 * MINUTE), agent("w", 9 * MINUTE), agent("q", 6 * MINUTE, undefined, { state: "waiting" })]
  const line = timelineOf(agents, { now: T + 15 * MINUTE })
  expect(bars(line)).toEqual(["a 0-20", "q 40-100…", "w 60-100…"])
  expect(line).toMatchObject({ to: T + 15 * MINUTE, live: true })
  // Seen from before now it is not live, and one that works fills it.
  const old = timelineOf(agents, { now: T + HOUR, range: "15m", end: T + 30 * MINUTE })
  expect(bars(old)).toEqual(["q 0-100…", "w 0-100…"])
  expect(old.live).toBe(false)
})

test("the first range is the shortest that has them all, else the longest; one chosen stays", () => {
  const of = (ms: number) => timelineOf([agent("a", 0, ms)]).range
  expect([of(0), of(15 * MINUTE), of(16 * MINUTE), of(5 * HOUR), of(20 * HOUR), of(9 * DAY)]).toEqual(["15m", "15m", "1h", "6h", "24h", "24h"])
  expect(timelineOf([agent("a", 0, 9 * DAY)], { range: "1h" })).toMatchObject({ range: "1h", from: T + 9 * DAY - HOUR })
})

test("the times over it are those of the user's clock, and a new day is its date", () => {
  const of = (range: (typeof RANGES)[number]["name"], end: number) => labels(timelineOf([agent("a", -3 * DAY, 3 * DAY)], { range, end }))
  expect(of("15m", T + 7 * MINUTE)).toEqual([clock(13, 54), clock(13, 57), clock(14), clock(14, 3), clock(14, 6)])
  expect(of("1h", T + 5 * MINUTE)).toEqual([clock(13, 10), clock(13, 20), clock(13, 30), clock(13, 40), clock(13, 50), clock(14)])
  expect(of("6h", T + 30 * MINUTE)).toEqual([9, 10, 11, 12, 13, 14].map((hour) => clock(hour)))
  expect(of("24h", T)).toEqual([clock(16), clock(20), daysOf(T, T), clock(4), clock(8), clock(12)])
  expect(daysOf(T - DAY, T)).toContain("13")
  const newYear = daysOf(new Date(2026, 11, 31, 22).getTime(), new Date(2027, 0, 1, 3).getTime())
  expect(newYear).toMatch(/31.*1/)
  expect(newYear).not.toMatch(/2026|2027/)
})

test("2 to 7 times in any range, in order and with room between them, whatever the moment", () => {
  for (const { name } of RANGES) {
    // Over a year: also the days on which a clock goes on or back.
    for (let end = T; end < T + 366 * DAY; end += 5 * HOUR + 7 * MINUTE + 13 * SECOND) {
      const { ticks } = timelineOf([agent("a", -DAY, 400 * DAY)], { range: name, end })
      expect(ticks.length).toBeGreaterThan(1)
      expect(ticks.length).toBeLessThanOrEqual(7)
      ticks.forEach(({ at }, i) => i > 0 && expect(at - ticks[i - 1]!.at).toBeGreaterThan(12))
    }
  }
})

test("only those that ran in it have a row, under all over them; the others are counted by side", () => {
  const agents = [
    agent("old", 0, MINUTE),
    agent("p", 2 * MINUTE, 3 * MINUTE),
    agent("in", 5 * HOUR, 5 * HOUR + 6 * MINUTE, { parent: "p" }),
    agent("out", 4 * MINUTE, 5 * MINUTE, { parent: "p" }),
    agent("new", 9 * HOUR, 9 * HOUR + MINUTE),
  ]
  const line = timelineOf(agents, { range: "15m", end: T + 5 * HOUR + 15 * MINUTE })
  expect(bars(line)).toEqual(["(p) 0-0", "  in 0-40"])
  expect(line).toMatchObject({ earlier: 3, later: 1, totals: { all: 5 } })
  // Closed, a swarm covers all that is under it.
  expect(bars(timelineOf(agents, { range: "15m", end: T + 5 * HOUR + 15 * MINUTE, chosen: new Map([["p", false]]) }))).toEqual(["+p 0-40"])
})

test("a step back or on is one line long, and passes over the time in which none ran", () => {
  const agents = [agent("a", 0, 20 * MINUTE), agent("b", 8 * HOUR, 8 * HOUR + MINUTE), agent("c", DAY, DAY + 40 * MINUTE)]
  const at = (end?: number) => timelineOf(agents, { range: "15m", ...(end === undefined ? {} : { end }) })
  const seen: string[][] = []
  let line = at()
  for (let i = 0; i < 9 && line.to > line.first; i++, line = at(line.back)) seen.push(keys(line))
  expect([...seen, keys(line)]).toEqual([["c"], ["c"], ["c"], ["b"], ["a"], ["a"]])
  expect(line).toMatchObject({ from: T, earlier: 0 })
  const on: string[][] = []
  for (let i = 0; i < 9 && line.to < line.last; i++, line = at(line.next)) on.push(keys(line))
  expect([...on, keys(line)]).toEqual([["a"], ["a"], ["b"], ["c"], ["c"], ["c"]])
  expect(line.to).toBe(line.last)
})

test("the line never ends before its first or after its last", () => {
  const agents = [agent("a", 0, 5 * HOUR)]
  expect(timelineOf(agents, { range: "1h", end: 0 })).toMatchObject({ from: T, to: T + HOUR })
  expect(timelineOf(agents, { range: "1h", end: T + DAY }).to).toBe(T + 5 * HOUR)
  // Less than its range was ever worked.
  expect(timelineOf([agent("a", 0, MINUTE)], { range: "24h", end: 0 }).to).toBe(T + MINUTE)
})

test("a filter leaves the line as it is", () => {
  const agents = [agent("a", 0, 3 * MINUTE), agent("p", 3 * MINUTE, 9 * MINUTE), agent("f", 6 * MINUTE, 9 * MINUTE, { parent: "p", state: "failed" }), agent("w", 9 * MINUTE)]
  const line = timelineOf(agents, { filter: "failed", now: T + 15 * MINUTE })
  expect(bars(line)).toEqual(["p 20-60", "  f 40-60"])
  expect(line).toMatchObject({ from: T, live: true, totals: { all: 4 } })
  expect(timelineOf(agents, { filter: "failed", past: new Set(["f"]), now: T + 15 * MINUTE }).rows).toEqual([])
})

test("a closed swarm covers all that is under it, however deep; open, a bar is one's own time", () => {
  const agents = [agent("p", 0, 3 * MINUTE), agent("c", 0, 6 * MINUTE, { parent: "p" }), agent("g", 3 * MINUTE, undefined, { parent: "c" })]
  const at = (...shut: string[]) => timelineOf(agents, { chosen: new Map(shut.map((id) => [id, false])), now: T + 15 * MINUTE })
  expect(bars(at())).toEqual(["p 0-20", "  c 0-40", "    g 20-100…"])
  expect(bars(at("c"))).toEqual(["p 0-20", "  +c 0-100…"])
  expect(bars(at("p"))).toEqual(["+p 0-100…"])
  // How long is said of what the bar covers.
  expect([at(), at("c"), at("p")].map(({ rows }) => rows.map(({ bar }) => bar.ms / MINUTE))).toEqual([[3, 6, 12], [3, 15], [15]])
})

test("no agent: no rows, no times", () => {
  expect(timelineOf([])).toMatchObject({ rows: [], ticks: [], from: 0, to: 0, live: false, earlier: 0, later: 0 })
})

test("clocks that disagree: an end before the start is no time, one that begins after now moves now", () => {
  expect(bars(timelineOf([agent("a", 0, 15 * MINUTE), agent("back", 3 * MINUTE, 0)]))).toEqual(["a 0-100", "back 20-20"])
  const ahead = timelineOf([agent("a", 0), agent("c", 15 * MINUTE)], { now: T + MINUTE })
  expect(bars(ahead)).toEqual(["a 0-100…", "c 100-100…"])
  // Over, but when is not known.
  expect(bars(timelineOf([agent("a", 0, 15 * MINUTE), agent("lost", 3 * MINUTE, undefined, { state: "done" })]))).toEqual(["a 0-100", "lost 20-20"])
})

test("the one that took longest is told of each open swarm and of the main agent's own", () => {
  const agents = [agent("p", 0, 50), agent("c1", 0, 20, { parent: "p" }), agent("c2", 10, 40, { parent: "p" }), agent("z", 10, 90), agent("only", 10, 90, { parent: "z" }), agent("q", 20, 50), agent("d1", 20, 30, { parent: "q" }), agent("d2", 40, 50, { parent: "q" })]
  const longest = (...shut: string[]) => timelineOf(agents, { chosen: new Map(shut.map((id) => [id, false])) }).rows.filter(({ longest }) => longest).map(({ key }) => key)
  // Neither one alone nor two alike.
  expect(longest()).toEqual(["c2", "z"])
  expect(longest("p")).toEqual(["z"])
})

test("any agents at all: every bar inside the line, and by stepping back each is seen", () => {
  let seed = 7
  const next = (below: number) => (seed = (seed * 48271) % 2147483647) % below
  for (let round = 0; round < 100; round++) {
    const agents = Array.from({ length: 1 + next(30) }, (_, i) => {
      const from = next(2) * next(2 * DAY) + next(5 * MINUTE)
      return agent(`${round}.${i}`, from, next(4) ? from + next(3 * MINUTE) - SECOND : undefined, i > 0 && next(2) ? { parent: `${round}.${next(i)}` } : {})
    })
    const { name } = RANGES[next(4)]!
    const seen = new Set<string>()
    let end: number | undefined
    for (let i = 0; i < 400; i++) {
      const line = timelineOf(agents, { chosen: new Map(agents.map(({ id }) => [id, true])), now: T + 2 * DAY, range: name, ...(end === undefined ? {} : { end }) })
      for (const { key, bar, inside } of line.rows) {
        if (inside) seen.add(key)
        expect(bar.left >= 0 && bar.width >= 0 && bar.left + bar.width <= 100.001).toBe(true)
      }
      if (line.to <= line.first) break
      end = line.back
    }
    expect(seen.size).toBe(agents.length)
  }
})

test("200 agents are cheap to place again each second", () => {
  const agents = Array.from({ length: 200 }, (_, i) => agent(`a${i}`, i * HOUR, i % 9 ? i * HOUR + MINUTE : undefined, i % 5 ? { parent: `a${i - (i % 5)}` } : {}))
  const from = performance.now()
  for (let i = 0; i < 100; i++) timelineOf(agents, { now: T + 200 * HOUR + i * SECOND })
  const each = (performance.now() - from) / 100
  // A frame is 16 ms; loose, for a slow machine.
  expect(each).toBeLessThan(16)
})

test("one whose start is not known has no row, and one whose end is not known has no time", () => {
  const waits = { ...agent("waits", 0), started_at: 0 }
  const over = { ...agent("over", 60_000), state: "done" as const }
  const line = timelineOf([agent("works", 0), waits, over], { now: T + 120_000 })
  expect(line.rows.map(({ key }) => key)).toEqual(["works", "over"])
  expect(line.rows[1]!.bar).toMatchObject({ endless: true, running: false, ms: 0 })
  expect([line.rows[0]!.bar.endless, line.totals.all]).toEqual([undefined, 3])
})
