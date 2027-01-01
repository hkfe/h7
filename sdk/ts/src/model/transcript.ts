// A thread's log as rows a client draws (contract spec 6.4). Each log entry
// is decoded with the event schema the generated KINDS names for its kind:
// a message, a thought, a tool call with its result, a diff or a notice.
// A kind with no row of its own here shows the summary line the schema
// gives it, as a fallback row; a kind this client does not know at all (a
// newer server's) shows as a fallback row with its kind, and raises an
// `unknown_log_kind` warning. Kinds whose facts other models show (turns,
// usage, agents, titles) give no row.
//
// Text can stream: `delta` grows a streaming row, and the finished text or
// thinking entry takes its place. A message this window sends shows at once
// as a pending row (`pending`); the server's user_message entry replaces it,
// matched by the call's id (LogEntry.cause) or the seq the send replied with.
//
// Routes (routes spec 11): agent rows carry their `origin`, the route that
// wrote them; an entry from before routes takes the route in force at its
// seq. A route change gives a `route` row, a waiting route a `pending_route`
// row kept last until it applies or clears, a seed a `seed` row under the
// next user message, and a summary one `summary` row that folds in the rows
// of the turn that wrote it.

import { type DescMessage, fromBinary } from "@bufbuild/protobuf"

import { KINDS, type KindSpec } from "../gen/kinds.js"
import type {
  BackendSwappedEvent,
  ContextSummaryEvent,
  CreatedEvent,
  FileDiffEvent,
  ModelChangedEvent,
  NoticeEvent as ThreadNoticeEvent,
  RouteChangedEvent,
  RouteRequestedEvent,
  SeedSentEvent,
  TextEvent,
  ThinkingEvent,
  ToolCallEvent,
  ToolResultEvent,
  TurnStartedEvent,
  UserMessageEvent,
} from "../gen/pb/h7/svc/thread_pb.js"
import { SummaryMaker, TurnPurpose } from "../gen/pb/h7/svc/thread_pb.js"
import type { NoticeEvent as TreeNoticeEvent } from "../gen/pb/h7/svc/tree_pb.js"
import type { LogEntry } from "../gen/pb/log_entry_pb.js"
import {
  decodeLevel,
  decodeRouteChange,
  decodeSeedKind,
  decodeSummaryMaker,
  decodeToolKind,
  type LevelName,
  type RouteChangeName,
  type SeedKindName,
  type SummaryMakerName,
  type ToolKindName,
} from "../gen/thread.js"
import { idHex } from "../msgid.js"
import type { LogBatchEvent, LogSub } from "../client/streams.js"
import { Warnings } from "../client/warnings.js"
import { Signal } from "../signal.js"
import { type RouteRef, routeOf, sameRoute } from "./routes.js"

export interface ToolViewRow {
  readonly kind: ToolKindName | "unknown"
  readonly verb: string
  readonly target: string
  readonly summary: string
}

