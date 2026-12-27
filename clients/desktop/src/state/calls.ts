// How a tool call goes when its own result does not say it all: one that
// waits for you, and one that started a subagent in the background.

import type { Agent } from "../protocol"
import { type Bit, cutTo, running, type Tool, toolView } from "../view/tools"
import type { Transcript } from "../view/transcript"
import { oneLine } from "../view/unseen"
import { dur } from "../view/words"
import type { Card } from "./cards"
import { wasStopped } from "./tasks"

/** The backend's tool that asks the user questions. */
const QUESTION_TOOL = "AskUserQuestion"

/**
 * The card each call of `transcript` waits on, by the call's id: the one
 * that names it, and for a Task the one its subagent asks. A card the CLI
 * did not tie to a call names only the newest call of its tool that runs,
 * in the transcript of who asks: `agent`'s, or the main chat's.
 */
export function pendingCalls(cards: readonly Card[], transcript: Transcript, agent?: string): ReadonlyMap<string, Card> {
  const asked = new Map<string, Card>()
  const add = (id: string, card: Card) => {
    if (!asked.has(id)) asked.set(id, card)
  }
  for (const card of cards) {
    if (card.toolUseId !== undefined) add(card.toolUseId, card)
    if (card.agentId !== undefined) add(card.agentId, card)
  }
  for (const card of cards) {
    if (card.toolUseId !== undefined || card.agentId !== agent) continue
    const name = card.kind === "approval" ? card.tool : QUESTION_TOOL
    const newest = transcript.running().findLast((tool) => tool.name === name && !asked.has(tool.id))
    if (newest) asked.set(newest.id, card)
  }
  return asked
}

/**
 * True when the call's result says only that its subagent was started in
 * the background, which works on: the server's own rule (`end` in
 * h7-core's agents.rs).
 */
export function launched(tool: Tool): boolean {
  if (!tool.result || tool.result.isError) return false
  const first = tool.result.output.trimStart().split("\n", 1)[0]!
  if (first.startsWith("Async agent launched")) return true
  const input = tool.input as Record<string, unknown> | null | undefined
  return input?.run_in_background === true && first.toLowerCase().includes("launched")
}

export type CallState = "running" | "waiting" | "done" | "failed" | "interrupted"

/** How `tool` goes; `agent`: the subagent it started; `card`: what it waits on. */
export function callState(tool: Tool, agent: Agent | undefined, card: Card | undefined): CallState {
  if (running(tool)) return card ? "waiting" : "running"
  if (!tool.result) return "interrupted"
  if (tool.result.isError) return "failed"
  if (!agent || !launched(tool)) return "done"
  return card && agent.state === "running" ? "waiting" : agent.state
}

/** What came of a background subagent that ended, in place of the news that it was started. */
export function agentOutcome(agent: Agent): { right: Bit[]; time?: string } {
  const said = oneLine(agent.result ?? "").trim()
  return {
    right: [{ text: said ? cutTo(said, 40) : agent.state, tone: agent.state === "failed" && !wasStopped(agent) ? "err" : "plain" }],
    time: agent.ended_at === undefined ? undefined : dur(agent.ended_at - agent.started_at),
  }
}

/** What a folded batch still does: its subagents in the background; none when all of it is over. */
export function batchAtWork(tools: readonly Tool[], agents: readonly Agent[], asked: ReadonlyMap<string, Card>): { state: "running" | "waiting"; words: string } | undefined {
  const states = tools.map((tool) => callState(tool, agents.find((agent) => agent.id === tool.id), asked.get(tool.id)))
  const count = (state: CallState) => states.filter((s) => s === state).length
  const [waiting, working] = [count("waiting"), count("running")]
  if (waiting + working === 0) return undefined
  const words = [waiting > 0 && `${waiting} waiting for you`, working > 0 && `${working} running`].filter(Boolean).join(", ")
  return { state: waiting > 0 ? "waiting" : "running", words }
}

/** What a call's line names after its verb: of a workflow its name, since its call holds a whole script. */
export const targetOf = (tool: Tool, agent: Agent | undefined): string => (agent?.kind === "workflow" ? oneLine(agent.name) : toolView(tool.name, tool.view).target)
