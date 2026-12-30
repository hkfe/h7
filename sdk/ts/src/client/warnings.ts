// Client warnings (client parity design section 4): a server newer than the
// client may send an Option kind, a node type or a choice this client does
// not know. The client keeps working and raises a warning here; how (or
// whether) the warning is shown is up to each client. The SDK never draws.

import { Signal } from "../signal.js"

/**
 * - `unknown_option_kind`: an Option whose `kind` is not choice, toggle, text or number.
 * - `unknown_node`: a node type this client does not know (raised by the Replica for any node, the detail is the type name).
 * - `unknown_choice`: an Option whose `value` is not among its `choices` (raised by Option decoding).
 * - `bad_value`: a list item (an Option, a Command or a UI node) that cannot be decoded; it is skipped.
 * - `unknown_ui_component`: a plugin UI node whose component is not one this client knows (spec 9.6); it is kept as `unknown` and drawn as its fallback.
 * - `unknown_ui_slot`: a plugin UI mount in a slot this client does not know (spec 9.6); it is left out.
 * - `unknown_intent`: an intent kind this client does not know (a newer server); it is declined with too_old. The detail is the kind.
 * - `intent_declined`: this window declined an intent (contract spec 5.6). The detail is `<kind>:<reason>`.
 * - `key_conflict`: two actions want one key where both act (contract spec 5.7). The detail is the key.
 * - `unknown_enum`: an enum value this client does not know (contract spec 6.1); a generated `decode<Enum>` reads it as `unknown`. The detail is `<Enum>:<value>`.
 * - `unknown_log_kind`: a log entry kind this client does not know (contract spec 6.4); the transcript shows it as a fallback row. The detail is the kind.
 */
export type ClientWarningKind =
  | "unknown_option_kind"
  | "unknown_node"
  | "unknown_choice"
  | "bad_value"
  | "unknown_ui_component"
  | "unknown_ui_slot"
  | "unknown_intent"
  | "intent_declined"
  | "key_conflict"
  | "unknown_enum"
  | "unknown_log_kind"

export interface ClientWarning {
  readonly kind: ClientWarningKind
  /** The state tree address the warning is about, when there is one. */
  readonly address?: string
  /**
   * The identifier that was not understood (a kind, type or choice name), for
   * logs and for clients that show it. Put only that identifier here, never a
   * free value: each distinct detail is kept until `reset()`.
   */
  readonly detail: string
}

export class Warnings {
  /** Fires once per distinct warning (kind, address, detail), as it is raised. */
  readonly emitted = new Signal<ClientWarning>()

  private readonly seen = new Set<string>()
  private readonly raised: ClientWarning[] = []

  /** Raise a warning. The same kind, address and detail fire only once, so a redraw does not repeat it. */
  warn(w: ClientWarning): void {
    const key = JSON.stringify([w.kind, w.address ?? null, w.detail])
    if (this.seen.has(key)) return
    this.seen.add(key)
    this.raised.push(w)
    this.emitted.fire(w)
  }

  /** Every distinct warning raised so far, oldest first. */
  current(): readonly ClientWarning[] {
    return [...this.raised]
  }

  /**
   * Get every warning: first the ones already raised (a warning from the first
   * snapshot, raised before the client listened, is not lost), then each new
   * one as it is raised. Returns a function that stops the new ones.
   */
  connect(fn: (w: ClientWarning) => void): () => void {
    const stop = this.emitted.connect(fn)
    for (const w of [...this.raised]) {
      try {
        fn(w)
      } catch (e) {
        Signal.onError(e)
      }
    }
    return stop
  }

  /**
   * Forget the warnings raised so far, so they can fire again. The Replica
   * calls this on a full tree resync.
   */
  reset(): void {
    this.seen.clear()
    this.raised.length = 0
  }
}
