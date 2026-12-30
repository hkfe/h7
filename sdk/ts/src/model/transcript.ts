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

import { type DescMessage, fromBinary } from "@bufbuild/protobuf"

import { KINDS, type KindSpec } from "../gen/kinds.js"
import type { FileDiffEvent, NoticeEvent as ThreadNoticeEvent, TextEvent, ThinkingEvent, ToolCallEvent, ToolResultEvent, UserMessageEvent } from "../gen/pb/h7/svc/thread_pb.js"
import type { NoticeEvent as TreeNoticeEvent } from "../gen/pb/h7/svc/tree_pb.js"
import type { LogEntry } from "../gen/pb/log_entry_pb.js"
import { decodeLevel, decodeToolKind, type LevelName, type ToolKindName } from "../gen/thread.js"
import { idHex } from "../msgid.js"
import type { LogBatchEvent, LogSub } from "../client/streams.js"
import { Warnings } from "../client/warnings.js"
import { Signal } from "../signal.js"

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
    }
  | { readonly kind: "thought"; readonly key: string; readonly text: string; readonly seq?: bigint; readonly streaming?: boolean }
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
    }
  | { readonly kind: "diff"; readonly key: string; readonly path: string; readonly seq: bigint }
  | { readonly kind: "notice"; readonly key: string; readonly level: LevelName | "unknown"; readonly code: string; readonly text: string; readonly next: string; readonly seq: bigint }
  | { readonly kind: "fallback"; readonly key: string; readonly logKind: string; readonly summary: string; readonly seq: bigint }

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
  readonly warnings = new Warnings()
  private list: Row[] = []
  private lastSeq = 0n
  private streamN = 0
  private pendingN = 0
  // Pending rows by key: the causes they went out in and the seq they settled on.
  private readonly pendings = new Map<string, { causes: Set<string>; seq?: bigint }>()
  // Seqs of user messages already in the log, and their causes, for a settle that comes after the entry.
  private readonly userSeqs = new Set<bigint>()
  private readonly userCauses = new Set<string>()

  constructor(readonly thread: string) {}

  rows(): readonly Row[] {
    return this.list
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
    }
    for (const e of batch.entries) this.add(e)
    this.onChange.fire()
  }

  /** Streamed text of the running turn; the finished entry replaces it. */
  delta(d: { readonly kind: "text" | "thinking"; readonly text: string }): void {
    const last = this.list.at(-1)
    const want = d.kind === "text" ? "message" : "thought"
    if (last && last.kind === want && "streaming" in last && last.streaming) {
      this.list = [...this.list.slice(0, -1), { ...last, text: last.text + d.text }]
    } else {
      const key = `s${++this.streamN}`
      this.list = [...this.list, d.kind === "text" ? { kind: "message", key, role: "agent", text: d.text, images: 0, streaming: true } : { kind: "thought", key, text: d.text, streaming: true }]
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
        return
      }
      case "thread.text":
        this.finish("message", { kind: "message", key, role: "agent", text: (msg as TextEvent).text, images: 0, seq: e.seq })
        return
      case "thread.thinking":
        this.finish("thought", { kind: "thought", key, text: (msg as ThinkingEvent).text, seq: e.seq })
        return
      case "thread.tool_call": {
        const m = msg as ToolCallEvent
        const view = m.view ? { kind: decodeToolKind(m.view.kind, this.warnings, this.thread), verb: m.view.verb, target: m.view.target, summary: m.view.summary } : undefined
        this.push({ kind: "tool", key, id: m.id, name: m.name, input: parseJson(m.inputJson), ...(view ? { view } : {}), error: false, done: false, seq: e.seq })
        return
      }
      case "thread.tool_result": {
        const m = msg as ToolResultEvent
        const i = this.list.findLastIndex((r) => r.kind === "tool" && r.id === m.id)
        const row = this.list[i]
        if (row?.kind === "tool") {
          this.list = this.list.with(i, { ...row, output: m.output, error: m.isError, done: true })
        } else {
          this.push({ kind: "tool", key, id: m.id, name: "", input: undefined, output: m.output, error: m.isError, done: true, seq: e.seq })
        }
        return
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

  /** A finished text or thought takes the place of the streaming row of its kind. */
  private finish(kind: "message" | "thought", row: Row): void {
    const i = this.list.findLastIndex((r) => r.kind === kind && "streaming" in r && r.streaming === true)
    if (i >= 0) this.list = this.list.with(i, row)
    else this.push(row)
  }

  private push(row: Row): void {
    this.list = [...this.list, row]
  }
}
