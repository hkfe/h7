// A thread's agents as a tree (contract spec 6.4): each Agent node under the
// thread as one row, its own agents below it. The server writes the state,
// the end, the end time and the place in start order (spec 6.1); a client
// stamps and counts nothing itself.
//
// An older server leaves those props unset: state comes from the old status
// string through the generated decoder, `ended` reads as false, and agents
// with no ordinal are numbered by start time under their parent.

import { Address } from "../address.js"
import { type AgentKindName, decodeAgentKind } from "../gen/thread.js"
import { type AgentStateName, decodeAgentState } from "../gen/tree.js"
import type { TreeSub } from "../client/streams.js"
import { Warnings } from "../client/warnings.js"
import type { ReplicaNode } from "../replica/replica.js"
import type { Prop } from "../replica/value.js"
import { Signal } from "../signal.js"
import { count, enumRaw, type TreeSource } from "./threads.js"

export interface AgentRow {
  readonly address: string
  /** 1, 2, 3 in start order under its parent. */
  readonly ordinal: number
  readonly name: string
  /** What started it; unset shows nothing. */
  readonly kind?: AgentKindName | "unknown"
  readonly state: AgentStateName | "unknown"
  /** Done, failed, stopped, refused or dropped. */
  readonly ended: boolean
  /** What it is doing now, in a few words; unset until it reported something. */
  readonly action?: string
  /** How many tools it called. */
  readonly tools: number
  readonly tokens: number
  readonly model: string
  /** Unix ms; unset from an older server. */
  readonly startedMs?: number
  /** Unix ms, from its end entry; unset while it runs. */
  readonly endedMs?: number
  /** Its last summary line. */
  readonly result?: string
  /** Its own agents, in order. */
  readonly agents: readonly AgentRow[]
}

const str = (p: Prop | undefined): string => (typeof p === "string" ? p : "")
const opt = (p: Prop | undefined): string | undefined => (typeof p === "string" && p !== "" ? p : undefined)

/** Old status strings with no AgentState: unknown, with no warning (an older server ends a turn with idle). */
const GONE_STATES: ReadonlySet<string> = new Set(["idle"])

/** The agents pattern of one thread: every node below its agents. */
export const agentsPattern = (thread: string): string => `${thread}/agent/**`

/**
 * One thread's agents. `tree()` is the thread's own agents in order, each
 * with its agents below; `onChange` fires after each batch that changed one.
 */
export class AgentsModel {
  readonly onChange = new Signal<void>()
  readonly warnings: Warnings
  private readonly sub: TreeSub
  private readonly stop: () => void

  constructor(
    source: TreeSource,
    readonly thread: string,
  ) {
    this.warnings = new Warnings(source.warnings)
    this.sub = source.tree(agentsPattern(thread))
    this.stop = this.sub.replica.changed.connect(() => this.onChange.fire())
  }

  get ready(): Promise<void> {
    return this.sub.ready
  }

  tree(): AgentRow[] {
    const nodes = this.sub.replica.ofType("Agent")
    const under = new Map<string, ReplicaNode[]>()
    for (const n of nodes) {
      const parent = this.parentOf(n.address)
      const list = under.get(parent) ?? []
      list.push(n)
      under.set(parent, list)
    }
    const build = (parent: string): AgentRow[] => this.rows(under.get(parent) ?? [], build)
    return build(this.thread)
  }

  /** The agent at `address`, with its agents; undefined when not held. */
  get(address: string): AgentRow | undefined {
    const find = (rows: readonly AgentRow[]): AgentRow | undefined => {
      for (const r of rows) {
        if (r.address === address) return r
        const hit = find(r.agents)
        if (hit) return hit
      }
      return undefined
    }
    return find(this.tree())
  }

  close(): void {
    this.stop()
    this.sub.close()
  }

  /** The closest Agent above `address`, else the thread (a workflow in between is skipped). */
  private parentOf(address: string): string {
    for (let a = Address.tryParse(address)?.parent(); a; a = a.parent()) {
      if (a.kind === "agent") return a.toString()
      if (a.kind === "thread") return a.toString()
    }
    return this.thread
  }

  /** Siblings as rows, by ordinal; those with none after, by start time. */
  private rows(siblings: readonly ReplicaNode[], build: (parent: string) => AgentRow[]): AgentRow[] {
    const started = (n: ReplicaNode) => count(n.props.get("started_ms")) ?? Number.MAX_SAFE_INTEGER
    const byStart = [...siblings].sort((a, b) => started(a) - started(b) || (a.address < b.address ? -1 : a.address > b.address ? 1 : 0))
    const place = new Map(byStart.map((n, i) => [n.address, i + 1]))
    const rows = siblings.map((n) => this.row(n, count(n.props.get("ordinal")) ?? place.get(n.address) ?? 0, build))
    return rows.sort((a, b) => a.ordinal - b.ordinal || (a.address < b.address ? -1 : 1))
  }

  private row(n: ReplicaNode, ordinal: number, build: (parent: string) => AgentRow[]): AgentRow {
    const p = n.props
    const at = n.address
    const kind = p.get("kind")
    const status = p.get("status")
    const action = opt(p.get("action"))
    const startedMs = count(p.get("started_ms"))
    const endedMs = count(p.get("ended_ms"))
    const result = opt(p.get("result"))
    return {
      address: at,
      ordinal,
      name: str(p.get("name")) || "agent",
      ...(typeof kind === "number" ? { kind: decodeAgentKind(kind, this.warnings, at) } : {}),
      state: decodeAgentState(enumRaw(p.get("state"), typeof status === "string" && GONE_STATES.has(status) ? undefined : status), this.warnings, at),
      ended: p.get("ended") === true,
      ...(action === undefined ? {} : { action }),
      tools: count(p.get("tools")) ?? 0,
      tokens: count(p.get("tokens")) ?? 0,
      model: str(p.get("model")),
      ...(startedMs === undefined ? {} : { startedMs }),
      ...(endedMs === undefined ? {} : { endedMs }),
      ...(result === undefined ? {} : { result }),
      agents: build(at),
    }
  }
}
