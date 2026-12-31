// What a chat runs on, as rows in it: the agent, model and account it moved
// to, the move that waits for the turn to end, the history a message
// carried, and a summary made for the way. The SDK's TranscriptReducer
// works them out and words them, for the TUI too
// (clients/tui/src/connection/sdk/server.ts).

import { create } from "@bufbuild/protobuf"
import { type RouteCatalog, routeLabel, type RouteRef, routeRowText, TranscriptReducer, type TranscriptRow } from "@h7/client"
import { LogEntrySchema } from "@h7/client/pb/log_entry_pb"

import type { Event } from "../../model"
import type { LogRecord } from "./types"

/** The kinds that add, change or take away a row. */
const ROWS: ReadonlySet<string> = new Set(["route_requested", "route_changed", "seed_sent", "context_summary", "user_message", "turn_started", "turn_ended"].map((kind) => `thread.${kind}`))
/** All the reducer needs: these, and what says who wrote an answer. It copies its rows for each one it adds, so it gets no others. */
const READ: ReadonlySet<string> = new Set([...ROWS, "thread.created", "thread.text", "thread.model_changed", "thread.backend_swapped"])
/** What a turn that sums up says and does: its row stands for that. What it asks still shows. */
const FOLDED: ReadonlySet<Event["kind"]> = new Set(["text", "thinking", "tool_call", "tool_result", "todos", "notice"])

export class RouteRows {
  private reducer: TranscriptReducer
  /** The rows told, by key, as they were last. */
  private told = new Map<string, string>()
  /** All that wrote an answer, by id, each with the name told of it. */
  private origins = new Map<string, { route: RouteRef; name: string }>()
  private sumsUp = false

  constructor(
    private readonly thread: string,
    private readonly catalog: RouteCatalog,
  ) {
    this.reducer = new TranscriptReducer(thread)
  }

  /** A turn that sums the chat up runs: nothing it says is an answer. */
  get folding(): boolean {
    return this.sumsUp
  }

  /** The log starts again. */
  reset(): void {
    this.reducer = new TranscriptReducer(this.thread)
    this.told.clear()
    this.origins.clear()
    this.sumsUp = false
  }

  /** The catalog changed: what is called something else now. A chat can be open before the catalog came. */
  renamed(): Event[] {
    const out: Event[] = []
    for (const [id, origin] of this.origins) {
      const name = routeLabel(origin.route, this.catalog, this.thread)
      if (name === origin.name) continue
      origin.name = name
      out.push({ kind: "origin", id, name })
    }
    return [...out, ...this.changed(this.reducer.rows())]
  }

  /** The events of `entry`: the decoded ones, each answer with who wrote it, then the rows it changed. */
  add(entry: LogRecord, decoded: Event[]): Event[] {
    if (this.sumsUp) decoded = decoded.filter((event) => !FOLDED.has(event.kind))
    if (!READ.has(entry.kind) || (this.sumsUp && entry.kind === "thread.text")) return decoded
    const { seq, kind, actor, timeMs, payload } = entry
    this.reducer.apply({ reset: false, live: false, entries: [create(LogEntrySchema, { seq, kind, actor, timeMs, payload })] })
    const rows = this.reducer.rows()
    const own = rows.findLast((row) => row.key === `e${seq}`)
    if (kind === "thread.turn_started") this.sumsUp = own?.kind === "summary"
    else if (kind === "thread.turn_ended") this.sumsUp = false
    if (own?.kind === "message" && own.role === "agent" && own.origin) {
      const { origin: route } = own
      const origin = [route.backend, route.model ?? "", route.account ?? ""].join("|")
      const said = decoded.map((event) => (event.kind === "text" ? { ...event, origin } : event))
      if (this.origins.has(origin)) return said
      const name = routeLabel(route, this.catalog, this.thread)
      this.origins.set(origin, { route, name })
      return [{ kind: "origin", id: origin, name }, ...said]
    }
    return ROWS.has(kind) ? [...decoded, ...this.changed(rows)] : decoded
  }

  private changed(rows: readonly TranscriptRow[]): Event[] {
    const out: Event[] = []
    const now = new Set<string>()
    for (const row of rows) {
      const event = this.event(row)
      if (!event) continue
      now.add(event.key)
      const drawn = JSON.stringify(event)
      if (this.told.get(event.key) === drawn) continue
      this.told.set(event.key, drawn)
      out.push(event)
    }
    for (const key of [...this.told.keys()]) {
      if (now.has(key)) continue
      this.told.delete(key)
      out.push({ kind: "route", key, tone: "pending", text: "", gone: true })
    }
    return out
  }

  private event(row: TranscriptRow): Extract<Event, { kind: "route" }> | undefined {
    const text = routeRowText(row, this.catalog, this.thread)
    if (text === undefined) return undefined
    // With its thread: a fork shows the rows of the one it came from too.
    const key = `${this.thread}#${row.key}`
    switch (row.kind) {
      case "route":
      case "seed":
        return { kind: "route", key, tone: row.kind, text }
      case "pending_route":
        return { kind: "route", key, tone: "pending", text }
      case "summary":
        return { kind: "route", key, tone: "summary", text, ...(row.done ? { body: row.text } : {}) }
      default:
        return undefined
    }
  }
}