/** Every row has a `key` that stays the same while the row lives (for a client's list diffing). */
export type TranscriptRow =
  | {
      readonly kind: "message"
      readonly key: string
      readonly role: "user" | "agent"
      readonly text: string
      readonly images: number
      readonly seq?: bigint
      /** A message this window sent that the log does not hold yet. */
      readonly pending?: boolean
      /** Agent text still streaming in. */
      readonly streaming?: boolean
      /** The route that wrote an agent message (unset while it streams). */
      readonly origin?: RouteRef
    }
  | { readonly kind: "thought"; readonly key: string; readonly text: string; readonly seq?: bigint; readonly streaming?: boolean; readonly origin?: RouteRef }
  | {
      readonly kind: "tool"
      readonly key: string
      readonly id: string
      readonly name: string
      /** The call's input: parsed JSON, or the raw text when it is not JSON. */
      readonly input: unknown
      readonly view?: ToolViewRow
      readonly output?: string
      readonly error: boolean
      /** Its result came. */
      readonly done: boolean
      readonly seq: bigint
      /** The route that ran it. */
      readonly origin?: RouteRef
    }
  | { readonly kind: "diff"; readonly key: string; readonly path: string; readonly seq: bigint }
  | { readonly kind: "notice"; readonly key: string; readonly level: LevelName | "unknown"; readonly code: string; readonly text: string; readonly next: string; readonly seq: bigint }
  | { readonly kind: "fallback"; readonly key: string; readonly logKind: string; readonly summary: string; readonly seq: bigint }
  /** The thread runs on `route` from here (thread.route_changed). */
  | {
      readonly kind: "route"
      readonly key: string
      readonly route: RouteRef
      readonly from?: RouteRef
      readonly change: RouteChangeName | "unknown"
      /** person, plugin:<name> or server. */
      readonly by: string
      readonly mode?: string
      readonly effort?: string
      readonly seq: bigint
    }
  /** A route waits for the turn to end (thread.route_requested); always the last row. */
  | { readonly kind: "pending_route"; readonly key: string; readonly route: RouteRef; readonly by: string; readonly mode?: string; readonly effort?: string; readonly seq: bigint }
  /** The history the user message above it carried to its route (thread.seed_sent). Turns count from 1, summary turns left out. */
  | {
      readonly kind: "seed"
      readonly key: string
      readonly seed: SeedKindName | "unknown"
      readonly route?: RouteRef
      /** The first and last turn sent; meaningful when turnsSent > 0. */
      readonly firstTurn: number
      readonly lastTurn: number
      readonly turnsSent: number
      readonly turnsLeftOut: number
      readonly imagesSent: number
      /** A summary went first. */
      readonly summary: boolean
      /** H7's estimate. */
      readonly tokens: number
      readonly seq: bigint
    }
  /**
   * A context summary, collapsible. A summary turn's own rows fold into
   * `rows`; `done` once the summary text came (thread.context_summary).
   */
  | {
      readonly kind: "summary"
      readonly key: string
      readonly text: string
      readonly done: boolean
      readonly maker?: SummaryMakerName | "unknown"
      /** The route that wrote it; unset for a cut. */
      readonly madeBy?: RouteRef
      /** The route it was made for. */
      readonly forRoute?: RouteRef
      readonly coversToSeq?: bigint
      /** The last turn it stands for (0 when unknown). */
      readonly throughTurn: number
      readonly rows: readonly TranscriptRow[]
      readonly seq: bigint
    }

/** One todo of a TodoWrite call (Claude's `{ todos: [{ content, status, activeForm }] }`). */
export interface Todo {
  readonly content: string
  readonly status: string
  readonly activeForm?: string
}

/** Kinds whose facts the tree or other models show: no row. */
const QUIET: ReadonlySet<string> = new Set([
  "thread.turn_started",
  "thread.turn_ended",
  "thread.usage",
  "thread.limits",
  "thread.tier",
  "thread.session_started",
  "thread.created",
  "thread.titled",
  "thread.renamed",
  "thread.pinned",
  "thread.context_attached",
  "thread.context_removed",
  "thread.agent_started",
  "thread.agent_reopened",
  "thread.agent_progress",
  "thread.agent_ended",
  "thread.agent_usage",
  "thread.child_spawned",
  "thread.child_done",
  "thread.task_ended",
  "tree.prompt_open",
  "tree.prompt_closed",
  "tree.notice_cleared",
])

const kinds: Readonly<Record<string, KindSpec>> = KINDS

function parseJson(text: string): unknown {
  if (text === "") return undefined
  try {
    return JSON.parse(text)
  } catch {
    return text
  }
}

/** A field of a decoded message as text: an enum as its name, a list joined. */
function fieldText(desc: DescMessage, msg: Record<string, unknown>, name: string): string {
  const field = desc.fields.find((f) => f.name === name)
  if (!field) return ""
  const v = msg[field.localName]
  if (v === undefined || v === null) return ""
  if (field.fieldKind === "enum") return field.enum.values.find((e) => e.number === v)?.localName.toLowerCase() ?? String(v)
  if (Array.isArray(v)) return v.map(String).join(", ")
  if (v instanceof Uint8Array) return ""
  if (typeof v === "object") return ""
  return String(v)
}

