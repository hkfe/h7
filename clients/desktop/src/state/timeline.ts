// The agents' timeline: the rows of their table with when each ran, on a
// line that is a part of the day: the last 15 minutes to 24 hours, or as much
// before. It is to scale, and only those that ran in it have a row.

import type { Agent } from "../model"
import { type AgentRow, type Filter, tableOf, type Totals } from "./swarm"

/** In percent of the line, 0 to 100, always inside it; one that took no time has no width. */
export interface Bar {
  left: number
  width: number
  /** At work or waiting: it goes to now. */
  running: boolean
  /** The time it stands for, also what the line leaves out: of a closed swarm the whole swarm's. */
  ms: number
  /** When that was. */
  from: number
  to: number
  /** It is over, and nobody says since when: `to` is `from`. */
  endless?: true
}

export interface TimeRow extends AgentRow {
  bar: Bar
  /** It ran in what the line shows; else one under it did. */
  inside: boolean
  /** It took longer than the others of its swarm. */
  longest: boolean
}

export interface Tick {
  /** In percent. */
  at: number
  /** The time of day, `14:30`; the date where a day begins. */
  label: string
  /** A narrow window leaves it out. */
  minor: boolean
}

const MINUTE = 60_000
const HOUR = 60 * MINUTE

/** How much of the day the line shows, and the minutes between two ticks. */
export const RANGES = [
  { name: "15m", ms: 15 * MINUTE, step: 3 },
  { name: "1h", ms: HOUR, step: 10 },
  { name: "6h", ms: 6 * HOUR, step: 60 },
  { name: "24h", ms: 24 * HOUR, step: 240 },
] as const
export type Range = (typeof RANGES)[number]["name"]

export interface Timeline {
  rows: TimeRow[]
  totals: Totals
  range: Range
  ticks: Tick[]
  /** What the line shows; both 0 without agents. */
  from: number
  to: number
  /** `to` is now, and one is at work or waits. */
  live: boolean
  /** How many agents ran only before `from`, or only after `to`. */
  earlier: number
  later: number
  /** Where the line would end a step before this one, or after: where agents ran. */
  back: number
  next: number
  /** The first and the last end the line can have. */
  first: number
  last: number
}

/** When one ran, or a swarm. */
interface Ran {
  from: number
  to: number
  running: boolean
}

const working = (agent: Agent) => agent.state === "running" || agent.state === "waiting"

/** To the thousandth: a bar that did not move is not written again. */
const percent = (n: number) => Math.round(Math.min(100, Math.max(0, n)) * 1000) / 1000

const TIME = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" })
const DAY = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" })

/** The time of day as the user's system writes it: `14:30`, or `2:30pm`. */
export const timeOf = (at: number) => TIME.format(at).replace(/[\s\u202f]+([AP]M)$/i, (_, half: string) => half.toLowerCase())
/** The day, or both days: `26 Dec`, `25 – 26 Dec`. Over New Year a range would name both years, for which there is no room and no need. */
export const daysOf = (from: number, to: number) =>
  new Date(from).getFullYear() === new Date(to).getFullYear() ? DAY.formatRange(from, to) : `${DAY.format(from)} – ${DAY.format(to)}`

/** Round times of the user's clock, also on a day that has 23 or 25 hours. */
function ticksOf(from: number, to: number, step: number): Tick[] {
  const ticks: Tick[] = []
  const day = new Date(from)
  const midnight = (n: number) => new Date(day.getFullYear(), day.getMonth(), day.getDate() + n)
  for (let n = 0; midnight(n).getTime() <= to; n++) {
    const start = midnight(n)
    for (let minute = 0, i = 0; minute < 24 * 60; minute += step, i++) {
      const at = new Date(start.getFullYear(), start.getMonth(), start.getDate(), 0, minute).getTime()
      if (at < from || at > to || (ticks.length > 0 && percent(((at - from) / (to - from)) * 100) <= ticks.at(-1)!.at)) continue
      ticks.push({ at: percent(((at - from) / (to - from)) * 100), label: minute === 0 ? DAY.format(at) : timeOf(at), minor: i % 2 === 1 })
    }
  }
  return ticks
}

/** Of each open swarm, and of those of the main agent, the one that took longest, where one did. */
function longestOf(rows: readonly { depth: number; key: string; bar: Bar }[]): Set<string> {
  const longest = new Set<string>()
  /** By depth, since the last row above it: the longest so far, and whether another took as long. */
  const best: { key: string; ms: number; alone: boolean; of: number }[] = []
  const close = (depth: number) => {
    for (const one of best.splice(depth)) if (one?.alone && one.of > 1) longest.add(one.key)
  }
  for (const { depth, key, bar } of rows) {
    close(depth + 1)
    const last = best[depth]
    const of = (last?.of ?? 0) + 1
    if (!last || bar.ms > last.ms) best[depth] = { key, ms: bar.ms, alone: true, of }
    else best[depth] = { ...last, alone: last.alone && bar.ms < last.ms, of }
  }
  close(0)
  return longest
}

