// What subagents ask. The server writes a subagent's approvals and questions
// in the subagent's own log, not in its thread's: while a subagent of the
// thread shown waits, its log is followed, so its cards come up with the
// thread's and go once answered in any window. An approval comes up once the
// thread waits for a person (see asked.ts).

import type { ReplicaNode } from "@h7/client"

import type { Event } from "../../model"
import type { Host } from "./host"
import { threadOf, toRecord } from "./model"
import type { Decoders } from "./types"

type Ask = Extract<Event, { kind: "approval_needed" | "question" }>

const isAsk = (event: Event): event is Ask => event.kind === "approval_needed" || event.kind === "question"

export class Agents {
  /** The thread the window shows. */
  private thread: string | undefined
  /** The logs followed, by the subagent's address. */
  private readonly followed = new Map<string, () => void>()
  /** Shows what each of them asks. */
  private readonly tells = new Set<() => void>()

  constructor(
    private readonly host: Host,
    private readonly decoders: Decoders,
    /** What the page calls a subagent. */
    private readonly idOf: (address: string) => string,
    /** Whether the thread waits for a person. */
    private readonly waits: (thread: string) => boolean,
  ) {}

  /** The window shows `thread` from its start, without the cards it had: what waits below it is read again. */
  show(thread: string | undefined): void {
    for (const stop of [...this.followed.values()]) stop()
    this.thread = thread
    if (thread === undefined) return
    for (const node of this.host.ofType("Agent")) this.changed(node)
  }

  changed(node: ReplicaNode): void {
    const { address } = node
    if (this.thread === undefined || threadOf(address) !== this.thread) return
    if (node.props.get("status") !== "waiting") this.followed.get(address)?.()
    else if (!this.followed.has(address)) this.follow(this.thread, address)
  }

  /** The log of the thread shown went on: it may wait for a person now. */
  asked(): void {
    for (const tell of this.tells) tell()
  }

  removed(address: string): void {
    this.followed.get(address)?.()
  }

  private follow(thread: string, address: string): void {
    const agent_id = this.idOf(address)
    const log = this.host.client.log(address)
    const open = new Map<string, Ask>()
    const shown = new Set<string>()
    let live = false
    /** Shows what is open and not shown yet, and takes back what is shown and no longer open. */
    const tell = () => {
      // Not before the log has caught up: an ask in it may be answered further on.
      if (!live) return
      for (const id of [...shown]) {
        if (open.has(id)) continue
        shown.delete(id)
        this.host.event(thread, { kind: "approval_resolved", request_id: id })
      }
      for (const [id, ask] of open) {
        if (shown.has(id) || (ask.kind === "approval_needed" && !this.waits(thread))) continue
        shown.add(id)
        this.host.event(thread, { ...ask, agent_id })
      }
    }
    const stop = log.batches.connect((batch) => {
      if (batch.reset) open.clear()
      for (const entry of batch.entries) {
        for (const event of this.decoders.decode(toRecord(address, entry))) {
          if (isAsk(event)) open.set(event.request_id, event)
          else if (event.kind === "approval_resolved" || event.kind === "approval_cancelled") open.delete(event.request_id)
        }
      }
      live ||= batch.live
      tell()
    })
    this.tells.add(tell)
    this.followed.set(address, () => {
      this.followed.delete(address)
      this.tells.delete(tell)
      stop()
      log.close()
      open.clear()
      tell()
    })
  }
}
