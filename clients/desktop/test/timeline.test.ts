// The agents' timeline: the rows, where each bar begins and ends, the ticks
// of the axis, and the gaps cut out of it.

import { expect, test } from "bun:test"

import type { Agent } from "../src/protocol"
import { type Timeline, timelineOf } from "../src/state/timeline"

const [SECOND, MINUTE, HOUR, DAY] = [1000, 60_000, 3_600_000, 86_400_000]
/** When the first one starts. */
const T = 1_790_000_000_000

let n = 0
/** Begins `from` ms after `T` and ends at `to`; without it, it works. */
const agent = (id: string, from: number, to?: number, more: Partial<Agent> = {}): Agent => ({
  id, n: ++n, name: id, kind: "", state: to === undefined ? "running" : "done", started_at: T + from, tools: 0, tokens: 0, todos: [],
  ...(to === undefined ? {} : { ended_at: T + to }), ...more,
})
/** `a 0-50`, `+b 10-100…` closed and at work; to the tenth of a percent. */
const bars = ({ rows }: Timeline) =>
  rows.map(({ key, open, depth, bar }) => `${"  ".repeat(depth)}${open === false ? "+" : ""}${key} ${Number(bar.left.toFixed(1))}-${Number((bar.left + bar.width).toFixed(1))}${bar.running ? "…" : ""}`)
/** How wide a label is in the font of the page, in pixels, and the line where it is narrowest (webview.test.ts has both as drawn). */
const wide = (label: string) => [...label].reduce((sum, letter) => sum + (/[mw]/.test(letter) ? 10.6 : /[:, ]/.test(letter) ? 3.6 : 7.2), 0)
const NARROW = 253
const labels = ({ ticks }: Timeline) => ticks.map(({ label }) => label)
/** What holds for every line. */
function sound(line: Timeline) {
  for (const { bar } of line.rows) {
    expect(bar.left).toBeGreaterThanOrEqual(0)
    expect(bar.width).toBeGreaterThanOrEqual(0)
    expect(bar.left + bar.width).toBeLessThanOrEqual(100.000001)
  }
  expect(line.ticks.length).toBeLessThanOrEqual(7)
  expect(new Set(labels(line)).size).toBe(line.ticks.length)
  line.ticks.forEach(({ at }, i) => {
    expect(at).toBeLessThanOrEqual(87)
    if (i > 0) expect(at - line.ticks[i - 1]!.at).toBeGreaterThan(12.4)
  })
  // No label touches the next, nor that of the end, however narrow the window.
  const ends = line.ticks.map(({ at, label, beside }) => {
    const from = (at / 100) * NARROW - (beside ? 0 : wide(label) / 2)
    return { from, to: from + wide(label) }
  })
  if (line.to > line.from) [...ends, { from: NARROW - wide(line.end), to: NARROW }].forEach(({ from }, i) => i > 0 && expect(from - ends[i - 1]!.to).toBeGreaterThan(3))
}

test("from the first start to the last end, each swarm's own by when they began, then by number", () => {
  const agents = [agent("late", 60, 100), agent("p", 0, 80), agent("c2", 40, 60, { parent: "p" }), agent("c1", 20, 50, { parent: "p" }), agent("twin", 60, 70)]
  const line = timelineOf(agents, { now: T + 5000 })
  expect(bars(line)).toEqual(["p 0-80", "  c1 20-50", "  c2 40-60", "late 60-100", "twin 60-70"])
  expect(line).toMatchObject({ from: T, to: T + 100, live: false, breaks: [], totals: { all: 5, finished: 5 } })
})

test("while one works or waits the line goes to now, and its bar with it", () => {
  const agents = [agent("a", 0, 50), agent("w", 50), agent("q", 25, undefined, { state: "waiting" })]
  const line = timelineOf(agents, { now: T + 100 })
  expect(bars(line)).toEqual(["a 0-50", "q 25-100…", "w 50-100…"])
  expect(line).toMatchObject({ to: T + 100, live: true })
  expect(bars(timelineOf(agents.slice(0, 1), { now: T + 100 }))).toEqual(["a 0-100"])
})

