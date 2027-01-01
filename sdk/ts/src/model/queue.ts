// A thread's send queue (contract spec 6.4): the messages waiting behind the
// running turn, first first, as the Thread node's `queued` holds them, and
// the edits a client makes to them. Each edit names the rev the client saw;
// the server refuses an edit of a message that changed since, so two
// windows cannot overwrite each other's edit.

import { fromBinary } from "@bufbuild/protobuf"

import { QueuedMessageSchema } from "../gen/pb/h7/svc/tree_pb.js"
import { ThreadClient } from "../gen/thread.js"
import type { Transport } from "../gen/transport.js"
import { atAddress } from "../client/threads.js"
import type { ReplicaNode } from "../replica/replica.js"

/** One queued message. */
export interface QueuedRow {
  readonly id: string
  /** The rev this client saw; each edit raises it. */
  readonly rev: number
  readonly text: string
  /** How many images go with it. */
  readonly images: number
  /** True while the queue is paused: it waits for a send now or a new message. */
  readonly waits: boolean
}

/**
 * The queue of a Thread node, first first. An item this client cannot read
 * (a newer server's shape) is left out.
 */
export function queueOf(node: ReplicaNode | undefined): QueuedRow[] {
  const list = node?.props.get("queued")
  if (!Array.isArray(list)) return []
  const waits = node?.props.get("queue_paused") === true
  const out: QueuedRow[] = []
  for (const raw of list) {
    if (!(raw instanceof Uint8Array)) continue
    try {
      const m = fromBinary(QueuedMessageSchema, raw)
      out.push({ id: m.id, rev: Number(m.rev), text: m.text, images: m.images, waits })
    } catch {
      // Not a QueuedMessage: skip it.
    }
  }
  return out
}

/**
 * The edits to one thread's queue. `t` must route whole addresses (see
 * fullAddressOf): each call goes to the thread itself.
 */
export class QueueEdits {
  private readonly th: ThreadClient

  constructor(t: Transport, readonly thread: string) {
    this.th = new ThreadClient(atAddress(t, thread))
  }

  /** New text for a queued message; resolves to its new rev. */
  async edit(row: Pick<QueuedRow, "id" | "rev">, text: string): Promise<number> {
    const r = await this.th.queueEdit({ id: row.id, rev: BigInt(row.rev), text })
    return Number(r.rev)
  }

  /** Takes it out of the queue; it is not sent. */
  async withdraw(row: Pick<QueuedRow, "id" | "rev">): Promise<void> {
    await this.th.queueWithdraw({ id: row.id, rev: BigInt(row.rev) })
  }

  /** Moves it to place `to` (0 is first; past the end is last). */
  async move(row: Pick<QueuedRow, "id" | "rev">, to: number): Promise<void> {
    await this.th.queueMove({ id: row.id, rev: BigInt(row.rev), to })
  }

  /** Sends it now: at once when no turn runs, else first at this turn's end. */
  async sendNow(row: Pick<QueuedRow, "id" | "rev">): Promise<void> {
    await this.th.queueSendNow({ id: row.id, rev: BigInt(row.rev) })
  }
}
