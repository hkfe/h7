// What the agents' sidebar and page say of one: what it does, its tokens
// and its time, each short enough for a narrow column.

import type { Agent } from "../protocol"
import type { Card } from "../state/cards"
import type { Under } from "../state/swarm"
import { isOver, wasStopped } from "../state/tasks"
import { oneLine } from "../view/unseen"
import { clock } from "../view/words"
import { titleOf } from "./says"

/** `cd <folder> &&` before a command. */
const INTO = /\bcd\s+(?:"[^"]*"|'[^']*'|(?:\\\s|[^\s&;])+)\s*(?:&&|;)\s*/g
/** The home folder at the start of a path, as each system has it, and what stands before the path; the page does not know the user's own. */
const HOME = /(^|[\s"'=(:])(?:(?:\/Users|\/home)\/[^/\s"']+\/|[A-Za-z]:\\Users\\[^\\\s"']+\\)/g
/** What the row of a swarm says itself. */
const FOR_AGENTS = /^Wait(?:ing|s)? for \d+ agents?$/i

/** What an agent does, `Run cargo test`, without the folder it does it in; `cwd`: the thread's. */
export function doing(action: string, cwd = ""): string {
  const said = oneLine(action).replace(INTO, "")
  return (cwd ? said.replaceAll(`${cwd}/`, "").replaceAll(`${cwd}\\`, "") : said).replace(HOME, "$1").trim()
}

/** What `agent` does now, or what came of it; empty when there is nothing to say but its state. */
export function noteOf(agent: Agent, cwd: string | undefined, card?: Card, under?: Under): string {
  if (agent.state === "waiting") {
    if (!card) return "Waits for your answer"
    const asks = card.kind === "question" ? card.questions[0]?.question : card.view?.summary
    return doing(asks || titleOf(card), cwd)
  }
  if (agent.state !== "running") return wasStopped(agent) ? "Stopped" : oneLine(agent.result ?? "").trim()
  if (agent.action) return under && FOR_AGENTS.test(agent.action) ? "" : doing(agent.action, cwd)
  // A workflow does nothing itself.
  return agent.kind === "workflow" ? "" : agent.tools > 0 || under ? "Thinking" : "Starting"
}

/** `900`, `9.1k`, `48k`, `1.2M`; empty for none, which may be not known. */
export function amount(n: number): string {
  if (n === 0) return ""
  if (n < 1000) return String(n)
  if (n < 9950) return `${Number((n / 1000).toFixed(1))}k`
  if (n < 999_500) return `${Math.round(n / 1000)}k`
  return `${n < 9_950_000 ? (n / 1_000_000).toFixed(1) : Math.round(n / 1_000_000)}M`
}

/** How long `agent` has worked, or did; empty while its start, or the end of one that is over, is not known. */
export function lasted(agent: Agent, now: number): string {
  const end = agent.ended_at ?? (isOver(agent) ? undefined : now)
  return end === undefined || agent.started_at === 0 ? "" : span(end - agent.started_at)
}

const HOUR = 3_600_000

/** `9:49`, over an hour `3h 16m`, over a day `2d 1h`. */
export function span(ms: number): string {
  if (ms < HOUR) return clock(ms)
  const hours = Math.floor(ms / HOUR)
  return hours < 24 ? `${hours}h ${Math.floor((ms % HOUR) / 60_000)}m` : `${Math.floor(hours / 24)}d ${hours % 24}h`
}