/** The kind's summary line with each `{field}` filled from the entry; the bare kind when it cannot be read. */
export function summaryOf(entry: Pick<LogEntry, "kind" | "payload">): string {
  const spec = kinds[entry.kind]
  if (!spec) return entry.kind
  let msg: Record<string, unknown>
  try {
    msg = fromBinary(spec.schema, entry.payload) as unknown as Record<string, unknown>
  } catch {
    return entry.kind
  }
  return spec.summary.replace(/\{([a-z0-9_]+)\}/g, (_, name: string) => fieldText(spec.schema, msg, name))
}

/** The todos a TodoWrite tool row sets; undefined for any other row. */
export function todosOf(row: TranscriptRow): Todo[] | undefined {
  if (row.kind !== "tool" || row.name !== "TodoWrite") return undefined
  const list = (row.input as { todos?: unknown } | null | undefined)?.todos
  if (!Array.isArray(list)) return undefined
  return list.flatMap((t): Todo[] => {
    const o = t as { content?: unknown; status?: unknown; activeForm?: unknown } | null
    if (typeof o?.content !== "string") return []
    return [{ content: o.content, status: typeof o.status === "string" ? o.status : "pending", ...(typeof o.activeForm === "string" ? { activeForm: o.activeForm } : {}) }]
  })
}

/** A message this window sent, shown until the log holds it. */
export interface PendingSend {
  readonly key: string
  /** The id of an envelope the send went out in: the entry it causes carries it. */
  sent(id: Uint8Array): void
  /** The send replied with the entry's seq. */
  settle(seq: bigint): void
  /** The send failed: the pending row goes. */
  drop(): void
}

type Row = TranscriptRow

/**
 * Log entries to rows. Feed it batches (`apply`, or `follow` a LogSub);
 * read `rows()`. `onChange` fires after each change.
 */
export class TranscriptReducer {
  readonly onChange = new Signal<void>()
  readonly warnings: Warnings
  private list: Row[] = []
  private lastSeq = 0n
  private streamN = 0
  private pendingN = 0
  // Pending rows by key: the causes they went out in and the seq they settled on.
  private readonly pendings = new Map<string, { causes: Set<string>; seq?: bigint }>()
  // Seqs of user messages already in the log, and their causes, for a settle that comes after the entry.
  private readonly userSeqs = new Set<bigint>()
  private readonly userCauses = new Set<string>()
  // The route in force: what an entry with no origin of its own came from.
  private current: RouteRef | undefined
  // The waiting route's row, drawn after every other row.
  private waiting: Row | undefined
  private view: { list: readonly Row[]; waiting: Row; rows: readonly Row[] } | undefined
  // Seqs of the turns a person asked for (summary turns are not counted), first first.
  private turnStarts: bigint[] = []
  // The summary row a running summary turn folds its rows into.
  private foldKey: string | undefined
  // A seed waits for the user message it went with.
  private heldSeed: Row | undefined

  /** `sink` gets every warning this reducer raises: pass H7Client.warnings, the one sink. */
  constructor(
    readonly thread: string,
    sink?: Warnings,
  ) {
    this.warnings = new Warnings(sink)
  }

  rows(): readonly Row[] {
    if (!this.waiting) return this.list
    if (this.view?.list !== this.list || this.view.waiting !== this.waiting) this.view = { list: this.list, waiting: this.waiting, rows: [...this.list, this.waiting] }
    return this.view.rows
  }

  /** The todos the thread's last TodoWrite set; empty when none. */
  todos(): Todo[] {
    for (let i = this.list.length - 1; i >= 0; i--) {
      const t = todosOf(this.list[i]!)
      if (t) return t
    }
    return []
  }

  /** Follows a log subscription; returns the function that stops. */
  follow(sub: Pick<LogSub, "batches">): () => void {
    return sub.batches.connect((b) => this.apply(b))
  }

