// What the open thread waits on, read from its events: approvals and
// questions not yet resolved, cancelled or answered here. Pure functions,
// no DOM: the cards (./cards.tsx) draw what these say.
//
// An approval card shows the tool input exactly as the event carries it.
// `inputParts` lays it out field by field, every key and every value, and
// `visible` makes characters that would draw as nothing (controls, zero
// widths, bidi overrides) show as their code, so no part of the input can
// hide in plain sight.

import type { Agent, ApproveScope, Event, Question } from "../protocol"

export type ApprovalEvent = Extract<Event, { kind: "approval_needed" }>
export type QuestionEvent = Extract<Event, { kind: "question" }>
export type Ask = ApprovalEvent | QuestionEvent

/**
 * The asks still waiting, oldest first; `answered` are the ones this page
 * answered already. As the server folds them (and the TUI draws them): a
 * main-agent ask ends with its turn (`turn_ended`, no `approval_cancelled`
 * follows), a subagent's may outlive it, and `ended` ends them all.
 */
export function pendingAsks(events: readonly Event[], answered: ReadonlySet<string> = new Set()): Ask[] {
  const open = new Map<string, Ask>()
  for (const event of events) {
    if (event.kind === "approval_needed" || event.kind === "question") open.set(event.request_id, event)
    else if (event.kind === "approval_resolved" || event.kind === "approval_cancelled") open.delete(event.request_id)
    else if (event.kind === "turn_ended") {
      for (const [id, ask] of open) if (ask.agent_id === undefined) open.delete(id)
    } else if (event.kind === "ended") open.clear()
  }
  return [...open.values()].filter((ask) => !answered.has(ask.request_id))
}

/**
 * Whether a turn runs: the last `status` event says, as the TUI reads it.
 * The session record is only the snapshot from `session.open` (a live
 * `session_updated` shares the seq of the event before it, so the store
 * keeps the old record), so it is the answer only before any status.
 */
export function busyNow(events: readonly Event[], opened: boolean): boolean {
  for (let i = events.length - 1; i >= 0; i--) {
    const event = events[i]!
    if (event.kind === "status") return event.busy
  }
  return opened
}

/** The agents the thread has seen, by id (who asks, for a subagent's ask). */
export function agentsOf(events: readonly Event[]): Map<string, Agent> {
  const agents = new Map<string, Agent>()
  for (const event of events) if (event.kind === "agent") agents.set(event.agent.id, event.agent)
  return agents
}

export type Answer = "allow" | "always" | "deny"

export interface ApprovalOption {
  /** The whole label as plain text, invisible characters by their code (safe for attributes). */
  label: string
  answer: Answer
  scope?: ApproveScope
  /** For "always": the rule as the server sent it, and where it is kept. The button draws the rule through `visible`, isolated. */
  rule?: string
  where?: string
}

const WHERE: Record<ApproveScope, string> = { session: "for this chat", folder: "in this folder", global: "everywhere" }

/**
 * The answers an approval offers, in order (their keys are their numbers):
 * allow, "always" for each scope the server keeps rules in, deny. A server
 * that names no scopes keeps the rule for the session.
 */
export function approvalOptions(ask: ApprovalEvent): ApprovalOption[] {
  const scopes = (ask.always_scopes ?? ["session"]).filter((s) => s in WHERE)
  const always = ask.always
    ? (["session", "folder", "global"] as const)
        .filter((s) => scopes.includes(s))
        .map((scope) => ({
          label: `Always allow ${shown(ask.always!)} ${WHERE[scope]}`,
          answer: "always" as const,
          scope,
          rule: ask.always!,
          where: WHERE[scope],
        }))
    : []
  return [{ label: "Allow", answer: "allow" }, ...always, { label: "Deny", answer: "deny" }]
}

/** What the card's title says the tool wants to do. */
export function askTitle(tool: string): string {
  switch (tool) {
    case "Bash":
    case "PowerShell":
      return "Run a command"
    case "Edit":
    case "MultiEdit":
    case "NotebookEdit":
      return "Edit a file"
    case "Write":
      return "Write a file"
    case "WebFetch":
      return "Fetch a web page"
    case "WebSearch":
      return "Search the web"
    case "Read":
      return "Read a file"
    default:
      return tool.startsWith("mcp__") ? "Use an MCP tool" : `Use ${tool}`
  }
}

/** One field of the input: its key and its value as text (strings as they are, the rest as JSON). */
export interface InputPart {
  key: string
  text: string
  /** The value is a string (shown as it is) rather than JSON. */
  raw: boolean
}

/** The input as JSON, whole, two-space indented; `undefined` input is `null`. */
export function inputJson(input: unknown): string {
  return JSON.stringify(input ?? null, null, 2) ?? "null"
}

/**
 * The input field by field: an object's every key, in order, with its
 * whole value; anything else as one part, its JSON. Nothing is left out
 * or shortened.
 */
export function inputParts(input: unknown): InputPart[] {
  if (input !== null && typeof input === "object" && !Array.isArray(input)) {
    return Object.entries(input as Record<string, unknown>).map(([key, value]) =>
      typeof value === "string" ? { key, text: value, raw: true } : { key, text: inputJson(value), raw: false },
    )
  }
  return [{ key: "", text: inputJson(input), raw: false }]
}

/**
 * Characters that draw as nothing or reorder what follows: every control
 * (Cc, carriage return included) but tab and newline, every format
 * character (Cf: zero widths, bidi controls, BOM, tag characters) and
 * every default-ignorable one (variation selectors, Hangul fillers,
 * U+034F, U+17B4/5, ...).
 */
const INVISIBLE = /(?![\t\n])[\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}]/u

/** A piece of text: as it is, or a character shown as its code (`\u202E`). */
export type Segment = { text: string; code?: false } | { text: string; code: true }

/** `text` in segments, every invisible character as its own `code` segment. */
export function visible(text: string): Segment[] {
  const out: Segment[] = []
  let run = ""
  for (const ch of text) {
    if (INVISIBLE.test(ch)) {
      if (run) out.push({ text: run })
      run = ""
      const code = ch.codePointAt(0)!.toString(16).toUpperCase()
      out.push({ text: code.length > 4 ? `\\u{${code}}` : `\\u${code.padStart(4, "0")}`, code: true })
    } else run += ch
  }
  if (run) out.push({ text: run })
  return out
}

/** `text` as plain text with every invisible character written as its code, for attributes and labels. */
export function shown(text: string): string {
  return visible(text)
    .map((seg) => seg.text)
    .join("")
}

/** The answers a question card sends: question text to the chosen labels (or what was typed). */
export function questionAnswers(questions: readonly Question[], chosen: readonly (readonly number[])[], typed: readonly string[]): Record<string, string> {
  const answers: Record<string, string> = {}
  questions.forEach((q, i) => {
    const labels = (chosen[i] ?? [])
      .slice()
      .sort((a, b) => a - b)
      .map((n) => q.options[n]?.label)
      .filter((l): l is string => l !== undefined)
    const other = typed[i]?.trim()
    if (other) labels.push(other)
    if (labels.length > 0) answers[q.question] = labels.join(", ")
  })
  return answers
}
