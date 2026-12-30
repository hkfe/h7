// The agents' sidebar and page: where each of the thread's subagents stands
// (it needs the user, works, failed, is finished), and the rows of both.
// Each is in one place. What waits or failed is listed by itself, so that no
// closed swarm hides it; what works is a tree, each under the one that
// started it; what is finished is under the swarm it was of.

import type { Agent } from "../protocol"
import { agentMark, isOver } from "./tasks"
import type { Mark } from "./threads"

/** `failed`: since the user's last message, and not stopped; older ones are finished. */
export type Place = "needs" | "working" | "failed" | "finished"

export const PLACES: readonly Place[] = ["needs", "working", "failed", "finished"]

/** What the subagents under one come to. */
export interface Under {
  all: number
  done: number
  /** Still at work. */
  works: number
  /** Waiting for the user. */
  waits: number
  tools: number
  tokens: number
}

export interface AgentRow {
  kind: "agent"
  key: string
  agent: Agent
  place: Place
  mark: Mark
  /** 0 for the main agent's own. */
  depth: number
  /** None when it started none. */
  under?: Under
  /** Whether those under it show; none when there is nothing to open. */
  open?: boolean
}

export type SwarmRow =
  | AgentRow
  /** The head of a section; only the finished ones open and close. */
  | { kind: "head"; key: string; place: Place; count: number; open?: boolean }
  /** The finished ones of a swarm that is not. */
  | { kind: "group"; key: string; of: Agent; count: number; open: boolean }

export interface Totals extends Record<Place, number> {
  all: number
  tools: number
  tokens: number
}

/** Up to so many a section shows its rows in full: the swarms open, and what each does. */
export const MANY = 8

interface Family {
  /** By their number. */
  ordered: Agent[]
  parentOf: (agent: Agent) => Agent | undefined
  under: Map<string, Under>
  placeOf: (agent: Agent) => Place
  totals: Totals
}

function familyOf(agents: readonly Agent[], past: ReadonlySet<string>): Family {
  const byId = new Map(agents.map((agent) => [agent.id, agent]))
  /** One starts before those it starts: anything else is no parent, so there is no ring. */
  const parentOf = (agent: Agent): Agent | undefined => {
    const parent = agent.parent === undefined ? undefined : byId.get(agent.parent)
    return parent && parent.n < agent.n ? parent : undefined
  }
  const ordered = [...byId.values()].sort((a, b) => a.n - b.n)
  const under = new Map<string, Under>()
  // The last first: what is under one is counted before it is.
  for (const agent of ordered.toReversed()) {
    const parent = parentOf(agent)
    if (!parent) continue
    const own = under.get(agent.id)
    const sum = under.get(parent.id) ?? { all: 0, done: 0, works: 0, waits: 0, tools: 0, tokens: 0 }
    under.set(parent.id, {
      all: sum.all + 1 + (own?.all ?? 0),
      done: sum.done + Number(agent.state === "done") + (own?.done ?? 0),
      works: sum.works + Number(agent.state === "running") + (own?.works ?? 0),
      waits: sum.waits + Number(agent.state === "waiting") + (own?.waits ?? 0),
      tools: sum.tools + agent.tools + (own?.tools ?? 0),
      tokens: sum.tokens + agent.tokens + (own?.tokens ?? 0),
    })
  }
  const placeOf = (agent: Agent): Place => {
    if (agent.state === "waiting") return "needs"
    if (agent.state === "running") return "working"
    if (agentMark(agent) === "failed" && !past.has(agent.id)) return "failed"
    // Its own work is over, that of its swarm is not.
    const own = under.get(agent.id)
    return own && own.works + own.waits > 0 ? "working" : "finished"
  }
  const totals: Totals = { needs: 0, working: 0, failed: 0, finished: 0, all: ordered.length, tools: 0, tokens: 0 }
  for (const agent of ordered) {
    totals[placeOf(agent)]++
    totals.tools += agent.tools
    totals.tokens += agent.tokens
  }
  return { ordered, parentOf, under, placeOf, totals }
}

/** How many of them are at work, those that wait for the user too. */
export function activeOf(agents: readonly Agent[]): number {
  const { needs, working } = familyOf(agents, new Set()).totals
  return needs + working
}

/** `list` by what `keyOf` gives. */
function grouped<K>(list: readonly Agent[], keyOf: (agent: Agent) => K): Map<K, Agent[]> {
  const groups = new Map<K, Agent[]>()
  for (const agent of list) {
    const key = keyOf(agent)
    const group = groups.get(key)
    if (group) group.push(agent)
    else groups.set(key, [agent])
  }
  return groups
}

/** A failure the user has seen is no alarm any more. */
const markOf = (agent: Agent, place: Place): Mark => (place === "finished" && agent.state === "failed" ? "stopped" : agentMark(agent))

/**
 * The sidebar's rows. `chosen`: what the user opened or closed, by row;
 * `shown`: the subagent whose page shows, which is never hidden; `past`:
 * those that had ended when the user last sent a message.
 */
