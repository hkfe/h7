// The agents' timeline: the rows of their table with when each ran, as
// percents of a line that goes from the first start to the last end, or to
// now while one is at work. Long gaps in which none ran are cut out of it.

import type { Agent } from "../protocol"
import { span } from "../ui/agent_words"
import { type AgentRow, type Filter, tableOf, type Totals } from "./swarm"

/** In percent of the line, 0 to 100, always inside it; one that took no time has no width. */
export interface Bar {
  left: number
  width: number
  /** At work or waiting: it goes to now. */
  running: boolean
  /** The time it stands for, cut gaps too: of a closed swarm the whole swarm's. */
  ms: number
}

export interface TimeRow extends AgentRow {
  bar: Bar
  /** It took longer than the others of its swarm. */
  longest: boolean
  /** The first after a cut gap: how long that was. */
  gap?: number
}

export interface Tick {
  /** In percent. */
  at: number
  /** How long after the first start, `0:30`. */
  label: string
  /** Right behind a cut gap: the label begins at `at`, not to stand over the gap. */
  beside?: true
}

/** Where a gap was cut out: from `at`, `width` wide, both in percent; it took `ms`. */
export interface Break {
  at: number
  width: number
  ms: number
}

export interface Timeline {
  rows: TimeRow[]
  totals: Totals
  ticks: Tick[]
  breaks: Break[]
  /** What stands at the end of the line: `now`, or how long it all took; empty without rows. */
  end: string
  /** When the line begins and ends; both 0 without rows. */
  from: number
  to: number
  /** One is at work or waits: `to` is now. */
  live: boolean
}

/** When one ran, or a swarm. */
interface Ran {
  from: number
  to: number
  running: boolean
}

/** A part of the line that is drawn to scale. */
interface Stretch {
  from: number
  to: number
  /** Where it begins, in percent. */
  left: number
}

const MINUTE = 60_000
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR
const STEPS = [
  ...[1, 2, 5, 10, 15, 30].map((n) => n * 1000),
  ...[1, 2, 5, 10, 15, 30].map((n) => n * MINUTE),
  ...[1, 2, 3, 6, 12].map((n) => n * HOUR),
  ...[1, 2, 3, 7].map((n) => n * DAY),
]
/** The least between two ticks, in percent: no more than 7 of them. */
const APART = 12.5
/** The narrowest the line gets, in pixels: beside the threads in a window of 760. In a wider one the labels have more room. */
const NARROWEST = 253
/** The least between two labels there. */
const SPACE = 4
/** A cut gap is so wide, in percent, and all of them together no more than `BREAKS`. */
const BREAK = 5
const BREAKS = 40

const working = (agent: Agent) => agent.state === "running" || agent.state === "waiting"

/** To the thousandth: a bar that did not move is not written again. */
const percent = (n: number) => Math.round(Math.min(100, Math.max(0, n)) * 1000) / 1000

/** The gaps longer than a fifth of the time worked are cut; what is between them is to scale. */
function lineOf(ran: readonly Ran[]): { stretches: Stretch[]; breaks: Break[]; scale: number } {
  const busy: Stretch[] = []
  for (const { from, to } of ran.toSorted((a, b) => a.from - b.from)) {
    const last = busy.at(-1)
    if (last && from <= last.to) last.to = Math.max(last.to, to)
    else busy.push({ from, to, left: 0 })
  }
  const worked = busy.reduce((sum, { from, to }) => sum + to - from, 0)
  const stretches: Stretch[] = []
  for (const one of busy) {
    const last = stretches.at(-1)
    // Where none took any time there is nothing to make room for.
    if (last && (worked === 0 || one.from - last.to <= worked / 5)) last.to = one.to
    else stretches.push(one)
  }
  const cuts = stretches.length - 1
  const width = cuts > 0 ? Math.min(BREAK, BREAKS / cuts) : 0
  const drawn = stretches.reduce((sum, { from, to }) => sum + to - from, 0)
  const scale = drawn > 0 ? (100 - cuts * width) / drawn : 0
  const breaks: Break[] = []
  stretches.forEach((stretch, i) => {
    const before = stretches[i - 1]
    if (!before) return
    const at = before.left + (before.to - before.from) * scale
    stretch.left = at + width
    breaks.push({ at: percent(at), width: percent(width), ms: stretch.from - before.to })
  })
  return { stretches, breaks, scale }
}