test("a closed swarm covers all that is under it, however deep; open, a bar is one's own time", () => {
  const agents = [agent("p", 0, 20), agent("c", 10, 40, { parent: "p" }), agent("g", 30, undefined, { parent: "c" }), agent("z", 90, 95)]
  const at = (...shut: string[]) => timelineOf(agents, { chosen: new Map(shut.map((id) => [id, false])), now: T + 100 })
  expect(bars(at())).toEqual(["p 0-20", "  c 10-40", "    g 30-100…", "z 90-95"])
  expect(bars(at("c"))).toEqual(["p 0-20", "  +c 10-100…", "z 90-95"])
  expect(bars(at("p"))).toEqual(["+p 0-100…", "z 90-95"])
  // How long is said of what the bar covers.
  expect([at(), at("c"), at("p")].map(({ rows }) => rows.map(({ bar }) => bar.ms))).toEqual([[20, 30, 70, 5], [20, 90, 5], [100, 5]])
  // The line does not move under the user as they fold.
  expect(at("p").ticks).toEqual(at().ticks)
})

test("the line of a filter is that of the rows it leaves", () => {
  const agents = [agent("a", 0, 50), agent("p", 100, 300), agent("f", 150, 200, { parent: "p", state: "failed" }), agent("w", 200)]
  const line = timelineOf(agents, { filter: "failed", now: T + 400 })
  expect(bars(line)).toEqual(["p 0-100", "  f 25-50"])
  expect(line).toMatchObject({ from: T + 100, live: false, totals: { all: 4 } })
  expect(timelineOf(agents, { filter: "failed", past: new Set(["f"]), now: T + 400 }).rows).toEqual([])
})

test("no agent: no rows, no ticks", () => {
  expect(timelineOf([])).toMatchObject({ rows: [], ticks: [], breaks: [], from: 0, to: 0, live: false })
})

test("no time at all: one of 0 ms, and several at the same moment", () => {
  expect(bars(timelineOf([agent("a", 0, 0)]))).toEqual(["a 0-0"])
  const same = timelineOf([agent("a", 0, 0), agent("b", 0, 0), agent("new", 0)], { now: T })
  expect(bars(same)).toEqual(["a 0-0", "b 0-0", "new 0-0…"])
  expect(same.ticks).toEqual([{ at: 0, label: "0:00" }])
  expect(bars(timelineOf([agent("a", 0, 100), agent("end", 100, 100)]))).toEqual(["a 0-100", "end 100-100"])
  // Moments with nothing between them that took time: still to scale.
  expect(bars(timelineOf([agent("a", 0, 0), agent("b", 25, 25), agent("c", 100, 100)]))).toEqual(["a 0-0", "b 25-25", "c 100-100"])
})

test("clocks that disagree: an end before the start is no time, one that begins after now moves now", () => {
  const back = timelineOf([agent("a", 0, 100), agent("back", 50, 20)])
  expect(bars(back)).toEqual(["a 0-100", "back 50-50"])
  const ahead = timelineOf([agent("a", 0), agent("b", 50, 80), agent("c", 100)], { now: T + 10 })
  expect(bars(ahead)).toEqual(["a 0-100…", "b 50-80", "c 100-100…"])
  expect(ahead.to).toBe(T + 100)
  expect(ahead.rows.map(({ bar }) => bar.ms)).toEqual([100, 30, 0])
  // Over, but when is not known.
  expect(bars(timelineOf([agent("a", 0, 100), agent("lost", 50, undefined, { state: "done" })], { now: T + 900 }))).toEqual(["a 0-100", "lost 50-50"])
})

