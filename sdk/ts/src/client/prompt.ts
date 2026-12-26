// Prompts over the replica, and answering them (client parity design
// section 3). A Prompt node is shown as one catalog Option, so clients draw
// it with the same picker and form as every other choice. All wording is the
// server's: the question, the choices and the status. The SDK writes no text.

import { create } from "@bufbuild/protobuf"

import { type Option, OptionKind, OptionSchema } from "../gen/pb/h7/svc/catalog_pb.js"
import type { Replica } from "../replica/replica.js"
import type { H7Client } from "./client.js"
import { list, type Prop, str } from "./tolerant.js"

/** The status of a prompt that can still be answered. */
export const PROMPT_OPEN = "open"

/** A Prompt node as the server wrote it, plus the Option clients draw. */
export interface PromptState {
  readonly address: string
  readonly question: string
  readonly choices: readonly string[]
  /** "open", then the outcome the server sets (answered, timed_out, cancelled, ...). */
  readonly status: string
  /** When the prompt times out, in unix ms; 0 when it has no deadline. */
  readonly deadlineMs: number
  readonly answer: string
  readonly answeredBy: string
  /** True when status is "open". */
  readonly open: boolean
  /**
   * The prompt as one Option: kind choice (one Choice per server choice) when
   * the prompt has choices, else kind text. Enabled only while open; when not,
   * the reason is the server's status.
   */
  readonly option: Option
}

export type AnswerResult =
  | { readonly kind: "answered" }
  /** Someone answered first, or the prompt expired. `status` is the replica's, when it has the node. */
  | { readonly kind: "lost"; readonly status?: string }
  /** Not sent: the replica has no such prompt, or its status is not open. */
  | { readonly kind: "not_open"; readonly status?: string }
  /** Not sent: the prompt has choices and the answer is not one of them. */
  | { readonly kind: "not_a_choice" }

/** A u64 prop: a number, or a bigint past 2^53 clamped to the largest safe number. */
function u64(p: Prop | undefined): number {
  if (typeof p === "number" && Number.isFinite(p) && p >= 0) return p
  if (typeof p === "bigint" && p >= 0n) return p > BigInt(Number.MAX_SAFE_INTEGER) ? Number.MAX_SAFE_INTEGER : Number(p)
  return 0
}

function strings(p: Prop | undefined): string[] {
  return list(p).filter((s): s is string => typeof s === "string")
}

function optionOf(address: string, question: string, choices: readonly string[], status: string, answer: string): Option {
  const open = status === PROMPT_OPEN
  return create(OptionSchema, {
    id: address,
    label: question,
    help: "",
    kind: choices.length > 0 ? OptionKind.CHOICE : OptionKind.TEXT,
    choices: choices.map((s) => ({ value: s, label: s, help: "" })),
    ...(answer !== "" ? { value: answer } : {}),
    enabled: open,
    ...(open ? {} : { reason: status }),
    source: "",
  })
}

/** The Prompt node at `address`, or undefined when the replica has none. */
export function promptView(replica: Replica, address: string): PromptState | undefined {
  const node = replica.node(address)
  if (!node || node.type !== "Prompt") return undefined
  const p = node.props
  const question = str(p.get("question"))
  const choices = strings(p.get("choices"))
  const status = str(p.get("status"))
  const answer = str(p.get("answer"))
  return {
    address,
    question,
    choices,
    status,
    deadlineMs: u64(p.get("deadline_ms")),
    answer,
    answeredBy: str(p.get("answered_by")),
    open: status === PROMPT_OPEN,
    option: optionOf(address, question, choices, status, answer),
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
 * Answers the prompt at `prompt`. Checks the replica first and sends nothing
 * when the prompt is not open or the answer is not one of its choices. Any
 * other failure is the server's H7Error, rethrown.
 */
export async function answerPrompt(client: H7Client, replica: Replica, prompt: string, answer: string): Promise<AnswerResult> {
  const view = promptView(replica, prompt)
  if (!view) return { kind: "not_open" }
  if (!view.open) return { kind: "not_open", status: view.status }
  if (view.choices.length > 0 && !view.choices.includes(answer)) return { kind: "not_a_choice" }
  // H7Client maps "answered first" and "expired" to false; other errors pass through.
  if (await client.answerPrompt(prompt, answer)) return { kind: "answered" }
  const after = promptView(replica, prompt)
  return after ? { kind: "lost", status: after.status } : { kind: "lost" }
}