/** `0:30`, `1h`, `1h15m`, `2d`; steps of seconds hours after the start, behind a cut gap, are `3:00:30`. */
function labelOf(ms: number, step: number): string {
  if (ms < HOUR) return span(ms)
  if (step < MINUTE) return `${Math.floor(ms / HOUR)}:${span(ms % HOUR).padStart(5, "0")}`
  // Over a day `span` leaves the minutes out.
  const minutes = ms >= DAY ? Math.floor((ms % HOUR) / MINUTE) : 0
  return span(ms).replace(/ 0[hm]$/, "").replace(" ", "") + (minutes ? `${minutes}m` : "")
}

/** What pixels are of the narrowest line, in percent. */
const ofNarrowest = (pixels: number) => (pixels / NARROWEST) * 100

/** How wide a label is in the narrowest line, in percent: its figures are all of one width. */
const widthOf = (label: string) => ofNarrowest([...label].reduce((sum, letter) => sum + (letter === "m" || letter === "w" ? 10.6 : /[:, ]/.test(letter) ? 3.6 : 7.2), 0))

/** Whether two labels, `a` before `b`, are clear of each other. */
function clear(a: Tick, b: Tick): boolean {
  const end = a.at + widthOf(a.label) / (a.beside ? 1 : 2)
  const start = b.at - (b.beside ? 0 : widthOf(b.label) / 2)
  return b.at - a.at >= APART - 0.001 && start - end >= ofNarrowest(SPACE)
}

/** How far a label may go beside that of the end, in percent. */
const roomBy = (end: string) => 100 - Math.max(widthOf(end), widthOf("now")) - ofNarrowest(SPACE)

