// Each subagent's own transcript, from its live events and, when they did
// not all come live, from the server's whole copy (the TUI's
// state/agents.ts). Events that come while that copy is being fetched are
// held, then applied after it: each event's index says whether the copy
// has it already.

import type { Event } from "../protocol"
import { Transcript } from "../view/transcript"

/** A subagent's own event, as `agent_event` carries it. */
export type AgentEvent = Extract<Event, { kind: "agent_event" }>

type Held = { event: AgentEvent; at: number | undefined }[]

export class AgentTranscripts {
  private transcripts = new Map<string, Transcript>()
  /** Subagents whose transcript came whole, from their first event. */
  private complete = new Set<string>()
  /** Each subagent's next event index: one below it is already shown. */
  private next = new Map<string, number>()
  /** Live events of subagents being fetched, held until the reply is in. */
  private held = new Map<string, Held>()

  constructor(private readonly make: () => Transcript) {}

  /** Subagent `id`'s transcript (empty until something comes). Another object once a whole copy took its place. */
  of(id: string): Transcript {
    let transcript = this.transcripts.get(id)
    if (!transcript) {
      transcript = this.make()
      this.transcripts.set(id, transcript)
    }
    return transcript
  }

  /** True when `id`'s transcript is whole, or is being fetched. */
  isComplete(id: string): boolean {
    return this.complete.has(id)
  }

  /** A live event; held while the subagent's whole transcript is being fetched. */
  add(event: AgentEvent, at: number | undefined) {
    const held = this.held.get(event.agent_id)
    if (held) held.push({ event, at })
    else this.apply(event, at)
  }

  /**
   * The whole transcript of `id` is being fetched: live events hold until
   * the returned function gets the reply (`undefined`: it failed), then
   * come after it. A reply to a fetch a later one or a switch overtook
   * changes nothing, and the function returns false; the later fetch keeps
   * the events it held. A held event that cannot be shown is thrown once
   * the rest are, and the agent is fetched again next time; the failure's
   * own call after that returns true, so the error shows. `built` runs once
   * the reply's transcript is in, before the held events: a reply that
   * cannot be built throws without it.
   */
  fetching(id: string): (reply?: { events: Event[]; next: number }, built?: () => void) => boolean {
    this.complete.add(id)
    const held: Held = [...(this.held.get(id) ?? [])]
    this.held.set(id, held)
    let settled = false
    return (reply, built) => {
      if (settled) return !this.held.has(id)
      if (this.held.get(id) !== held) return false
      if (reply) {
        // Built before the held events let go: if a bad reply throws, they
        // stay held, and the failure's own call (no reply) still shows them.
        const transcript = this.make()
        for (const event of reply.events) transcript.apply(event)
        this.transcripts.set(id, transcript)
        this.next.set(id, reply.next)
        this.complete.add(id)
        built?.()
      } else {
        this.complete.delete(id)
      }
      settled = true
      this.held.delete(id)
      let failed: { error: unknown } | undefined
      for (const { event, at } of held) {
        try {
          this.apply(event, at)
        } catch (error) {
          failed ??= { error }
        }
      }
      if (failed) {
        this.complete.delete(id)
        throw failed.error
      }
      return true
    }
  }

  /** Shows what `old` had until each is fetched again, as another connection takes over. */
  takeOver(old: AgentTranscripts) {
    this.transcripts = new Map(old.transcripts)
  }

  /** Another chat shows: every subagent's transcript goes. */
  clear() {
    this.transcripts.clear()
    this.complete.clear()
    this.next.clear()
    this.held.clear()
  }

  /** One event of subagent `event.agent_id`'s own stream, unless it is already shown. */
  private apply(event: AgentEvent, at: number | undefined) {
    const next = this.next.get(event.agent_id)
    if (next !== undefined && event.index < next) return
    const known = this.transcripts.has(event.agent_id)
    if (!known && event.index === 0) this.complete.add(event.agent_id)
    this.of(event.agent_id).apply(event.event, at)
    this.next.set(event.agent_id, event.index + 1)
  }
}