test("a gap of hours is cut to a small break, and the overlaps stay true", () => {
  const second = 3 * HOUR
  const agents = [agent("a", 0, MINUTE), agent("b", 30 * SECOND, MINUTE), agent("c", second, second + MINUTE), agent("d", second + 30 * SECOND, second + MINUTE)]
  const line = timelineOf(agents)
  expect(line.breaks).toEqual([{ at: 47.5, width: 5, ms: second - MINUTE }])
  expect(bars(line)).toEqual(["a 0-47.5", "b 23.8-47.5", "c 52.5-100", "d 76.3-100"])
  expect(labels(line)).toEqual(["0:00", "0:30", "3:00:00"])
  // Its label stands beside the gap, not over it; the end is told as the ticks are.
  expect(line.ticks.map(({ beside }) => beside)).toEqual([undefined, undefined, true])
  expect(line.end).toBe("3:01:00")
  sound(line)
})

test("work behind a cut gap has a time on the axis, or the end says that hours went by", () => {
  const of = (now: number | undefined, ...ran: [from: number, to?: number][]) => {
    const line = timelineOf(ran.map(([from, to], i) => agent(`a${i}`, from, to)), { now: T + (now ?? 0) })
    sound(line)
    return [...labels(line), line.end]
  }
  // The round 4h55m has no room before the end: when it began.
  expect(of(5 * HOUR, [0, 10 * MINUTE], [205 * MINUTE, 212 * MINUTE], [292 * MINUTE])).toEqual(["0:00", "5:00", "3h25m", "4h52m", "now"])
  // Too near the end for a label of its own.
  const late = 6 * HOUR
  expect(of(late + 2 * MINUTE, [0, HOUR], [late])).toEqual(["0:00", "10:00", "20:00", "30:00", "40:00", "now, 6h2m"])
  expect(of(undefined, [0, HOUR], [late, late + 2 * MINUTE]).at(-1)).toBe("6h2m")
  expect(of(10 * HOUR + 2 * MINUTE, [0, HOUR], [late, late + 2 * MINUTE], [10 * HOUR]).at(-1)).toBe("now, 10h2m")
})

test("how long it all took is as short as a tick would say it", () => {
  const end = (ms: number) => timelineOf([agent("a", 0, ms)]).end
  expect([end(3 * HOUR), end(87 * MINUTE), end(5 * MINUTE), end(2 * DAY)]).toEqual(["3h", "1h27m", "5:00", "2d"])
  expect(timelineOf([]).end).toBe("")
})

test("the first after a cut gap tells how long it was", () => {
  const agents = [agent("a", 0, MINUTE), agent("b", HOUR, HOUR + MINUTE), agent("twin", HOUR, HOUR + MINUTE), agent("c", 3 * HOUR)]
  expect(timelineOf(agents, { now: T + 3 * HOUR + MINUTE }).rows.map(({ gap }) => gap)).toEqual([undefined, HOUR - MINUTE, undefined, 2 * HOUR - MINUTE])
})

test("the one that took longest is told of each open swarm and of the main agent's own", () => {
  const agents = [agent("p", 0, 50), agent("c1", 0, 20, { parent: "p" }), agent("c2", 10, 40, { parent: "p" }), agent("z", 10, 90), agent("only", 10, 90, { parent: "z" }), agent("q", 20, 50), agent("d1", 20, 30, { parent: "q" }), agent("d2", 40, 50, { parent: "q" })]
  const longest = (...shut: string[]) => timelineOf(agents, { chosen: new Map(shut.map((id) => [id, false])) }).rows.filter(({ longest }) => longest).map(({ key }) => key)
  // Neither one alone nor two alike.
  expect(longest()).toEqual(["c2", "z"])
  expect(longest("p")).toEqual(["z"])
})

