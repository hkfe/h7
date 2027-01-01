// The threads the user closed in this app. H7 keeps a closed thread in
// its list as it was, and its tree does not say that it was closed, so the
// page keeps their addresses for the next start: the sidebar has them among
// the archived chats until they are opened, or somebody writes to them.

import type { SessionInfo } from "../model"

const KEPT = "h7.closed"

/** The most kept: the oldest go. */
const MOST = 500

export class Closed {
  /** When each was closed, Unix ms, the last one at the end. */
  private at: ReadonlyMap<string, number> = stored()

  has({ session_id, busy, works, waiting, since_ms }: SessionInfo): boolean {
    const at = this.at.get(session_id)
    return at !== undefined && !busy && !works && !waiting && (since_ms ?? 0) <= at
  }

  add({ session_id, since_ms }: SessionInfo) {
    this.keep((all) => all.set(session_id, Math.max(Date.now(), since_ms ?? 0)))
  }

  /** It is open again. True if it was closed. */
  delete(id: string): boolean {
    if (!this.at.has(id)) return false
    this.keep((all) => all.delete(id))
    return true
  }

  /** With what another window kept meanwhile. */
  private keep(change: (all: Map<string, number>) => void) {
    const all = new Map([...this.at, ...stored()])
    change(all)
    this.at = new Map([...all].slice(-MOST))
    try {
      globalThis.localStorage?.setItem(KEPT, JSON.stringify([...this.at]))
    } catch {
      // Not kept for the next start: this window still knows them.
    }
  }
}

/** Those kept from before; none if they cannot be read. */
function stored(): Map<string, number> {
  try {
    const kept: unknown = JSON.parse(globalThis.localStorage?.getItem(KEPT) ?? "[]")
    const pairs = Array.isArray(kept) ? kept.filter((one): one is [string, number] => Array.isArray(one) && typeof one[0] === "string" && typeof one[1] === "number") : []
    return new Map(pairs.slice(-MOST))
  } catch {
    return new Map()
  }
}
