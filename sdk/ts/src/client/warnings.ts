// Client warnings (client parity design section 4): a server newer than the
// client may send an Option kind, a node type or a choice this client does
// not know. The client keeps working and raises a warning here; how (or
// whether) the warning is shown is up to each client. The SDK never draws.

import { Signal } from "../signal.js"

export type ClientWarningKind = "unknown_option_kind" | "unknown_node" | "unknown_choice"

export interface ClientWarning {
  readonly kind: ClientWarningKind
  /** The state tree address the warning is about, when there is one. */
  readonly address?: string
  /** What was not understood, for logs and for clients that show it. */
  readonly detail: string
}

export class Warnings {
  /** Fires once per distinct warning (kind, address, detail). */
  readonly emitted = new Signal<ClientWarning>()

  private readonly seen = new Set<string>()

  /** Raise a warning. The same kind, address and detail fire only once, so a redraw does not repeat it. */
  warn(w: ClientWarning): void {
    const key = JSON.stringify([w.kind, w.address ?? null, w.detail])
    if (this.seen.has(key)) return
    this.seen.add(key)
    this.emitted.fire(w)
  }

  /** Forget which warnings already fired, e.g. after a full tree resync. */
  reset(): void {
    this.seen.clear()
  }
}