test("only a gap longer than a fifth of the time worked is cut, and none in which another ran", () => {
  const two = (gap: number) => [agent("a", 0, 50), agent("b", 50 + gap, 100 + gap)]
  expect(timelineOf(two(20)).breaks).toEqual([])
  expect(timelineOf(two(21)).breaks).toHaveLength(1)
  expect(timelineOf([...two(1000), agent("over", 40, 1060)]).breaks).toEqual([])
  // From the last end to now nothing is cut, as one works.
  expect(timelineOf([agent("a", 0, 5), agent("w", 5)], { now: T + HOUR }).breaks).toEqual([])
})

test("many gaps leave most of the line to the work", () => {
  const line = timelineOf(Array.from({ length: 100 }, (_, i) => agent(`a${i}`, i * HOUR, i * HOUR + SECOND)))
  expect(line.breaks).toHaveLength(99)
  expect(line.rows.reduce((sum, { bar }) => sum + bar.width, 0)).toBeGreaterThan(59)
  expect(line.rows.every(({ bar }, i) => i === 0 || bar.left > line.rows[i - 1]!.bar.left)).toBe(true)
  sound(line)
})

test("the ticks are round and their labels short", () => {
  const of = (ms: number) => labels(timelineOf([agent("a", 0)], { now: T + ms }))
  expect(of(160 * SECOND)).toEqual(["0:00", "0:30", "1:00", "1:30", "2:00"])
  expect(of(4 * SECOND)).toEqual(["0:00", "0:01", "0:02", "0:03"])
  expect(of(100 * MINUTE)).toEqual(["0:00", "15:00", "30:00", "45:00", "1h", "1h15m"])
  expect(of(3 * DAY)).toEqual(["0:00", "12h", "1d", "1d12h", "2d"])
  // Past a day the minutes are still told apart.
  expect(labels(timelineOf([agent("a", 0, HOUR), agent("b", DAY, DAY + HOUR)]))).toEqual(["0:00", "30:00", "1d", "1d30m"])
})

test("3 to 7 ticks whatever the span, none under the label of the end", () => {
  for (let ms = 4 * SECOND; ms < 400 * DAY; ms *= 1.07) {
    const line = timelineOf([agent("a", 0)], { now: T + ms })
    sound(line)
    expect(line.ticks.length).toBeGreaterThanOrEqual(3)
  }
})

test("any agents at all: every bar inside the line, and in the order of the clock", () => {
  let seed = 7
  const next = (below: number) => (seed = (seed * 48271) % 2147483647) % below
  for (let round = 0; round < 200; round++) {
    const agents = Array.from({ length: 1 + next(30) }, (_, i) => {
      const from = next(2) * next(2 * DAY) + next(5 * MINUTE)
      return agent(`${round}.${i}`, from, next(4) ? from + next(3 * MINUTE) - SECOND : undefined, i > 0 && next(2) ? { parent: `${round}.${next(i)}` } : {})
    })
    const line = timelineOf(agents, { chosen: new Map(agents.map(({ id }) => [id, true])), now: T + next(3 * DAY) })
    expect(line.rows).toHaveLength(agents.length)
    sound(line)
    const byStart = line.rows.toSorted((a, b) => a.agent.started_at - b.agent.started_at)
    byStart.forEach((row, i) => i > 0 && expect(row.bar.left).toBeGreaterThanOrEqual(byStart[i - 1]!.bar.left))
  }
})

test("200 agents are cheap to place again each second", () => {
  const agents = Array.from({ length: 200 }, (_, i) => agent(`a${i}`, i * HOUR, i % 9 ? i * HOUR + MINUTE : undefined, i % 5 ? { parent: `a${i - (i % 5)}` } : {}))
  const from = performance.now()
  for (let i = 0; i < 100; i++) timelineOf(agents, { now: T + 200 * HOUR + i * SECOND })
  const each = (performance.now() - from) / 100
  if (process.env.TELL) console.log(`${each.toFixed(2)} ms`)
  // A frame is 16 ms; loose, for a slow machine.
  expect(each).toBeLessThan(16)
})
