// The rows of the agents' sidebar: the thread's subagents as a tree, each
// under the one that started it, however deep a swarm in a swarm goes.
// Those that finished fold into one line once they are many, so that what
// still works or waits stays in sight; one that failed or was stopped stays
// too, until the user sends the next message.

import type { Agent } from "../protocol"
import { agentMark, endsOf, wasStopped } from "./tasks"
import type { Mark } from "./threads"

/** What the subagents under one come to. */
export interface Under {
  all: number
  /** Still working or waiting. */
  left: number
  /** Waiting for the user. */
  waits: number
  failed: number
  stopped: number
}

export type SwarmRow =
  | {
      kind: "agent"
      key: string
      agent: Agent
      mark: Mark
      /** 0 for the main agent's own. */
      depth: number
      /** None when it started none. */
      under?: Under
      /** Those under it show. */
      open: boolean
    }
  /** The finished ones of one level: `12 done, 3 failed`. */
  | { kind: "done"; key: string; depth: number; done: number; failed: number; stopped: number; open: boolean }

export interface Swarm {
  rows: SwarmRow[]
  working: number
  waiting: number
  failed: number
  stopped: number
  done: number
}

/** Up to so many finished ones of one level each have their row. */
const FOLDS = 5

/**
 * `chosen`: what the user opened or closed, by row; `shown`: the subagent
 * whose page shows, which is never hidden; `past`: those that had ended
 * when the user last sent a message.
 */
export function swarmOf(agents: readonly Agent[], chosen: ReadonlyMap<string, boolean> = new Map(), shown?: string, past: ReadonlySet<string> = new Set()): Swarm {
  const byId = new Map(agents.map((agent) => [agent.id, agent]))
  /** One starts before those it starts: anything else is no parent, so there is no ring. */
  const parentOf = (agent: Agent): Agent | undefined => {
    const parent = agent.parent === undefined ? undefined : byId.get(agent.parent)
    return parent && parent.n < agent.n ? parent : undefined
  }
  const ordered = [...byId.values()].sort((a, b) => a.n - b.n)
  const children = new Map<string | undefined, Agent[]>()
  for (const agent of ordered) {
    const parent = parentOf(agent)?.id
    const list = children.get(parent)
    if (list) list.push(agent)
    else children.set(parent, [agent])
  }
  const active = (agent: Agent) => agent.state === "running" || agent.state === "waiting"
  const under = new Map<string, Under>()
  /** Failed or stopped since the user's last message, or over one that is. */
  const fresh = new Set<string>()
  // The last first: what is under one is counted before it is.
  for (const agent of ordered.toReversed()) {
    const parent = parentOf(agent)
    if (agent.state === "failed" && !past.has(agent.id)) fresh.add(agent.id)
    if (!parent) continue
    if (fresh.has(agent.id)) fresh.add(parent.id)
    const own = under.get(agent.id)
    const sum = under.get(parent.id) ?? { all: 0, left: 0, waits: 0, failed: 0, stopped: 0 }
    under.set(parent.id, {
      all: sum.all + 1 + (own?.all ?? 0),
      left: sum.left + Number(active(agent)) + (own?.left ?? 0),
      waits: sum.waits + Number(agent.state === "waiting") + (own?.waits ?? 0),
      failed: sum.failed + Number(agent.state === "failed" && !wasStopped(agent)) + (own?.failed ?? 0),
      stopped: sum.stopped + Number(wasStopped(agent)) + (own?.stopped ?? 0),
    })
  }
  /** The one shown, and those it is under. */
  const held = new Set<string>()
  for (let at = shown === undefined ? undefined : byId.get(shown); at; at = parentOf(at)) held.add(at.id)

  const rows: SwarmRow[] = []
  const add = (agent: Agent, depth: number) => {
    const has = under.get(agent.id)
    const holds = shown !== agent.id && held.has(agent.id)
    const open = has !== undefined && (holds || (chosen.get(agent.id) ?? (active(agent) || has.left > 0)))
    // What waits for the user is said also by the closed row over it.
    const mark = !open && has && has.waits > 0 ? "needs" : agentMark(agent)
    rows.push({ kind: "agent", key: agent.id, agent, mark, depth, ...(has ? { under: has } : {}), open })
    if (open) level(agent.id, depth + 1)
  }
  const level = (parent: string | undefined, depth: number) => {
    const all = children.get(parent) ?? []
    const over = all.filter((agent) => !active(agent) && (under.get(agent.id)?.left ?? 0) === 0 && !fresh.has(agent.id))
    const folded = new Set(over.length > FOLDS ? over : [])
    for (const agent of all) if (!folded.has(agent)) add(agent, depth)
    if (folded.size === 0) return
    const key = `done:${parent ?? ""}`
    const open = over.some((agent) => held.has(agent.id)) || chosen.get(key) === true
    rows.push({ kind: "done", key, depth, ...endsOf(over), open })
    if (open) for (const agent of over) add(agent, depth)
  }
  level(undefined, 0)

  const count = (state: Agent["state"]) => ordered.filter((agent) => agent.state === state).length
  return { rows, working: count("running"), waiting: count("waiting"), ...endsOf(ordered) }
}