  apply(batch: LogBatchEvent): void {
    if (batch.reset) {
      this.list = this.list.filter((r) => r.kind === "message" && r.pending === true)
      this.lastSeq = 0n
      this.userSeqs.clear()
      this.userCauses.clear()
      this.current = undefined
      this.waiting = undefined
      this.turnStarts = []
      this.foldKey = undefined
      this.heldSeed = undefined
    }
    for (const e of batch.entries) this.add(e)
    this.onChange.fire()
  }

  /** Streamed text of the running turn; the finished entry replaces it. */
  delta(d: { readonly kind: "text" | "thinking"; readonly text: string }): void {
    const rows = this.target
    const last = rows.at(-1)
    const want = d.kind === "text" ? "message" : "thought"
    if (last && last.kind === want && "streaming" in last && last.streaming) {
      this.setTarget([...rows.slice(0, -1), { ...last, text: last.text + d.text }])
    } else {
      const key = `s${++this.streamN}`
      this.setTarget([...rows, d.kind === "text" ? { kind: "message", key, role: "agent", text: d.text, images: 0, streaming: true } : { kind: "thought", key, text: d.text, streaming: true }])
    }
    this.onChange.fire()
  }

  /** Shows a message this window sends, until the log holds it (see `send`). */
  pending(text: string, images = 0): PendingSend {
    const key = `p${++this.pendingN}`
    const state: { causes: Set<string>; seq?: bigint } = { causes: new Set() }
    this.pendings.set(key, state)
    this.list = [...this.list, { kind: "message", key, role: "user", text, images, pending: true }]
    this.onChange.fire()
    return {
      key,
      sent: (id) => {
        const hex = idHex(id)
        if (this.userCauses.has(hex)) this.dropPending(key)
        else state.causes.add(hex)
      },
      settle: (seq) => {
        if (this.userSeqs.has(seq)) this.dropPending(key)
        else state.seq = seq
      },
      drop: () => this.dropPending(key),
    }
  }

  private dropPending(key: string): void {
    if (!this.pendings.delete(key)) return
    this.list = this.list.filter((r) => r.key !== key)
    this.onChange.fire()
  }

