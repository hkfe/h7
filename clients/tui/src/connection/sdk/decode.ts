// Log entries as the TUI's events (Plan 12 Task 12). A thread.<kind> entry
// is decoded with its generated schema and walked into the v8 Event shape
// (proto field names, enums by name, *_json fields parsed). Only the kinds
// the TUI shows pass; agents, status, title and chips come from tree nodes.
// A notice with a code is drawn through present() (error codes spec 10.1).

import { type DescField, type DescMessage, fromBinary, type Message } from "@bufbuild/protobuf"
import { loginOf, problemOf, type ProblemWarnings, routeOf } from "@h7/client"
import * as th from "@h7/client/pb/h7/svc/thread_pb"

import type { Event } from "../../model"
import { shownProblem } from "../problem"
import type { Decoders, LogRecord } from "./types"

type Model = Record<string, unknown>

/** 0.6 kind to v8 kind, only where they differ. */
export const KIND_NAMES: Readonly<Record<string, string>> = {
  session_started: "started",
  user_message: "user",
  approval: "approval_resolved",
  answer: "approval_resolved",
  closed: "ended",
  backend_swapped: "swapped",
}

/** The 0.6 thread kinds the TUI shows. */
export const SHOWN: ReadonlySet<string> = new Set([
  "session_started",
  "text",
  "thinking",
  "tool_call",
  "tool_result",
  "approval_needed",
  "question",
  "approval_cancelled",
  "usage",
  "limits",
  "backend_swapped",
  "route_changed",
  "goal",
  "notice",
  "user_message",
  "approval",
  "answer",
  "turn_ended",
  "closed",
])

const num = (v: unknown) => (typeof v === "bigint" ? Number(v) : v)

function enumName(field: { enum: { values: readonly { number: number; localName: string }[] } }, n: unknown): string | undefined {
  if (typeof n !== "number" || n === 0) return undefined
  return field.enum.values.find((v) => v.number === n)?.localName.toLowerCase()
}

function parseJson(text: string): unknown {
  try {
    return JSON.parse(text)
  } catch {
    return text
  }
}

function valueOf(field: DescField, v: unknown): unknown {
  switch (field.fieldKind) {
    case "scalar":
      return num(v)
    case "enum":
      return enumName(field, v)
    case "message":
      return v === undefined ? undefined : messageToModel(v as Message, field.message)
    case "list": {
      const items = v as readonly unknown[]
      if (field.listKind === "message") return items.map((x) => messageToModel(x as Message, field.message))
      if (field.listKind === "enum") return items.map((x) => enumName(field, x))
      return items.map(num)
    }
    case "map": {
      const out: Model = {}
      for (const [k, x] of Object.entries(v as Record<string, unknown>)) {
        out[k] = field.mapKind === "message" ? messageToModel(x as Message, field.message) : field.mapKind === "enum" ? enumName(field, x) : num(x)
      }
      return out
    }
  }
}

/** A decoded message as a plain object keyed by proto field names. */
export function messageToModel(msg: Message, desc: DescMessage): Model {
  const out: Model = {}
  const m = msg as unknown as Record<string, unknown>
  for (const field of desc.fields) {
    const raw = m[field.localName]
    if (field.fieldKind === "scalar" && field.name.endsWith("_json")) {
      if (typeof raw === "string" && raw !== "") out[field.name.slice(0, -5)] = parseJson(raw)
      continue
    }
    const v = valueOf(field, raw)
    if (v !== undefined) out[field.name] = v
  }
  return out
}

const schemas = th as unknown as Record<string, DescMessage | undefined>

const pascal = (k: string) => k.replace(/(^|_)([a-z])/g, (_, __, c: string) => c.toUpperCase())

/** Where a 0.6 event's fields do not map one to one onto the v8 Event. */
const ADAPT: Record<string, (m: Model, e: LogRecord) => Model> = {
  // v8 needs an id per thinking block; 0.6 logs none.
  thinking: (m, e) => ({ ...m, id: `th-${e.seq}` }),
  // v8 notice.level is required; 0.6 leaves an unset level out.
  notice: (m) => ({ ...m, level: m.level ?? "info" }),
  turn_ended: (m) => {
    const usage = m.usage as Model | undefined
    return {
      kind: m.kind,
      usage: usage?.raw ?? usage ?? {},
      cost_usd: m.cost_usd ?? 0,
      duration_ms: m.duration_ms ?? 0,
      context_used: m.context_tokens ?? 0,
      context_window: m.context_window ?? 0,
      is_error: m.status === "failed",
    }
  },
}

/** A change of session is what the window follows: another login, or a new chat on the same one. */
function moved(e: th.RouteChangedEvent): Event[] {
  const [from, to] = [routeOf(e.from), routeOf(e.route)]
  if (e.kind !== th.RouteChange.SESSION || !to) return []
  return [{ kind: "swapped", from: from ? loginOf(from) : "", backend: loginOf(to) } as unknown as Event]
}

/** A notice with a code as the TUI draws a problem: its words, level and key hints; undefined when it has no code. */
export function codedNotice(n: th.NoticeEvent, warnings?: ProblemWarnings): Event | undefined {
  const code = n.code || n.problem?.code || ""
  if (!code) return undefined
  const carrier = { code, message: n.text, problem: n.problem, ...(n.next === undefined ? {} : { next: n.next }), ...(n.cause === undefined ? {} : { cause: n.cause }) }
  const shown = shownProblem(problemOf(carrier, warnings))
  return { kind: "notice", text: shown.text, level: shown.level, problem: shown.problem }
}

/** The log's decoders; a code this client does not know warns on `warnings` (error codes spec 10.3). */
export function logDecoders(warnings?: ProblemWarnings): Decoders {
  return {
    decode: (entry) => {
      if (!entry.kind.startsWith("thread.")) return []
      const k = entry.kind.slice("thread.".length)
      if (!SHOWN.has(k)) return []
      const desc = schemas[`${pascal(k)}EventSchema`]
      if (desc?.kind !== "message") return []
      try {
        if (k === "route_changed") return moved(fromBinary(th.RouteChangedEventSchema, entry.payload))
        if (k === "notice") {
          const coded = codedNotice(fromBinary(th.NoticeEventSchema, entry.payload), warnings)
          if (coded) return [coded]
        }
        const model = { ...messageToModel(fromBinary(desc, entry.payload), desc), kind: KIND_NAMES[k] ?? k }
        const adapt = ADAPT[k]
        return [(adapt ? adapt(model, entry) : model) as Event]
      } catch {
        return []
      }
    },
  }
}
