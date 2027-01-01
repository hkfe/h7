// Changes to a thread's send queue: messages sent while a turn runs wait on
// the server, which shows them on the Thread node (`queuedOf`).

import type { Queued } from "../../model"
import { ServerError } from "../errors"
import type { Request } from "../messages"
import type { Host } from "./host"
import { queuedOf } from "./model"
import type { Sends } from "./sends"

/** The code thread.queue_* refuses a sent, withdrawn or changed message with (thread.toml). */
export const QUEUE_CHANGED = "h7/thread_queue_changed"

/** How long a refused change waits for the tree to show what became of the message. */
const SHOWN_MS = 500

const codeOf = (e: unknown) => (e as { code?: unknown } | null)?.code

export class SendQueue {
  constructor(
    private readonly host: Host,
    private readonly sends: Sends,
  ) {}

  /**
   * The server has one code for a message that is not as the window saw it: still queued, it changed
   * in another window (bad_request); else it was sent or withdrawn (not_found).
   */
  async change({ session_id: thread, item, rev, op }: Extract<Request, { type: "session.queue" }>): Promise<Record<string, never>> {
    try {
      const done = await this.host.ports.queue(thread, item, rev, op)
      if (op.kind === "edit") this.sends.edited(thread, item, op.text)
      else if (op.kind === "withdraw") this.sends.withdrawn(thread, item)
      return done
    } catch (e) {
      if (codeOf(e) !== QUEUE_CHANGED) throw e
      // The refusal may overtake the tree's change.
      const end = Date.now() + SHOWN_MS
      while (this.now(thread, item)?.rev === rev && Date.now() < end) await new Promise((resolve) => setTimeout(resolve, 10))
      throw new ServerError(this.now(thread, item) ? "bad_request" : "not_found", e instanceof Error ? e.message : String(e), false, undefined, { code: QUEUE_CHANGED })
    }
  }

  private now(thread: string, item: string): Queued | undefined {
    const node = this.host.node(thread)
    return node && queuedOf(node).find((q) => q.id === item)
  }
}
