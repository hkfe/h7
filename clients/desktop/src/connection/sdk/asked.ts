// When an approval waits for a person. The server logs every request to run
// a tool, then looks whether a kept rule ("don't ask again") allows it; only
// if none does it opens a prompt, in the thread's log, a subagent's too. An
// approval is told once a prompt is open: one the server answers by itself
// would come up for a moment and go.

import { fromBinary } from "@bufbuild/protobuf"
import { PromptClosedEventSchema, PromptOpenEventSchema } from "@h7/client/pb/h7/svc/tree_pb"

import type { Event } from "../../model"
import type { LogRecord } from "./types"

/** The prompt an entry names; "" when it cannot be read: a prompt is open all the same. */
function idIn(schema: typeof PromptOpenEventSchema | typeof PromptClosedEventSchema, entry: LogRecord): string {
  try {
    return fromBinary(schema, entry.payload).id
  } catch {
    return ""
  }
}

export class Asked {
  /** The prompts open in the thread. */
  private readonly prompts = new Set<string>()
  /** The approvals not told yet, oldest first. */
  private held: Extract<Event, { kind: "approval_needed" }>[] = []

  /** Whether the server waits for a person. */
  get waits(): boolean {
    return this.prompts.size > 0
  }

  /** What to tell of `events`, which `entry` of the thread's log says. A prompt does not name its request, so one tells every approval held. */
  take(entry: LogRecord, events: Event[]): Event[] {
    if (entry.kind === "tree.prompt_open") this.prompts.add(idIn(PromptOpenEventSchema, entry))
    else if (entry.kind === "tree.prompt_closed") this.prompts.delete(idIn(PromptClosedEventSchema, entry))
    const told: Event[] = []
    for (const event of events) {
      if (event.kind === "approval_needed") {
        this.held.push(event)
        continue
      }
      if (event.kind === "approval_resolved" || event.kind === "approval_cancelled") this.held = this.held.filter((ask) => ask.request_id !== event.request_id)
      told.push(event)
    }
    if (this.waits) told.push(...this.held.splice(0))
    return told
  }

  /** The log is read again from its start. */
  reset(): void {
    this.prompts.clear()
    this.held = []
  }
}
