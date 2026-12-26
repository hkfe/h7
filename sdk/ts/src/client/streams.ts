// What H7Client's subscriptions hand out. They keep their identity across
// reconnects: H7Client re-opens the stream underneath (Decision 8).

import type { H7Error } from "../errors.js"
import type { SummaryUpdate } from "../gen/pb/h7/svc/gateway_pb.js"
import type { LogEntry } from "../gen/pb/log_entry_pb.js"
import type { Mark, Replica } from "../replica/replica.js"
import { Signal } from "../signal.js"
import type { Warnings } from "./warnings.js"

export interface LogBatchEvent {
  reset: boolean
  live: boolean
  entries: LogEntry[]
  head?: Mark
}

export class TreeSub {
  /**
   * A Failure item on the stream, or the stream ended with an error. The sub
   * stays registered: the next attach opens it again, so a refusal that lasts
   * fires again on every reconnect. close() it to stop.
   */
  readonly failed = new Signal<H7Error>()
  /**
   * The first live batch. Rejects instead when a failure or the end of the
   * stream comes first (a refused pattern, too many subs). Settles once: a
   * sub that recovers on a later attach shows it through its replica.
   */
  readonly ready: Promise<void>
  /** @internal */ markReady!: () => void
  /** @internal */ markFailed!: (e: H7Error) => void
  /** @internal */ closed = false

  constructor(
    readonly pattern: string,
    readonly replica: Replica,
    /** What this sub's replica did not understand (an `unknown_node` per node type this client does not know). */
    readonly warnings: Warnings,
    private readonly stop: () => void,
  ) {
    let settled = false
    this.ready = new Promise((resolve, reject) => {
      this.markReady = () => {
        if (settled) return
        settled = true
        resolve()
      }
      this.markFailed = (e) => {
        if (settled) return
        settled = true
        reject(e)
      }
    })
    // A caller that never awaits ready must not see an unhandled rejection.
    this.ready.catch(() => {})
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.stop()
  }
}

export class SummarySub {
  readonly changed = new Signal<SummaryUpdate>()
  /** A refusal on the stream (not granted, too many subs), or its end with an error, with the server's code and message. The next attach opens it again. */
  readonly failed = new Signal<H7Error>()
  /** @internal */ last: SummaryUpdate | undefined
  /** @internal */ closed = false

  constructor(
    readonly pattern: string,
    readonly everyMs: number,
    private readonly stop: () => void,
  ) {}

  get latest(): SummaryUpdate | undefined {
    return this.last
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.stop()
  }
}

export class LogSub {
  readonly batches = new Signal<LogBatchEvent>()
  /** A refusal on the stream (not granted, too many subs), or its end with an error, with the server's code and message. The next attach opens it again. */
  readonly failed = new Signal<H7Error>()
  /** @internal */ headMark: Mark | undefined
  /** @internal */ isLive = false
  /** @internal */ closed = false

  constructor(
    readonly thread: string,
    from: Mark | undefined,
    private readonly stop: () => void,
  ) {
    this.headMark = from
  }

  get head(): Mark | undefined {
    return this.headMark
  }

  get live(): boolean {
    return this.isLive
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.stop()
  }
}