/** The rows as the table has them, but by when they began. Without `range` the shortest that has them all; without `end` it goes to the last that is known. */
export function timelineOf(
  all: readonly Agent[],
  { filter = "all", chosen, past, now = Date.now(), range, end }: { filter?: Filter; chosen?: ReadonlyMap<string, boolean>; past?: ReadonlySet<string>; now?: number; range?: Range; end?: number } = {},
): Timeline {
  // One that waits for its turn to start has no place on it.
  const agents = all.filter((agent) => agent.started_at > 0)
  const table = (chosen?: ReadonlyMap<string, boolean>) => tableOf(agents, { filter, sort: { by: "start", down: false }, chosen, past, now })
  const { rows } = table(chosen)
  const { totals } = tableOf(all, { past, now })
  /** With every swarm open: a closed one covers what it hides. */
  const every = table(new Map(agents.map(({ id }) => [id, true]))).rows
  const works = agents.some(working)
  // An end that is not known, or before the start, is no time at all.
  const endOf = (agent: Agent) => Math.max(agent.started_at, agent.ended_at ?? agent.started_at)
  // The line is the same for every filter. What began or ended after now says that this clock is behind.
  const last = agents.reduce((last, agent) => Math.max(last, endOf(agent)), works ? now : -Infinity)
  const start = agents.reduce((first, agent) => Math.min(first, agent.started_at), Infinity)
  const { name, ms, step } = (range ? RANGES.find((one) => one.name === range) : RANGES.find((one) => one.ms >= last - start)) ?? RANGES.at(-1)!
  const first = Math.min(start + ms, last)
  const to = Math.min(Math.max(end ?? last, first), last)
  const from = to - ms
  if (agents.length === 0) return { rows: [], totals, range: name, ticks: [], from: 0, to: 0, live: false, earlier: 0, later: 0, back: 0, next: 0, first: 0, last: 0 }

  const own = new Map<string, Ran>()
  const whole = new Map<string, Ran>()
  /** What each depth has come to since the last row above it. */
  const under: (Ran | undefined)[] = []
  // From the last: those under one are counted before it is.
  for (const { agent, depth } of every.toReversed()) {
    const ran: Ran = { from: agent.started_at, to: working(agent) ? last : endOf(agent), running: working(agent) }
    own.set(agent.id, ran)
    const sum = join(ran, under[depth + 1])
    under[depth + 1] = undefined
    whole.set(agent.id, sum)
    under[depth] = join(sum, under[depth])
  }

  const meets = (ran: Ran, from: number, to: number) => ran.from <= to && ran.to >= from
  /** Those that ran in it, and all over them. */
  const shown = new Set<string>()
  const over: string[] = []
  for (const { agent, depth } of every) {
    over.length = depth
    over.push(agent.id)
    if (meets(own.get(agent.id)!, from, to)) for (const id of over) shown.add(id)
  }
  const at = (time: number) => percent(((time - from) / ms) * 100)
  const barred = rows
    .filter((row) => shown.has(row.key))
    .map((row) => {
      const ran = (row.open === false ? whole : own).get(row.key)!
      const left = at(ran.from)
      return { ...row, inside: meets(ran, from, to), bar: { left, width: percent(at(ran.to) - left), running: ran.running, ms: ran.to - ran.from, from: ran.from, to: ran.to, ...(row.agent.ended_at === undefined && !ran.running && ran.to === ran.from ? { endless: true as const } : {}) } }
    })
  const longest = longestOf(barred)
  const runs = [...own.values()]
  const before = runs.filter((ran) => ran.to < from)
  const after = runs.filter((ran) => ran.from > to)
  const within = (end: number) => Math.min(Math.max(end, first), last)
  return {
    rows: barred.map((row) => ({ ...row, longest: longest.has(row.key) })),
    totals,
    range: name,
    ticks: ticksOf(from, to, step),
    from,
    to,
    live: works && to === last,
    earlier: before.length,
    later: after.length,
    // Hours in which none ran are passed over.
    back: within(runs.some((ran) => meets(ran, from - ms, from - 1)) || before.length === 0 ? from : Math.max(...before.map((ran) => ran.to))),
    next: within(runs.some((ran) => meets(ran, to + 1, to + ms)) || after.length === 0 ? to + ms : Math.min(...after.map((ran) => ran.from)) + ms),
    first,
    last,
  }
}

const join = (a: Ran, b: Ran | undefined): Ran => (b ? { from: Math.min(a.from, b.from), to: Math.max(a.to, b.to), running: a.running || b.running } : a)
