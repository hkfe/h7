// What stands around a chat: what the thread used, its context
// chips, the plan's limits as its agent reports them, and what waits on the
// server's. The server sums and counts; this only reads its nodes, as the
// TUI does (clients/tui/src/connection/sdk/model.ts).

import { fromBinary } from "@bufbuild/protobuf"
import type { Changes, Prop, ReplicaNode } from "@h7/client"
import { LimitsEventSchema, RouteChange, RouteChangedEventSchema } from "@h7/client/pb/h7/svc/thread_pb"

import { loginFrom } from "./catalog"
import type { Host } from "./host"
import type { LogRecord } from "./types"

/** Whether an entry moves the thread to another agent or account; a new model alone keeps its limits. */
function movedAway(entry: LogRecord): boolean {
  if (entry.kind !== "thread.route_changed") return false
  try {
    return fromBinary(RouteChangedEventSchema, entry.payload).kind === RouteChange.SESSION
  } catch {
    return false
  }
}

/** What a thread took so far; what the server did not say is left out. */
export interface Used {
  /** Tokens in and out, over all its turns. */
  tokens?: number
  /** Tokens in the context after the last turn, and how many fit. */
  context?: number
  window?: number
  costUsd?: number
}

/** The plan's limits, as the thread's agent reported them last. */
export interface PlanLimits {
  /** How much of the 5-hour window is used, 0 to 1. */
  session?: number
  /** How much of the week's. */
  weekly?: number
  /** The agent takes no turn, until `resetsAt` (Unix ms) when that is known. */
  limited: boolean
  resetsAt?: number
}

/** Limits as the server's messages have them. */
export function limitsOf({ session, weekly, resetsAtMs, limited }: { session?: number; weekly?: number; resetsAtMs?: bigint; limited: boolean }): PlanLimits {
  return { ...(session === undefined ? {} : { session }), ...(weekly === undefined ? {} : { weekly }), limited, ...(resetsAtMs === undefined ? {} : { resetsAt: Number(resetsAtMs) }) }
}

/** Context that goes with the thread's next message. */
export interface ContextChip {
  id: string
  title: string
  body: string
}

export interface ThreadFacts {
  used: Used
  limits: PlanLimits | undefined
  /** Oldest first. */
  chips: readonly ContextChip[]
}

export interface LinkFacts {
  of(thread: string): ThreadFacts
  /** How many calls wait on the server's limits. */
  readonly waits: number
  onChange(handler: () => void): void
}

const text = (p: Prop | undefined): string => (typeof p === "string" ? p : "")
const count = (p: Prop | undefined): number | undefined => (typeof p === "number" ? p : typeof p === "bigint" ? Number(p) : undefined)

function usedBy(node: ReplicaNode | undefined): Used {
  const of = (name: string) => count(node?.props.get(name))
  const [tokens, context, window, micro] = [of("tokens"), of("context_tokens"), of("context_window"), of("cost_micro_usd")]
  return {
    ...(tokens === undefined ? {} : { tokens }),
    ...(context === undefined ? {} : { context }),
    ...(window === undefined ? {} : { window }),
    ...(micro === undefined ? {} : { costUsd: micro / 1_000_000 }),
  }
}

/** The nodes these are read from. */
const READ = /\/(thread\/[^/]+(\/context\/[^/]+)?|limits\/[^/]+)$/

export class Facts implements LinkFacts {
  /** Each followed thread's limits, with the log entry that said them: a log sent again from its start changes nothing. */
  private readonly limits = new Map<string, { seq: bigint; limits: PlanLimits | undefined }>()
  private readonly handlers = new Set<() => void>()

  /** The limits the server knows of each login (`claude`, `claude.k7fm2q9x`), from any chat on it. */
  private byLogin: ReadonlyMap<string, PlanLimits> = new Map()
  /** Counts the reads: an answer that comes after a later one's is older. */
  private asked = 0
  private readAt = 0

  constructor(private readonly host: Host) {}

  onChange(handler: () => void): void {
    this.handlers.add(handler)
  }

  /** Reads the logins' limits. A server that cannot say them leaves what each chat's own log says. */
  async learn(read: () => Promise<ReadonlyMap<string, PlanLimits>>): Promise<void> {
    const asked = ++this.asked
    const known = await read().catch(() => undefined)
    if (!known || asked < this.readAt) return
    this.readAt = asked
    this.byLogin = known
    this.told()
  }

  get waits(): number {
    const of = (node: ReplicaNode, name: string) => count(node.props.get(name)) ?? 0
    return this.host.ofType("Limits").reduce((n, node) => n + of(node, "rate_waiting") + of(node, "spawns_waiting") + of(node, "helpers_waiting"), 0)
  }

  of(thread: string): ThreadFacts {
    const chips = this.host
      .ofType("Context")
      .filter((node) => node.address.startsWith(`${thread}/context/`))
      .map((node) => ({ id: node.address.slice(`${thread}/context/`.length), title: text(node.props.get("title")), body: text(node.props.get("body")) }))
      // The server numbers them.
      .sort((a, b) => Number(a.id) - Number(b.id))
    const node = this.host.node(thread)
    // They belong to the login: what another chat on it heard last counts here too.
    const limits = this.byLogin.get(loginFrom(node?.props) ?? "") ?? this.limits.get(thread)?.limits
    return { used: usedBy(node), limits, chips }
  }

  /** An entry of a followed thread's log. */
  logged(entry: LogRecord): void {
    // Another agent has limits of its own.
    const swapped = entry.kind === "thread.backend_swapped" || movedAway(entry)
    if ((!swapped && entry.kind !== "thread.limits") || entry.seq <= (this.limits.get(entry.thread)?.seq ?? 0n)) return
    let limits: PlanLimits | undefined
    if (!swapped) {
      try {
        limits = limitsOf(fromBinary(LimitsEventSchema, entry.payload))
      } catch {
        // A newer server's shape, which this window cannot read.
        return
      }
    }
    this.limits.set(entry.thread, { seq: entry.seq, limits })
    this.told()
  }

  treeChanged(c: Changes): void {
    if (c.full || [...c.changed, ...c.removed].some((address) => READ.test(address))) this.told()
  }

  private told() {
    for (const handler of this.handlers) handler()
  }
}
