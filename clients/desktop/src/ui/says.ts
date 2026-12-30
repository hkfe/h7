// What the top bar and the foot say, in words: apart from the drawing so
// that tests can read it.

import type { Agent } from "../protocol"
import type { LinkStatus } from "../state/app"
import type { Mode, ModeChange } from "../state/asks"
import type { Card } from "../state/cards"
import { isOver, wasStopped } from "../state/tasks"
import type { Mark } from "../state/threads"
import { toolView } from "../view/tools"
import { oneLine, revealed } from "../view/unseen"
import { clock } from "../view/words"

export interface Say {
  mark: Mark
  text: string
  /** After it, dim. */
  hint?: string
  /** A button that connects again, by its name. */
  button?: string
}

/** The link while it is down, over a chat that can still be read; none while it is up. `reason`: why it is, or why the user's last try failed; `update`: the version a stopped server waited for. */
export function linkSays(status: LinkStatus, reason: string | undefined, trying = false, update?: string): Say | undefined {
  if (status === "connected") return undefined
  if (trying) return { mark: "working", text: "Connecting to h7-server" }
  switch (status) {
    case "reconnecting":
      return { mark: "working", text: "Reconnecting to h7-server" }
    case "stopped":
      return { mark: "idle", text: "h7-server stopped", hint: reason ?? (update ? `for the update to H7 ${update}: start it once h7 update is done` : "waiting for it to start again"), button: "Start it now" }
    case "gone":
      return { mark: "failed", text: "No connection to h7-server", hint: reason, button: "Try again" }
  }
}

/** `Bash command`, `Edit file`, `Plan`: what kind of thing is asked. */
export function titleOf(card: Card): string {
  if (card.kind === "question") return card.questions.length === 1 ? card.questions[0]!.header || "Question" : "h7 has questions"
  switch (card.tool) {
    case "Bash":
    case "PowerShell":
      return `${card.tool} command`
    case "Edit":
    case "MultiEdit":
      return "Edit file"
    case "Write":
      return "Write file"
    case "ExitPlanMode":
      return "Plan"
    default:
      return toolView(card.tool, card.view).verb || card.tool
  }
}

/**
 * What a screen reader says when Claude stops to wait, or when the server
 * asks whether to trust `folder`, which comes first; empty while neither
 * does. Not the whole card: a command may be long.
 */
export function waitSays(cards: readonly Card[], folder?: string): string {
  if (folder !== undefined) return `H7 asks whether to trust the folder ${revealed(folder)}.`
  const card = cards[0]
  if (!card) return ""
  const more = cards.length > 1 ? `, 1 of ${cards.length}` : ""
  return `Claude waits for you: ${revealed(titleOf(card))}${more}. Answer it in the main chat.`
}

/** What each mode means, in the menu. */
export const MODE_MEANS: Record<Mode, string> = {
  default: "Asks before it changes a file or runs a command",
  plan: "Reads and plans, and changes nothing until you agree",
  acceptEdits: "Changes files in the folder, and runs some commands there, without asking",
  auto: "Most of what it does, commands included, runs without asking",
}

/** Beside the mode: that the system's dialog waits, or why the last change did not come about; else empty. */
export function modeSays({ stage, said }: ModeChange): string {
  if (stage === "dialog") return "Answer in the system's dialog"
  if (stage === "sending" || !said) return ""
  switch (said.kind) {
    case "declined":
      return "You said no: the mode stays as it is."
    case "early":
      return "That was too soon to count: choose it again, and read the dialog."
    case "gone":
      return "This thread is closed: open it again to change the mode."
    // Not `opening`: then the connection is there.
    case "link":
      return "No connection to h7-server: look at the mode once it is back."
    default:
      return said.text
  }
}

/** The line in the foot of a subagent's page. */
export function agentSays(agent: Agent | undefined): Say {
  switch (agent?.state) {
    case "waiting":
      return { mark: "needs", text: "It is waiting for you: answer it in the main chat" }
    case "done":
      return { mark: "done", text: "It has finished" }
    case "failed":
      if (wasStopped(agent)) return { mark: "stopped", text: "It was stopped" }
      return { mark: "failed", text: "It failed; the main agent has been told" }
    default:
      return { mark: "working", text: "It is working; you are watching" }
  }
}

/** Beside a subagent's name: `running 0:52, read-only`, `done, 1:05`. */
export function agentState(agent: Agent, now: number): string {
  // A time is left out while the start, or the end of one that is over, is not known.
  const time = agent.started_at === 0 ? "" : clock((agent.ended_at ?? now) - agent.started_at)
  if (!isOver(agent)) return `${agent.state}${time && ` ${time}`}, read-only`
  return `${wasStopped(agent) ? "stopped" : agent.state}${time && agent.ended_at !== undefined ? `, ${time}` : ""}`
}

/** The end of a long path, `…/work/acme-api`: the page does not know the home folder to write `~`. */
export function shortPath(path: string): string {
  path = oneLine(path)
  const parts = path.split(/[\\/]/).filter(Boolean)
  if (parts.length <= 3) return path
  const by = path.includes("\\") ? "\\" : "/"
  return `…${by}${parts.slice(-2).join(by)}`
}
