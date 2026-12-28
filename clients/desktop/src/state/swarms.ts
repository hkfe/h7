// Which threads and chats are swarms: those this app has seen subagents in.
// The server says it of none, so the page keeps their chat ids for the next
// start. A thread without a chat yet is known by its own id until it has one.

import type { SessionInfo } from "../protocol"
import { Watch } from "./watch"

/** What a thread or chat is known by. */
export type Known = Partial<Pick<SessionInfo, "session_id" | "chat_id" | "aliases">>

const KEPT = "h7.swarms"

/** The most chat ids kept: the oldest go. */
const MOST = 200

export class Swarms {
  /** Another thread or chat is a swarm. */
  readonly watch = new Watch()
  /** By chat id, the one seen last at the end. */
  private chats: ReadonlySet<string> = new Set(stored())
  private readonly sessions = new Set<string>()

  has({ session_id, chat_id, aliases }: Known): boolean {
    if (session_id !== undefined && this.sessions.has(session_id)) return true
    return (chat_id !== undefined && this.chats.has(chat_id)) || aliases?.some((id) => this.chats.has(id)) === true
  }

  /** Subagents were seen in `info`. */
  saw(info: Known) {
    const known = this.has(info)
    const { session_id, chat_id } = info
    if (session_id !== undefined) this.sessions.add(session_id)
    if (chat_id !== undefined && [...this.chats].at(-1) !== chat_id) this.keep([chat_id])
    if (!known && this.has(info)) this.watch.changed()
  }

  /** The threads changed: a swarm that has its chat only now, or another one, is known by that too. */
  follow(threads: readonly Known[]) {
    const fresh = threads.flatMap((info) => (info.chat_id !== undefined && !this.chats.has(info.chat_id) && this.has(info) ? [info.chat_id] : []))
    if (fresh.length > 0) this.keep(fresh)
  }

  /** Takes the place of `old`, whose connection is gone for good. */
  takeOver(old: Swarms) {
    for (const id of old.sessions) this.sessions.add(id)
    this.keep([...old.chats])
    this.watch.changed()
  }

  /** With those another window kept meanwhile. */
  private keep(ids: readonly string[]) {
    const all = new Set([...stored(), ...this.chats])
    for (const id of ids) {
      all.delete(id)
      all.add(id)
    }
    const kept = [...all].slice(-MOST)
    this.chats = new Set(kept)
    try {
      globalThis.localStorage?.setItem(KEPT, JSON.stringify(kept))
    } catch {
      // Not kept for the next start: this window still knows them.
    }
  }
}

/** The chat ids kept from before; none if they cannot be read. */
function stored(): string[] {
  try {
    const ids: unknown = JSON.parse(globalThis.localStorage?.getItem(KEPT) ?? "[]")
    return Array.isArray(ids) ? ids.filter((id) => typeof id === "string").slice(-MOST) : []
  } catch {
    return []
  }
}
