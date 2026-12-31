// The threads list (contract spec 6.4): every thread as one row a client
// draws, from the Thread nodes and each thread's selection. It reads only
// `thread/*` and `thread/*/selection/*`, never the whole tree.
//
// The server writes the typed props (spec 6.1). An older server leaves them
// unset, and they read as the spec says: an enum from the old string prop
// through the generated decoder (unknown if that fails), a bool as false.
//
// Each row has the route the thread runs on and the one waiting, if any
// (routes spec 11). An older server writes no `route`: it reads from the
// `backend` and `model` props, which keep their meaning.

import type { Replica, ReplicaNode } from "../replica/replica.js"
import type { Prop } from "../replica/value.js"
import { decodeTurnStatus, type TurnStatusName } from "../gen/thread.js"
import { decodeThreadState, decodeTier, type ThreadStateName, type TierName } from "../gen/tree.js"
import type { Catalog } from "../client/catalog.js"
import type { TreeSub } from "../client/streams.js"
import { Warnings } from "../client/warnings.js"
import { Signal } from "../signal.js"
import { queueOf, type QueuedRow } from "./queue.js"
import { type RouteCatalog, type RouteRef, routeFromProp, routeLabel } from "./routes.js"

/** The tree patterns ThreadsModel follows. */
export const THREAD_PATTERNS: readonly string[] = ["thread/*", "thread/*/selection/*"]

/** What the models need of the client (H7Client is one). */
export interface TreeSource {
  tree(pattern: string): TreeSub
  /** The client's one warnings sink (H7Client.warnings): a model passes its warnings on to it. */
  readonly warnings?: Warnings
}

/** What a thread has used. Each is unset until a turn reported it. */
export interface ThreadUsage {
  readonly tokens: number
  readonly contextTokens?: number
  readonly contextWindow?: number
  /** In dollars. */
  readonly costUsd?: number
}

/** The thread's pick of provider, model and options (catalog.Selection). */
export interface ThreadSelection {
  readonly provider: string
  readonly model: string
  /** Option id to value, such as effort and mode. */
  readonly options: Readonly<Record<string, string>>
}

export interface ThreadRow {
  readonly address: string
  readonly title: string
  readonly state: ThreadStateName | "unknown"
  readonly heat: TierName | "unknown"
  /** A turn runs, or waits on a tool or a person. */
  readonly busy: boolean
  /** An open prompt or approval waits on a person. */
  readonly needsYou: boolean
  /** How the last turn ended; unset before the first ended. */
  readonly endedReason?: TurnStatusName | "unknown"
  /** Its folder; empty when the node names none. */
  readonly cwd: string
  readonly pinned: boolean
  /** Last activity, Unix ms; 0 when unset. */
  readonly updatedMs: number
  readonly backend: string
  /** Read-only mirrors of the selection; change them with catalog.select. */
  readonly model?: string
  readonly mode?: string
  readonly effort?: string
  readonly selection?: ThreadSelection
  /** What runs its turns now; unset only when the node names no backend. */
  readonly route?: RouteRef
  /** The route in the catalog's words ("Codex, GPT-6.3"). */
  readonly routeLabel?: string
  /** The route that applies when the thread stops being busy. */
  readonly pendingRoute?: RouteRef
  readonly pendingRouteLabel?: string
  /** H7's estimate of the whole history as a seed, in tokens (see fitsWindow). */
  readonly historyTokens?: number
  readonly usage: ThreadUsage
  /** The send queue, first first. */
  readonly queue: readonly QueuedRow[]
  /** The queue sends nothing at a turn's end until a send now or a new message. */
  readonly queuePaused: boolean
}

const str = (p: Prop | undefined): string => (typeof p === "string" ? p : "")
const opt = (p: Prop | undefined): string | undefined => (typeof p === "string" && p !== "" ? p : undefined)
/** A u64 or time prop; undefined when unset. */
export const count = (p: Prop | undefined): number | undefined => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : undefined)
/** An enum prop as its number, or the old string prop it replaces. */
export const enumRaw = (typed: Prop | undefined, old: Prop | undefined): number | string | undefined =>
  typeof typed === "number" ? typed : typeof old === "string" ? old : undefined

/** Old status strings with no ThreadState: unknown, with no warning (spec 6.1: dormant is gone). */
const GONE_STATES: ReadonlySet<string> = new Set(["dormant"])

function selectionOf(node: ReplicaNode | undefined): ThreadSelection | undefined {
  if (!node) return undefined
  const options: Record<string, string> = {}
  const raw = node.props.get("options")
  if (typeof raw === "object" && raw !== null && !Array.isArray(raw) && !(raw instanceof Uint8Array)) {
    for (const [k, v] of Object.entries(raw)) if (typeof v === "string") options[k] = v
  }
  return { provider: str(node.props.get("provider")), model: str(node.props.get("model")), options }
}

