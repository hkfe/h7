// Prompts over the replica, and answering them (client parity design
// section 3). The gateway owns every rule and all wording: the question, the
// choices, the status, and whether an answer is taken. The SDK writes no text
// and adds no rule of its own; it only skips sending to a prompt the replica
// already shows as closed, which the server itself wrote.

import type { Replica } from "../replica/replica.js"
import type { H7Client } from "./client.js"
import type { Choosable, ListChoice } from "./form.js"
import { list, type Prop, str } from "./tolerant.js"

/**
 * The status of a prompt that can still be answered. The server sets the
 * statuses in server/gateway/src/kinds.rs ("open", then answered, timed_out or
 * cancelled); the schema does not list them yet.
 */
export const PROMPT_OPEN = "open"

/** A Prompt node as the server wrote it. */
export interface PromptState {
  readonly address: string
  readonly question: string
  /** The server's choices, in its order; empty when the prompt takes free text. */
  readonly choices: readonly string[]
  /** A machine status, not wording: "open", then the outcome the server sets. */
  readonly status: string
  /** When the prompt times out, in unix ms; 0 when it has no deadline. */
  readonly deadlineMs: number
  readonly answer: string
  readonly answeredBy: string
  /** True when status is "open". */
  readonly open: boolean
  /**
   * The choices in the shape ChoiceList takes, for clients that draw a picker.
   * `id` is the prompt address; pass the chosen value to answerPrompt. Never
   * send it through OptionForm, saveSettings or the catalog: a prompt is not a
   * catalog Option. Each label is the server's choice text. `enabled` is made
   * by the SDK from `open`; there is no `reason`, as the server sends no
   * wording for a closed prompt.
   */
  readonly choosable: Choosable
}

export type AnswerResult =
  | { readonly kind: "answered" }
  /**
   * The server did not take the answer: the prompt is closed for every client.
   * `code`, `message` and `next` are the server's (h7/prompt_answered,
   * h7/prompt_expired or h7/prompt_unknown); show the message as it is.
   */
  | { readonly kind: "lost"; readonly code: string; readonly message: string; readonly next: string }
  /** Not sent: the replica shows the prompt with this status, which is not open. */
  | { readonly kind: "not_open"; readonly status: string }

/** A u64 prop: a number, or a bigint past 2^53 clamped to the largest safe number. */
function u64(p: Prop | undefined): number {
  if (typeof p === "number" && Number.isFinite(p) && p >= 0) return p
  if (typeof p === "bigint" && p >= 0n) return p > BigInt(Number.MAX_SAFE_INTEGER) ? Number.MAX_SAFE_INTEGER : Number(p)
  return 0
}

function strings(p: Prop | undefined): string[] {
  return list(p).filter((s): s is string => typeof s === "string")
}

function choosableOf(address: string, choices: readonly string[], open: boolean, answer: string): Choosable {
  const rows: ListChoice[] = choices.map((s) => ({ value: s, label: s, help: "" }))
  return { id: address, enabled: open, choices: rows, ...(answer !== "" ? { value: answer } : {}) }
}

/** The Prompt node at `address`, or undefined when the replica has none. */
export function promptView(replica: Replica, address: string): PromptState | undefined {
  const node = replica.node(address)
  if (!node || node.type !== "Prompt") return undefined
  const p = node.props
  const choices = strings(p.get("choices"))
  const status = str(p.get("status"))
  const answer = str(p.get("answer"))
  const open = status === PROMPT_OPEN
  return {
    address,
    question: str(p.get("question")),
    choices,
    status,
    deadlineMs: u64(p.get("deadline_ms")),
    answer,
    answeredBy: str(p.get("answered_by")),
    open,
    choosable: choosableOf(address, choices, open, answer),
  }
}

function within(address: string, under: string): boolean {
  const base = under.endsWith("/") ? under.slice(0, -1) : under
  return address === base || address.startsWith(`${base}/`)
}

/** The open prompts in the replica, under `under` (a thread address, say) when given, in replica order. */
export function openPrompts(replica: Replica, under?: string): PromptState[] {
  const out: PromptState[] = []
  for (const node of replica.ofType("Prompt")) {
    if (under !== undefined && !within(node.address, under)) continue
    const view = promptView(replica, node.address)
    if (view?.open) out.push(view)
  }
  return out
}

/**
 * Answers the prompt at `prompt`; the server decides. Nothing is sent only
 * when the replica holds the prompt with a status that is not open. A prompt
 * the replica does not hold (not covered, or not ready yet) is sent, and the
 * server answers. Any error other than "closed for every client" is the
 * server's H7Error, thrown.
 */
export async function answerPrompt(client: H7Client, replica: Replica, prompt: string, answer: string): Promise<AnswerResult> {
  const view = promptView(replica, prompt)
  if (view && !view.open) return { kind: "not_open", status: view.status }
  const out = await client.answerPrompt(prompt, answer)
  if (out.won) return { kind: "answered" }
  return { kind: "lost", code: out.code, message: out.message, next: out.next }
}