  private add(e: LogEntry): void {
    // A batch after a reconnect may repeat entries this reducer has.
    if (e.seq <= this.lastSeq) return
    this.lastSeq = e.seq
    const spec = kinds[e.kind]
    if (!spec) {
      this.warnings.warn({ kind: "unknown_log_kind", address: this.thread, detail: e.kind })
      this.push({ kind: "fallback", key: `e${e.seq}`, logKind: e.kind, summary: e.kind, seq: e.seq })
      return
    }
    let msg: unknown
    try {
      msg = fromBinary(spec.schema, e.payload)
    } catch {
      this.warnings.warn({ kind: "bad_value", address: this.thread, detail: e.kind })
      return
    }
    const key = `e${e.seq}`
    switch (e.kind) {
      case "thread.user_message": {
        const m = msg as UserMessageEvent
        this.userSeqs.add(e.seq)
        const cause = e.cause.length > 0 ? idHex(e.cause) : undefined
        if (cause) this.userCauses.add(cause)
        // Its pending row, if this window sent it, goes in its place.
        for (const [k, p] of this.pendings) {
          if ((cause && p.causes.has(cause)) || p.seq === e.seq) {
            this.pendings.delete(k)
            this.list = this.list.filter((r) => r.key !== k)
            break
          }
        }
        this.push({ kind: "message", key, role: "user", text: m.text, images: m.images, seq: e.seq })
        // The seed it carried shows under it.
        if (this.heldSeed) this.push(this.heldSeed)
        this.heldSeed = undefined
        return
      }
      case "thread.text": {
        const m = msg as TextEvent
        this.finish("message", { kind: "message", key, role: "agent", text: m.text, images: 0, seq: e.seq, ...this.origin(m.origin) })
        return
      }
      case "thread.thinking": {
        const m = msg as ThinkingEvent
        this.finish("thought", { kind: "thought", key, text: m.text, seq: e.seq, ...this.origin(m.origin) })
        return
      }
      case "thread.tool_call": {
        const m = msg as ToolCallEvent
        const view = m.view ? { kind: decodeToolKind(m.view.kind, this.warnings, this.thread), verb: m.view.verb, target: m.view.target, summary: m.view.summary } : undefined
        this.push({ kind: "tool", key, id: m.id, name: m.name, input: parseJson(m.inputJson), ...(view ? { view } : {}), error: false, done: false, seq: e.seq, ...this.origin(m.origin) })
        return
      }
      case "thread.tool_result": {
        const m = msg as ToolResultEvent
        const rows = this.target
        const i = rows.findLastIndex((r) => r.kind === "tool" && r.id === m.id)
        const row = rows[i]
        if (row?.kind === "tool") {
          this.setTarget(rows.with(i, { ...row, output: m.output, error: m.isError, done: true }))
        } else {
          this.push({ kind: "tool", key, id: m.id, name: "", input: undefined, output: m.output, error: m.isError, done: true, seq: e.seq, ...this.origin(m.origin) })
        }
        return
      }
      case "thread.created": {
        const m = msg as CreatedEvent
        this.current = routeOf({ backend: m.backend, ...(m.model === undefined ? {} : { model: m.model }) })
        return
      }
      case "thread.turn_started": {
        const m = msg as TurnStartedEvent
        this.closeFold()
        const route = routeOf(m.route)
        if (m.purpose === TurnPurpose.SUMMARY) {
          // A summary can run on the outgoing route after a route change,
          // so it names its maker but does not move the route in force.
          const madeBy = route ?? this.current
          this.push({ kind: "summary", key, text: "", done: false, ...(madeBy ? { madeBy } : {}), throughTurn: 0, rows: [], seq: e.seq })
          this.foldKey = key
        } else {
          if (route) this.current = route
          this.turnStarts.push(e.seq)
        }
        return
      }
      case "thread.turn_ended":
        this.closeFold()
        return
      case "thread.route_requested": {
        const m = msg as RouteRequestedEvent
        const route = routeOf(m.route)
        // A request for the applied route clears the waiting one.
        this.waiting = !route || sameRoute(route, this.current) ? undefined : { kind: "pending_route", key, route, by: m.by, ...opts(m), seq: e.seq }
        return
      }
      case "thread.route_changed": {
        const m = msg as RouteChangedEvent
        const route = routeOf(m.route)
        const from = routeOf(m.from)
        this.waiting = undefined
        if (!route) return
        this.current = route
        this.push({ kind: "route", key, route, ...(from ? { from } : {}), change: decodeRouteChange(m.kind, this.warnings, this.thread), by: m.by, ...opts(m), seq: e.seq })
        return
      }
      case "thread.seed_sent": {
        const m = msg as SeedSentEvent
        const route = routeOf(m.route)
        this.heldSeed = {
          kind: "seed",
          key,
          seed: decodeSeedKind(m.kind, this.warnings, this.thread),
          ...(route ? { route } : {}),
          firstTurn: 1 + this.turnStarts.filter((s) => s < m.fromSeq).length,
          lastTurn: this.turnStarts.filter((s) => s <= m.toSeq).length,
          turnsSent: m.turnsSent,
          turnsLeftOut: m.turnsLeftOut,
          imagesSent: m.imagesSent,
          summary: m.summarySeq !== undefined,
          tokens: Number(m.tokens),
          seq: e.seq,
        }
        return
      }
      case "thread.context_summary":
        this.summary(msg as ContextSummaryEvent, key, e.seq)
        return
      case "thread.backend_swapped": {
        // An older thread's switch: the route moves, and the schema's line shows it.
        const m = msg as BackendSwappedEvent
        this.current = routeOf({ backend: m.backend, ...(m.model === undefined ? {} : { model: m.model }) })
        break
      }
      case "thread.model_changed": {
        // A model change a backend reported.
        const m = msg as ModelChangedEvent
        // A route change already showed this model: nothing changes.
        if (m.model === this.current?.model) return
        if (this.current && m.model !== "") this.current = { ...this.current, model: m.model }
        break
      }
      case "thread.file_diff":
        this.push({ kind: "diff", key, path: (msg as FileDiffEvent).path, seq: e.seq })
        return
      case "thread.notice": {
        const m = msg as ThreadNoticeEvent
        this.push({ kind: "notice", key, level: decodeLevel(m.level, this.warnings, this.thread), code: m.code ?? "", text: m.text, next: m.next ?? "", seq: e.seq })
        return
      }
      case "tree.notice": {
        const m = msg as TreeNoticeEvent
        this.push({ kind: "notice", key, level: decodeLevel(m.level, this.warnings, this.thread), code: m.code, text: m.message, next: m.next, seq: e.seq })
        return
      }
    }
    if (QUIET.has(e.kind)) return
    this.push({ kind: "fallback", key, logKind: e.kind, summary: summaryOf(e), seq: e.seq })
  }