export function swarmOf(
  agents: readonly Agent[],
  chosen: ReadonlyMap<string, boolean> = new Map(),
  shown?: string,
  past: ReadonlySet<string> = new Set(),
): { rows: SwarmRow[]; totals: Totals } {
  const { ordered, parentOf, under, placeOf, totals } = familyOf(agents, past)
  const places = grouped(ordered, placeOf)
  /** The one shown, and those it is under. */
  const held = new Set<string>()
  for (let at = ordered.find((agent) => agent.id === shown); at; at = parentOf(at)) held.add(at.id)

  const rows: SwarmRow[] = []
  const row = (agent: Agent, place: Place, depth: number, open?: boolean) => {
    const has = under.get(agent.id)
    rows.push({ kind: "agent", key: agent.id, agent, place, mark: markOf(agent, place), depth, ...(has ? { under: has } : {}), ...(open === undefined ? {} : { open }) })
  }
  /** `agent`, and under it those of its swarm that are in the same place. */
  const tree = (agent: Agent, place: Place, depth: number, children: Map<string | undefined, Agent[]>, opens: boolean) => {
    const own = children.get(agent.id)
    const open = own && ((agent.id !== shown && own.some(({ id }) => held.has(id))) || (chosen.get(agent.id) ?? opens))
    row(agent, place, depth, open)
    if (open) for (const child of own!) tree(child, place, depth + 1, children, opens)
  }

  for (const place of PLACES) {
    const members = places.get(place)
    if (!members) continue
    const key = `in:${place}`
    const open = place === "finished" ? members.some(({ id }) => id === shown) || chosen.get(key) === true : undefined
    rows.push({ kind: "head", key, place, count: members.length, ...(open === undefined ? {} : { open }) })
    if (open === false) continue
    if (place === "needs" || place === "failed") {
      for (const agent of members) row(agent, place, 0)
      continue
    }
    const inside = new Set(members.map(({ id }) => id))
    /** The one over `agent` that is in the same place, if it has one. */
    const over = (agent: Agent) => {
      const parent = parentOf(agent)
      return parent && inside.has(parent.id) ? parent.id : undefined
    }
    const children = grouped(members, over)
    const few = members.length <= MANY
    if (place === "working") {
      for (const agent of children.get(undefined) ?? []) tree(agent, place, 0, children, few)
      continue
    }
    for (const [of, group] of grouped(children.get(undefined) ?? [], parentOf)) {
      const key = `done:${of?.id}`
      const open = !of || group.some(({ id }) => held.has(id)) || (chosen.get(key) ?? few)
      if (of) rows.push({ kind: "group", key, of, count: group.length, open })
      if (open) for (const agent of group) tree(agent, place, of ? 1 : 0, children, false)
    }
  }
  return { rows, totals }
}

export type Filter = "all" | Place
export type Column = "agent" | "state" | "tools" | "tokens" | "time"
export interface Sort {
  /** `start`: when it began, which no column of the table shows. */
  by: Column | "start"
  /** The largest, or the last of the alphabet, first. */
  down: boolean
}

/** What `sort` compares of one, with those under it: its name, how it stands, or a number. */
function worth(by: Sort["by"], agent: Agent, stands: number, under: Under | undefined, now: number): string | number {
  switch (by) {
    case "agent":
      return agent.name.toLowerCase()
    case "state":
      return stands
    case "tools":
      return agent.tools + (under?.tools ?? 0)
    case "tokens":
      return agent.tokens + (under?.tokens ?? 0)
    case "time":
      return agent.ended_at === undefined && isOver(agent) ? 0 : (agent.ended_at ?? now) - (agent.started_at || now)
    case "start":
      return agent.started_at
  }
}

/**
 * The page's rows: the whole tree, or with a filter what passes it and what
 * that is under. Sorted, it stays a tree: those of one swarm among
 * themselves; without a sort what needs the user comes first, then what works.
 */
export function tableOf(
  agents: readonly Agent[],
  { filter = "all", sort = { by: "state", down: false }, chosen = new Map(), past = new Set(), now = Date.now() }: { filter?: Filter; sort?: Sort; chosen?: ReadonlyMap<string, boolean>; past?: ReadonlySet<string>; now?: number } = {},
): { rows: AgentRow[]; totals: Totals } {
  const { ordered, parentOf, under, placeOf, totals } = familyOf(agents, past)
  const kept = new Set<string>()
  for (const agent of ordered) {
    if (filter !== "all" && placeOf(agent) !== filter) continue
    for (let at: Agent | undefined = agent; at && !kept.has(at.id); at = parentOf(at)) kept.add(at.id)
  }
  /** The first of `PLACES` that one, or any under it, is in. */
  const stands = new Map<string, number>()
  for (const agent of ordered.toReversed()) {
    const at = Math.min(stands.get(agent.id) ?? PLACES.length, PLACES.indexOf(placeOf(agent)))
    stands.set(agent.id, at)
    const parent = parentOf(agent)
    if (parent) stands.set(parent.id, Math.min(stands.get(parent.id) ?? PLACES.length, at))
  }
  const worths = new Map(ordered.map((agent) => [agent.id, worth(sort.by, agent, stands.get(agent.id)!, under.get(agent.id), now)]))
  const sign = sort.down ? -1 : 1
  const compare = (a: Agent, b: Agent) => {
    const [x, y] = [worths.get(a.id)!, worths.get(b.id)!]
    return x === y ? a.n - b.n : x < y ? -sign : sign
  }
  const children = grouped(ordered.filter(({ id }) => kept.has(id)).sort(compare), (agent) => parentOf(agent)?.id)
  const rows: AgentRow[] = []
  const add = (agent: Agent, depth: number) => {
    const has = under.get(agent.id)
    const place = placeOf(agent)
    const own = children.get(agent.id)
    // A swarm that is all over stays closed among many, unless the filter asks for what is in it.
    const over = PLACES[stands.get(agent.id)!] === "finished"
    const open = own && (chosen.get(agent.id) ?? (filter !== "all" || !over || ordered.length <= MANY))
    rows.push({ kind: "agent", key: agent.id, agent, place, mark: markOf(agent, place), depth, ...(has ? { under: has } : {}), ...(open === undefined ? {} : { open }) })
    if (open) for (const child of own!) add(child, depth + 1)
  }
  for (const agent of children.get(undefined) ?? []) add(agent, 0)
  return { rows, totals }
}
