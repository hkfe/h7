// What Claude waits on: an approval or questions, shown in turn over the
// composer until answered. Which answers each takes; `ui/cards` draws them.

import { alwaysAllowLabel, type PluginToolAsk } from "@h7/client"

import type { ApproveScope, ToolView } from "../model"
import type { Questions } from "./questions"

/** `at` is when the card came. */
export type Card =
  | {
      kind: "approval"
      requestId: string
      tool: string
      input: unknown
      /** What it would do, as the server says it for every backend. */
      view?: ToolView
      always?: string
      scopes?: ApproveScope[]
      agentId?: string
      toolUseId?: string
      cut?: boolean
      at?: number
      /** Allowing a cut input waits on `allow` being typed: what is typed so far, and the answer it gives. */
      confirm?: { typed: string; answer: "yes" | "always"; scope?: ApproveScope }
      /** A plugin tool's call: its H7 name, the rule "always allow this tool" keeps, and its confirm text filled in. */
      plugin?: PluginToolAsk
    }
  | { kind: "questions"; questions: Questions; agentId?: string; toolUseId?: string; at?: number }

/** The request a card answers. */
export const cardId = (card: Card) => (card.kind === "approval" ? card.requestId : card.questions.requestId)

/** An approval card. */
export type Approval = Extract<Card, { kind: "approval" }>

/** True if character `c` answers `card` (or moves its choice): a number, y, n or e; a space ticks a question's option. */
export const answers = (card: Card, c: string) => (card.kind === "approval" ? /^[1-9yne]$/.test(c) : /^[1-9 ]$/.test(c))

/** How an approval is answered: "always" keeps its rule where `scope` says. */
export type ApprovalAnswer = "yes" | "always" | "no"

export const WHERE: Record<ApproveScope, string> = { session: "this session", folder: "in this folder", global: "everywhere" }

/**
 * The rule "don't ask again" keeps: the server's, or for a plugin tool its
 * H7 name (plugin API v3 14.1). A 0.6 server sends no offer with the
 * approval, so the card offers the session for a plugin tool. A hook can
 * take that offer away: the server then refuses the answer and the card
 * comes back with no scopes, so without the option.
 */
export const alwaysRule = (card: Approval) => card.always ?? card.plugin?.rule

/** The options an approval offers, in order: their keys are their numbers. */
export function approvalOptions(card: Approval): { label: string; answer: ApprovalAnswer; scope?: ApproveScope }[] {
  const always = alwaysRule(card)
  // A server that names no scopes keeps the rule for the session only.
  const scopes: ApproveScope[] = (card.scopes ?? ["session"]).filter((s) => s in WHERE)
  // A plugin tool's rule is on the tool, by its H7 name: "always allow this tool".
  const label = (scope: ApproveScope) => (card.plugin ? alwaysAllowLabel(scope) : `Yes, and don't ask again for ${always} ${WHERE[scope]}`)
  return [
    { label: "Yes", answer: "yes" },
    ...(always
      ? (["session", "folder", "global"] as const).filter((s) => scopes.includes(s)).map((scope) => ({ label: label(scope), answer: "always" as const, scope }))
      : []),
    { label: "No, and tell it what to do differently (esc)", answer: "no" },
  ]
}
