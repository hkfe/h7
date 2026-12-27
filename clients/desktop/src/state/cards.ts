// What Claude waits on: an approval or questions, shown in turn at the foot
// until answered. ./asks.ts answers them, src/ui/ask.tsx draws them.

import type { ApproveScope, Question, ToolView } from "../protocol"

interface Asked {
  requestId: string
  /** The subagent that asks; none for the main chat. */
  agentId?: string
  /** The tool call it is about: its row says it waits. */
  toolUseId?: string
  /** The server cut what is asked to send it: the card says so. */
  cut?: boolean
  /** When it came; none for one that was in the transcript already. */
  at?: number
}

export type Card =
  | (Asked & {
      kind: "approval"
      tool: string
      input: unknown
      view?: ToolView
      /** The rule "don't ask again" would keep, and where it may be kept (none said: this session only). */
      always?: string
      scopes?: ApproveScope[]
    })
  | (Asked & { kind: "question"; questions: Question[] })

export type Approval = Extract<Card, { kind: "approval" }>
export type Asking = Extract<Card, { kind: "question" }>

const WHERE: Record<ApproveScope, string> = { session: "this session", folder: "in this folder", global: "everywhere" }

/** An answer an approval offers. */
export interface Option {
  label: string
  answer: "yes" | "always" | "no"
  /** Where "always" keeps its rule. */
  scope?: ApproveScope
}

const AGAIN = "Yes, and don't ask again for "

/** The label of `option` around the rule it keeps, which is a command or a path and is drawn as one; none if it keeps none. */
export function ruleIn({ label, answer }: Option, { always }: Approval): [before: string, rule: string, after: string] | undefined {
  return answer === "always" && always ? [AGAIN, always, label.slice(AGAIN.length + always.length)] : undefined
}

/** The options an approval offers, in order: their keys are their numbers. */
export function approvalOptions(card: Approval): Option[] {
  const { always } = card
  // A server that names no scopes keeps the rule for the session only.
  const scopes = card.scopes ?? ["session"]
  return [
    { label: "Yes", answer: "yes" },
    ...(always
      ? (["session", "folder", "global"] as const).filter((s) => scopes.includes(s)).map((scope): Option => ({ label: `${AGAIN}${always} ${WHERE[scope]}`, answer: "always", scope }))
      : []),
    { label: "No, and tell it what to do differently", answer: "no" },
  ]
}