/** One Thread node as a row; `selection` is its selection node, when held; `catalog` labels its routes. */
export function threadRow(node: ReplicaNode, warnings: Warnings, selection?: ReplicaNode, catalog?: RouteCatalog): ThreadRow {
  const p = node.props
  const at = node.address
  const status = p.get("status")
  const stateRaw = enumRaw(p.get("state"), typeof status === "string" && GONE_STATES.has(status) ? undefined : status)
  const tier = p.get("tier")
  // The server reads an old `cold` tier as parked.
  const heatRaw = enumRaw(p.get("heat"), tier === "cold" ? "parked" : tier)
  const ended = p.get("ended_reason")
  const micro = count(p.get("cost_micro_usd"))
  const contextTokens = count(p.get("context_tokens"))
  const contextWindow = count(p.get("context_window"))
  const sel = selectionOf(selection)
  const model = opt(p.get("model"))
  const mode = opt(p.get("mode"))
  const effort = opt(p.get("effort"))
  const backend = str(p.get("backend"))
  const route = routeFromProp(p.get("route")) ?? (backend === "" ? undefined : { backend, ...(model === undefined ? {} : { model }) })
  const pendingRoute = routeFromProp(p.get("pending_route"))
  const historyTokens = count(p.get("history_tokens"))
  return {
    address: at,
    title: str(p.get("title")),
    state: decodeThreadState(stateRaw, warnings, at),
    heat: decodeTier(heatRaw, warnings, at),
    busy: p.get("busy") === true,
    needsYou: p.get("needs_you") === true,
    ...(typeof ended === "number" ? { endedReason: decodeTurnStatus(ended, warnings, at) } : {}),
    cwd: str(p.get("cwd")),
    pinned: p.get("pinned") === true,
    updatedMs: count(p.get("updated_ms")) ?? 0,
    backend,
    ...(model === undefined ? {} : { model }),
    ...(mode === undefined ? {} : { mode }),
    ...(effort === undefined ? {} : { effort }),
    ...(sel === undefined ? {} : { selection: sel }),
    ...(route === undefined ? {} : { route, routeLabel: routeLabel(route, catalog, at) }),
    ...(pendingRoute === undefined ? {} : { pendingRoute, pendingRouteLabel: routeLabel(pendingRoute, catalog, at) }),
    ...(historyTokens === undefined ? {} : { historyTokens }),
    usage: {
      tokens: count(p.get("tokens")) ?? 0,
      ...(contextTokens === undefined ? {} : { contextTokens }),
      ...(contextWindow === undefined ? {} : { contextWindow }),
      ...(micro === undefined ? {} : { costUsd: micro / 1_000_000 }),
    },
    queue: queueOf(node),
    queuePaused: p.get("queue_paused") === true,
  }
}

/**
 * Every thread this client may see. `list()` is newest activity first;
 * `onChange` fires with the threads that changed or went after each batch.
 */
export class ThreadsModel {
  readonly onChange = new Signal<readonly string[]>()
  /** What the model did not understand (an enum value this client does not know). */
  readonly warnings: Warnings
  private readonly subs: TreeSub[]
  private readonly stops: (() => void)[] = []

  /** `catalog` labels routes; when it changes, every thread's row does. */
  constructor(
    source: TreeSource,
    private readonly opts: { catalog?: RouteCatalog & Partial<Pick<Catalog, "changed">> } = {},
  ) {
    this.warnings = new Warnings(source.warnings)
    this.subs = THREAD_PATTERNS.map((p) => source.tree(p))
    for (const sub of this.subs) this.stops.push(sub.replica.changed.connect((c) => this.changed(c.full ? this.threads.nodes().map((n) => n.address) : [...c.changed, ...c.removed])))
    const labels = opts.catalog?.changed
    if (labels) this.stops.push(labels.connect(() => this.changed(this.threads.ofType("Thread").map((n) => n.address))))
  }

  /** Resolves once both subscriptions are live. */
  get ready(): Promise<void> {
    return Promise.all(this.subs.map((s) => s.ready)).then(() => {})
  }

  private get threads(): Replica {
    return this.subs[0]!.replica
  }

  private get selections(): Replica {
    return this.subs[1]!.replica
  }

  list(): ThreadRow[] {
    return this.threads
      .ofType("Thread")
      .map((n) => this.row(n))
      .sort((a, b) => b.updatedMs - a.updatedMs || (a.address < b.address ? -1 : a.address > b.address ? 1 : 0))
  }

  get(address: string): ThreadRow | undefined {
    const n = this.threads.node(address)
    return n?.type === "Thread" ? this.row(n) : undefined
  }

  close(): void {
    for (const stop of this.stops.splice(0)) stop()
    for (const sub of this.subs) sub.close()
  }

  private row(n: ReplicaNode): ThreadRow {
    return threadRow(n, this.warnings, this.selections.node(`${n.address}/selection/current`), this.opts.catalog)
  }

  private changed(addresses: readonly string[]): void {
    const threads = new Set<string>()
    for (const a of addresses) {
      const m = /^(h7:\/\/[^/]+\/[^/]+\/thread\/[^/]+)/.exec(a)
      if (m?.[1]) threads.add(m[1])
    }
    if (threads.size > 0) this.onChange.fire([...threads])
  }
}
