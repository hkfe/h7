// The messages this window sends, matched with the rows their threads' logs
// give them.

import type { Event, Queued } from "../../protocol"
import type { Request, Results } from "../client"
import type { Host } from "./host"
import { queuedOf } from "./model"

/** A send whose user row has not come back yet. */
interface Sent {
  /** What its row will say: a change in the queue changes it. */
  text: string
  sendId: string
  /** Its id in the server's queue, if it waited there. */
  item?: string
  /** `in`: the thread's queue lists it. `left`: no longer: its row comes now, or never, if another window took it out. */
  queue?: "in" | "left"
  /** The last entry of the thread's log this window had when it was sent: its row comes after. */
  after?: number
  /** Its row's entry, once a log read again had it: another reading gives the row the same id. */
  row?: number
}

export class Sends {
  /** Sends whose user row has not come back yet, oldest first, by thread: the row takes the send's id, so the page drops its dimmed copy. */
  private readonly sent = new Map<string, Sent[]>()

  constructor(private readonly host: Host) {}

  /** Sends a message; `after`: the last entry this window has of the thread's log. Its id waits for its user row; a send that failed has none coming, so a later one with the same words must not get its id. */
  async send(r: Extract<Request, { type: "session.send" }>, after?: number): Promise<Results["session.send"]> {
    const { session_id: thread, text, send_id: sendId } = r
    const mine: Sent | undefined = sendId ? { text, sendId, ...(after === undefined ? {} : { after }) } : undefined
    // One that left the queue has had its row by now, or gets none.
    if (mine) this.keep(thread, [...this.of(thread).filter((s) => s.queue !== "left" && s.row === undefined), mine])
    try {
      const { item, ...result } = await this.host.ports.send({ thread, text, attachments: r.attachments ?? [], ...(sendId ? { sendId } : {}), ...(r.steer ? { steer: true } : {}) })
      if (!mine || item === undefined) return result as Results["session.send"]
      // Its row overtook the reply: it waits no more.
      if (!this.of(thread).includes(mine)) return { ...result, send_id: mine.sendId, state: "accepted" }
      mine.item = item
      const node = this.host.node(thread)
      if (node) this.listed(thread, queuedOf(node))
      return { ...result, send_id: mine.sendId, state: "queued" }
    } catch (e) {
      this.keep(thread, this.of(thread).filter((s) => s !== mine))
      throw e
    }
  }

  /** The thread's queue as its node has it now. */
  listed(thread: string, queued: readonly Queued[]): void {
    for (const s of this.of(thread)) {
      if (s.item === undefined) continue
      const q = queued.find(({ id }) => id === s.item)
      if (q) {
        s.queue = "in"
        s.text = q.text
      } else if (s.queue === "in") s.queue = "left"
    }
  }

  /** This window changed a queued message: its row will have the new words. */
  edited(thread: string, item: string, text: string): void {
    for (const s of this.of(thread)) if (s.item === item) s.text = text
  }

  /** This window took a queued message out: it gets no row. */
  withdrawn(thread: string, item: string): void {
    this.keep(thread, this.of(thread).filter((s) => s.item !== item))
  }

  /** A user row of a send of this window's carries the send's id: the page then drops its dimmed copy. */
  stamp(thread: string, event: Event): Event {
    if (event.kind !== "user" || event.send_id !== undefined) return event
    const same = this.of(thread).filter((s) => s.text === event.text && s.row === undefined)
    // One the queue still lists only if no other fits: the row may overtake the queue's change.
    const mine = same.find((s) => s.queue !== "in") ?? same[0]
    if (!mine) return event
    this.keep(thread, this.of(thread).filter((s) => s !== mine))
    return { ...event, send_id: mine.sendId }
  }

  /**
   * The same in a log read again after a drop, for its entry `seq`: a send
   * without an answer yet may have its row there. An older row with the same
   * words is not its.
   */
  stampAgain(thread: string, event: Event, seq: number): Event {
    if (event.kind !== "user" || event.send_id !== undefined) return event
    const sent = this.of(thread)
    const mine = sent.find((s) => s.row === seq) ?? sent.find((s) => s.row === undefined && s.after !== undefined && seq > s.after && s.text === event.text)
    if (!mine) return event
    mine.row = seq
    return { ...event, send_id: mine.sendId }
  }

  private of(thread: string): readonly Sent[] {
    return this.sent.get(thread) ?? []
  }

  private keep(thread: string, sent: Sent[]): void {
    if (sent.length > 0) this.sent.set(thread, sent)
    else this.sent.delete(thread)
  }
}