/** Round times after the first start, as many as there is room for, and what stands at the end. */
function axisOf(stretches: readonly Stretch[], scale: number, live: boolean): { ticks: Tick[]; end: string } {
  const start = stretches[0]?.from
  if (start === undefined) return { ticks: [], end: "" }
  const total = stretches.at(-1)!.to - start
  if (scale === 0) return { ticks: [{ at: 0, label: labelOf(0, MINUTE) }], end: live ? "now" : labelOf(total, MINUTE) }
  /** Those of one stretch. */
  const round = ({ from, to, left }: Stretch, step: number): Tick[] => {
    const ticks: Tick[] = []
    for (let ms = Math.ceil((from - start) / step) * step; start + ms <= to; ms += step) ticks.push({ at: left + (start + ms - from) * scale, label: labelOf(ms, step) })
    return ticks
  }
  const week = 7 * DAY
  const steps = [...STEPS.filter((step) => step * scale >= APART), week * Math.ceil(APART / scale / week)]
  // One at which every other tick would have to go leaves uneven steps.
  const even = (one: Stretch, step: number) => round(one, step).every((tick, i, all) => i === 0 || tick.at + widthOf(tick.label) / 2 > roomBy("now") || clear(all[i - 1]!, tick))
  const step = steps.find((step) => stretches.every((one) => even(one, step))) ?? steps.at(-1)!

  const upTo = (end: string): Tick[] => {
    const room = roomBy(end)
    const ticks: Tick[] = []
    /** How many the stretch before has. */
    let before = 0
    stretches.forEach((stretch, i) => {
      const { from, left } = stretch
      let own = 0
      const put = (tick: Tick) => {
        const width = widthOf(tick.label)
        const beside = i > 0 && tick.at - left < width / 2
        const one: Tick = { at: percent(tick.at), label: tick.label, ...(beside ? { beside } : {}) }
        if (one.at + (beside ? width : width / 2) > room) return
        const fits = (last: Tick | undefined) => !last || clear(last, one)
        // Behind a cut gap the time is another: that says more than one more tick before it.
        if (own === 0 && before > 1 && !fits(ticks.at(-1)) && fits(ticks.at(-2))) ticks.pop()
        if (!fits(ticks.at(-1))) return
        ticks.push(one)
        own++
      }
      round(stretch, step).forEach(put)
      // No round time in it, or no room at it: when it began.
      if (own === 0 && i > 0) put({ at: left, label: labelOf(from - start, step) })
      before = own
    })
    return ticks
  }
  const long = labelOf(total, step)
  const end = live ? "now" : long
  const ticks = upTo(end)
  // Where nothing behind the last gap has a time, the end says that hours went by.
  if (!live || stretches.length === 1 || ticks.at(-1)!.at >= stretches.at(-1)!.left - 0.001) return { ticks, end }
  return { ticks: upTo(`now, ${long}`), end: `now, ${long}` }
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

/** The rows as the table has them, but by when they began. The line stays the same as swarms open and close. */
export function timelineOf(
  agents: readonly Agent[],
  { filter = "all", chosen, past, now = Date.now() }: { filter?: Filter; chosen?: ReadonlyMap<string, boolean>; past?: ReadonlySet<string>; now?: number } = {},
): Timeline {
  const table = (chosen?: ReadonlyMap<string, boolean>) => tableOf(agents, { filter, sort: { by: "start", down: false }, chosen, past, now })
  const { rows, totals } = table(chosen)
  /** With every swarm open: a closed one covers what it hides. */
  const all = table(new Map(agents.map(({ id }) => [id, true]))).rows
  const live = all.some(({ agent }) => working(agent))
  // An end that is not known, or before the start, is no time at all.
  const endOf = (agent: Agent) => Math.max(agent.started_at, agent.ended_at ?? agent.started_at)
  let to = live ? now : -Infinity
  // What began or ended after now says that this clock is behind.
  for (const { agent } of all) to = Math.max(to, endOf(agent))

  const own = new Map<string, Ran>()
  const whole = new Map<string, Ran>()
  /** What each depth has come to since the last row above it. */
  const under: (Ran | undefined)[] = []
  // From the last: those under one are counted before it is.
  for (const { agent, depth } of all.toReversed()) {
    const ran: Ran = { from: agent.started_at, to: working(agent) ? to : endOf(agent), running: working(agent) }
    own.set(agent.id, ran)
    const sum = join(ran, under[depth + 1])
    under[depth + 1] = undefined
    whole.set(agent.id, sum)
    under[depth] = join(sum, under[depth])
  }

  const { stretches, breaks, scale } = lineOf([...own.values()])
  const at = (time: number) => {
    const { from, left } = stretches.findLast(({ from }) => from <= time)!
    return percent(left + (time - from) * scale)
  }
  const barOf = (row: AgentRow): Bar => {
    const ran = (row.open === false ? whole : own).get(row.key)!
    const left = at(ran.from)
    return { left, width: percent(at(ran.to) - left), running: ran.running, ms: ran.to - ran.from }
  }
  const barred = rows.map((row) => ({ ...row, bar: barOf(row) }))
  const longest = longestOf(barred)
  /** By when the work after them began; each is told once. */
  const gaps = new Map(breaks.map(({ ms }, i) => [stretches[i + 1]!.from, ms]))
  const gapOf = ({ agent }: AgentRow) => {
    const gap = gaps.get(agent.started_at)
    gaps.delete(agent.started_at)
    return gap === undefined ? {} : { gap }
  }
  return {
    rows: barred.map((row) => ({ ...row, longest: longest.has(row.key), ...gapOf(row) })),
    totals,
    ...axisOf(stretches, scale, live),
    breaks,
    from: stretches[0]?.from ?? 0,
    to: stretches.at(-1)?.to ?? 0,
    live,
  }
}

const join = (a: Ran, b: Ran | undefined): Ran => (b ? { from: Math.min(a.from, b.from), to: Math.max(a.to, b.to), running: a.running || b.running } : a)