  /** The entry's own origin, else the route in force at its seq. */
  private origin(o: Parameters<typeof routeOf>[0]): { origin?: RouteRef } {
    const route = routeOf(o) ?? this.current
    return route ? { origin: route } : {}
  }

  /** A context summary fills the summary row still waiting for its text (a summary turn's), else adds one. */
  private summary(m: ContextSummaryEvent, key: string, seq: bigint): void {
    const madeBy = routeOf(m.madeBy)
    const forRoute = routeOf(m.forRoute)
    const fields = {
      text: m.text,
      done: true,
      maker: decodeSummaryMaker(m.maker, this.warnings, this.thread),
      ...(forRoute ? { forRoute } : {}),
      coversToSeq: m.coversToSeq,
      throughTurn: this.turnStarts.filter((s) => s <= m.coversToSeq).length,
    }
    const i = this.list.findLastIndex((r) => r.kind === "summary" && !r.done)
    const row = this.list[i]
    if (row?.kind === "summary") {
      const { madeBy: turnRoute, ...rest } = row
      // A cut has no maker route, even after a summary turn that failed.
      const by = m.maker === SummaryMaker.CUT ? undefined : (madeBy ?? turnRoute)
      this.list = this.list.with(i, { ...rest, ...fields, ...(by ? { madeBy: by } : {}) })
    } else {
      this.list = [...this.list, { kind: "summary", key, ...fields, ...(madeBy ? { madeBy } : {}), rows: [], seq }]
    }
  }

  /** A summary turn ended: its rows stop folding, and text that streamed for it goes (the summary holds it). */
  private closeFold(): void {
    if (this.foldKey === undefined) return
    this.setTarget(this.target.filter((r) => !("streaming" in r && r.streaming === true)))
    this.foldKey = undefined
  }

  /** The rows new entries go to: the open summary row's, else the transcript. */
  private get target(): readonly Row[] {
    if (this.foldKey === undefined) return this.list
    const row = this.list.find((r) => r.key === this.foldKey)
    return row?.kind === "summary" ? row.rows : this.list
  }

  private setTarget(rows: readonly Row[]): void {
    const i = this.foldKey === undefined ? -1 : this.list.findIndex((r) => r.key === this.foldKey)
    const row = this.list[i]
    if (row?.kind === "summary") this.list = this.list.with(i, { ...row, rows })
    else this.list = [...rows]
  }

  /** A finished text or thought takes the place of the streaming row of its kind. */
  private finish(kind: "message" | "thought", row: Row): void {
    const rows = this.target
    const i = rows.findLastIndex((r) => r.kind === kind && "streaming" in r && r.streaming === true)
    if (i >= 0) this.setTarget(rows.with(i, row))
    else this.push(row)
  }

  private push(row: Row): void {
    this.setTarget([...this.target, row])
  }
}

/** The mode and effort a route event names, when set. */
function opts(m: { readonly mode?: string; readonly effort?: string }): { mode?: string; effort?: string } {
  return { ...(m.mode ? { mode: m.mode } : {}), ...(m.effort ? { effort: m.effort } : {}) }
}
