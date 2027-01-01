// Log entries as the page's events (the TUI's rules). A thread.<kind> entry is
// decoded with its generated schema and walked into the shape of an Event
// (proto field names, enums by name, *_json fields parsed). Only the kinds
// the page shows pass; agents, status, title and chips come from tree nodes.

import { type DescField, type DescMessage, fromBinary, type Message } from "@bufbuild/protobuf"
import { problemOf } from "@h7/client"
import * as th from "@h7/client/pb/h7/svc/thread_pb"

import type { Event, Todo } from "../../model"
import { shownProblem } from "../problem"
import type { Decoders, LogRecord } from "./types"

type Model = Record<string, unknown>

/** The log's kind to the Event's, only where they differ. */
export const KIND_NAMES: Readonly<Record<string, string>> = {
  session_started: "started",
  user_message: "user",
  approval: "approval_resolved",
  answer: "approval_resolved",
  closed: "ended",
}

/** The thread kinds the page shows. */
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

/** Where an entry's fields do not map one to one onto the Event's. */
const ADAPT: Record<string, (m: Model, e: LogRecord) => Model> = {
  // An Event needs an id per thinking block; the log has none.
  thinking: (m, e) => ({ ...m, id: `th-${e.seq}` }),
  // A notice's level is required; the log leaves an unset one out.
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

/** The todos a TodoWrite call sets, as Claude Code writes them; none for any other call. */
function todosOf(call: Model): Todo[] | undefined {
  if (call.name !== "TodoWrite") return undefined
  const list = (call.input as { todos?: unknown } | null | undefined)?.todos
  if (!Array.isArray(list)) return undefined
  return list.flatMap((one: { content?: unknown; status?: unknown; activeForm?: unknown } | null): Todo[] => {
    if (typeof one?.content !== "string") return []
    return [{ content: one.content, status: typeof one.status === "string" ? one.status : "pending", ...(typeof one.activeForm === "string" ? { active_form: one.activeForm } : {}) }]
  })
}

/** A notice with a code; none when it has no code, and its words are all there is. */
function codedNotice({ text, next, cause, problem, ...n }: th.NoticeEvent): Event | undefined {
  const code = n.code || problem?.code
  if (!code) return undefined
  return { kind: "notice", ...shownProblem(problemOf({ code, message: text, problem, ...(next === undefined ? {} : { next }), ...(cause === undefined ? {} : { cause }) })) }
}

export function logDecoders(): Decoders {
  return {
    decode: (entry) => {
      if (!entry.kind.startsWith("thread.")) return []
      const k = entry.kind.slice("thread.".length)
      if (!SHOWN.has(k)) return []
      const desc = schemas[`${pascal(k)}EventSchema`]
      if (desc?.kind !== "message") return []
      try {
        const coded = k === "notice" ? codedNotice(fromBinary(th.NoticeEventSchema, entry.payload)) : undefined
        if (coded) return [coded]
        const model = { ...messageToModel(fromBinary(desc, entry.payload), desc), kind: KIND_NAMES[k] ?? k }
        const adapt = ADAPT[k]
        const event = (adapt ? adapt(model, entry) : model) as Event
        const todos = k === "tool_call" ? todosOf(model) : undefined
        return todos ? [event, { kind: "todos", todos }] : [event]
      } catch {
        return []
      }
    },
  }
}
