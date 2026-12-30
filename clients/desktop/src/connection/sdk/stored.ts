// The chats Claude Code stored itself, outside H7 (history.list and
// history.read): they are listed beside the threads. The server opens one as
// a thread that goes on with it (history.open); when it cannot, the chat is
// shown to be read, and nothing is sent there.

import { history as historySvc, type Transport } from "@h7/client/gen"

import type { Chat, Event, SessionInfo } from "../../model"
import { ServerError } from "../errors"

/** How many of a chat's last entries are shown. */
export const STORED_ENTRIES = 2000

type Entry = { kind: string; text: string; tool?: string | undefined; isError: boolean }

/** A tool's input: JSON, which the server cuts when it is long. */
function inputOf(text: string): unknown {
  try {
    return JSON.parse(text)
  } catch {
    return { input: text }
  }
}

/** A stored chat's entries as the page's events. They have no ids: a result is of the first call that has none yet. */
export function storedEvents(entries: readonly Entry[]): Event[] {
  const events: Event[] = []
  const waiting: string[] = []
  if (entries.length >= STORED_ENTRIES) events.push({ kind: "notice", text: `Only the last ${STORED_ENTRIES} entries of this chat are shown.`, level: "info" })
  for (const [i, { kind, text, tool, isError }] of entries.entries()) {
    if (kind === "user" || kind === "text") events.push({ kind, text })
    else if (kind === "tool_call") {
      const id = `stored-${i}`
      waiting.push(id)
      events.push({ kind, id, name: tool ?? "", input: inputOf(text) })
    } else if (kind === "tool_result") {
      const id = waiting.shift()
      // Its call is before the entries shown.
      if (id !== undefined) events.push({ kind, id, output: text, is_error: isError })
    } else if (kind === "compacted") events.push({ kind: "notice", text: "The chat was compacted here.", level: "info" })
    else if (kind === "task_ended") events.push({ kind: "notice", text, level: "info" })
  }
  return events
}

export class Stored {
  private readonly history: historySvc.HistoryClient
  /** The chats listed last, by id, and the backend each is of. */
  private known = new Map<string, { chat: Chat; backend: string }>()

  constructor(t: Transport) {
    this.history = new historySvc.HistoryClient(t)
  }

  /** The stored chats but those in `threads`, the chats H7's own threads made. None when the server cannot read them: the threads are listed all the same. */
  async list(threads: ReadonlySet<string>): Promise<Chat[]> {
    const { chats } = await this.history.list({}).catch(() => ({ chats: [] }))
    const known = new Map<string, { chat: Chat; backend: string }>()
    for (const { id, backend, title, cwd, modifiedMs } of chats) {
      if (!threads.has(id)) known.set(id, { chat: { id, title, cwd: cwd ?? "", updated_at: Number(modifiedMs), pinned: false }, backend })
    }
    this.known = known
    return [...known.values()].map(({ chat }) => chat)
  }

  has(id: string): boolean {
    return this.known.has(id)
  }

  /** The thread that goes on with a listed chat; none when the server cannot make one: it is older, or the chat's folder is gone. */
  async thread(id: string): Promise<string | undefined> {
    const one = this.known.get(id)
    if (!one) return undefined
    return this.history.open({ backend: one.backend, id }).then(
      ({ thread }) => thread,
      () => undefined,
    )
  }

  /** A listed chat as a session that does nothing, and what was said in it. */
  async open(id: string): Promise<{ session: SessionInfo; transcript: Event[] }> {
    const one = this.known.get(id)
    if (!one) throw new ServerError("not_found", `no stored chat ${id}`)
    const { entries } = await this.history.read({ backend: one.backend, id, limit: STORED_ENTRIES })
    const { title, cwd, updated_at } = one.chat
    const session: SessionInfo = { session_id: id, chat_id: id, rev: 0, title, cwd, pinned: false, mode: "default", busy: false, waiting: false, dormant: true, attached_clients: 1, since_ms: updated_at }
    return { session, transcript: storedEvents(entries) }
  }
}
