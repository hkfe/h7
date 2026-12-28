// The messages this window sends, matched with the rows their threads' logs
// give them.

import type { Event } from "../../protocol"
import type { Request, Results } from "../client"
import type { Host } from "./host"

export class Sends {
  /** Sends whose user row has not come back yet, oldest first, by thread: the row takes the send's id, so the page drops its dimmed copy. */
  private readonly sent = new Map<string, { text: string; sendId: string }[]>()

  constructor(private readonly host: Host) {}

  /** Sends a message. Its id waits for its user row; a send that failed has none coming, so a later one with the same words must not get its id. */
  async send(r: Extract<Request, { type: "session.send" }>): Promise<Results["session.send"]> {
    const { session_id: thread, text, send_id: sendId } = r
    const mine = sendId ? { text, sendId } : undefined
    if (mine) this.sent.set(thread, [...(this.sent.get(thread) ?? []), mine])
    try {
      return await this.host.ports.send({ thread, text, attachments: r.attachments ?? [], ...(sendId ? { sendId } : {}), ...(r.steer ? { steer: true } : {}) })
    } catch (e) {
      const left = (this.sent.get(thread) ?? []).filter((s) => s !== mine)
      if (left.length > 0) this.sent.set(thread, left)
      else this.sent.delete(thread)
      throw e
    }
  }

  /** A user row of a send of this window's carries the send's id: the page then drops its dimmed copy. */
  stamp(thread: string, event: Event): Event {
    if (event.kind !== "user" || event.send_id !== undefined) return event
    const sends = this.sent.get(thread)
    const at = sends?.findIndex((s) => s.text === event.text) ?? -1
    if (!sends || at < 0) return event
    const [{ sendId }] = sends.splice(at, 1) as [{ text: string; sendId: string }]
    if (sends.length === 0) this.sent.delete(thread)
    return { ...event, send_id: sendId }
  }
}
