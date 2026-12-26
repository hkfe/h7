// A read-only replica of one tree subscription (spec 9.3). Only
// H7Client calls apply(), in Plan 8's order: full drops everything,
// reset_ephemeral drops properties with no source, resets drop
// properties sourced from those threads (and those threads' marks), then
// deltas in order (a set with no value clears, removed drops the node); a
// node left with no property is dropped; marks replace per thread.
// A set naming a different node type than the held node drops and
// recreates the node, so property names always follow its type. A node
// first seen and gone again in one batch is in neither changed nor
// removed. apply() may be called from a watcher or a changed handler:
// the state changes at once, and the nested batch's notifications are
// queued behind the current batch's, so watchers see batches in order.

import type { MessageInitShape } from "@bufbuild/protobuf"

import { Address } from "../address.js"
import type { MarkSchema, Mark as PbMark, TreeBatch } from "../gen/pb/h7/svc/gateway_pb.js"
import { Signal } from "../signal.js"
import type { NodeTypes } from "./types.js"
import { fromPbValue, type Prop } from "./value.js"

export interface Mark {
  thread: string
  seq: bigint
  hash: Uint8Array
}

export interface ReplicaNode {
  readonly address: string
  readonly type: string
  readonly props: ReadonlyMap<string, Prop>
}

export interface Changes {
  readonly full: boolean
  readonly changed: ReadonlySet<string>
  readonly removed: ReadonlySet<string>
}

interface Held {
  type: string
  props: Map<string, { value: Prop; src?: string }>
}

type Watcher = (node: ReplicaNode | undefined) => void

interface Pending {
  readonly changes: Changes
  readonly fire: boolean
  /** Watched addresses and the node as this batch left it. */
  readonly nodes: ReadonlyMap<string, ReplicaNode | undefined>
}

export function markToPb(m: Mark): MessageInitShape<typeof MarkSchema> {
  return { thread: m.thread, seq: m.seq, hash: m.hash }
}

export function markFromPb(m: PbMark): Mark {
  return { thread: m.thread, seq: m.seq, hash: m.hash }
}

export class Replica {
  readonly changed = new Signal<Changes>()
  private readonly held = new Map<string, Held>()
  private readonly markOf = new Map<string, Mark>()
  private readonly watchers = new Map<string, Set<Watcher>>()
  private isLive = false
  private readonly pending: Pending[] = []
  private delivering = false

  constructor(readonly types: NodeTypes) {}

  /** A snapshot of one node; later batches do not change it. */
  node(address: string): ReplicaNode | undefined {
    const h = this.held.get(address)
    return h ? this.view(address, h) : undefined
  }

  nodes(): ReplicaNode[] {
    return [...this.held].map(([a, h]) => this.view(a, h))
  }

  ofType(type: string): ReplicaNode[] {
    return this.nodes().filter((n) => n.type === type)
  }

  /**
   * Nodes whose parent address is `address`. Address parsing is strict, so
   * an address has one spelling. O(held nodes) per call.
   */
  children(address: string): ReplicaNode[] {
    return this.nodes().filter((n) => Address.tryParse(n.address)?.parent()?.toString() === address)
  }

  marks(): Mark[] {
    return [...this.markOf.values()]
  }

  /**
   * True once a batch said the subscription is live (it stays true, even
   * across a later full batch: make a new Replica for a fresh subscribe).
   */
  get live(): boolean {
    return this.isLive
  }

  get hasData(): boolean {
    return this.held.size > 0 || this.markOf.size > 0
  }

  /** Calls `fn` with the node after every batch that changes or removes it. */
  onNode(address: string, fn: Watcher): () => void {
    const set = this.watchers.get(address) ?? new Set<Watcher>()
    this.watchers.set(address, set)
    set.add(fn)
    return () => {
      set.delete(fn)
      if (set.size === 0 && this.watchers.get(address) === set) this.watchers.delete(address)
    }
  }

  /** @internal H7Client only. */
  apply(batch: TreeBatch): Changes {
    const changed = new Set<string>()
    const removed = new Set<string>()
    // Nodes created in this batch that the client never saw before it.
    const born = new Set<string>()
    const drop = (address: string) => {
      if (this.held.delete(address)) {
        if (!born.delete(address)) removed.add(address)
        changed.delete(address)
      }
    }
    if (batch.full) {
      for (const a of [...this.held.keys()]) drop(a)
      this.markOf.clear()
    }
    const dropProps = (keep: (src: string | undefined) => boolean) => {
      for (const [a, h] of [...this.held]) {
        let lost = false
        for (const [p, v] of [...h.props]) {
          if (keep(v.src)) continue
          h.props.delete(p)
          lost = true
        }
        if (h.props.size === 0) drop(a)
        else if (lost) changed.add(a)
      }
    }
    if (batch.resetEphemeral) dropProps((src) => src !== undefined)
    if (batch.resets.length > 0) {
      const reset = new Set(batch.resets)
      dropProps((src) => src === undefined || !reset.has(src))
      for (const t of reset) this.markOf.delete(t)
    }
    for (const d of batch.deltas) {
      if (d.set) {
        const s = d.set
        let h = this.held.get(s.node)
        if (h && h.type !== s.nodeType) {
          drop(s.node)
          h = undefined
        }
        const name = this.types.propName(s.nodeType, s.prop)
        if (s.value === undefined) {
          if (!h) continue
          h.props.delete(name)
          if (h.props.size === 0) drop(s.node)
          else changed.add(s.node)
          continue
        }
        if (!h) {
          h = { type: s.nodeType, props: new Map() }
          this.held.set(s.node, h)
          if (!removed.delete(s.node)) born.add(s.node)
        }
        const entry: { value: Prop; src?: string } = { value: fromPbValue(s.value) }
        if (s.srcThread) entry.src = s.srcThread
        h.props.set(name, entry)
        changed.add(s.node)
      } else if (d.removed) {
        drop(d.removed.node)
      }
    }
    for (const m of batch.marks) this.markOf.set(m.thread, markFromPb(m))
    if (batch.live) this.isLive = true
    const changes: Changes = { full: batch.full, changed, removed }
    const nodes = new Map<string, ReplicaNode | undefined>()
    for (const a of [...changed, ...removed]) if (this.watchers.has(a)) nodes.set(a, this.node(a))
    this.pending.push({ changes, fire: changed.size > 0 || removed.size > 0 || batch.full, nodes })
    if (!this.delivering) this.deliver()
    return changes
  }

  private deliver(): void {
    this.delivering = true
    try {
      for (let p = this.pending.shift(); p; p = this.pending.shift()) {
        for (const a of [...p.changes.changed, ...p.changes.removed]) {
          const fns = this.watchers.get(a)
          if (!fns) continue
          // A watcher added after this batch was applied still hears it.
          const node = p.nodes.has(a) ? p.nodes.get(a) : this.node(a)
          for (const fn of [...fns]) {
            try {
              fn(node)
            } catch (e) {
              Signal.onError(e)
            }
          }
        }
        if (p.fire) this.changed.fire(p.changes)
      }
    } finally {
      this.delivering = false
    }
  }

  private view(address: string, h: Held): ReplicaNode {
    return { address, type: h.type, props: new Map([...h.props].map(([k, v]) => [k, v.value])) }
  }
}
