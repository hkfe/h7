// The rows of the task list (ctrl+t): the thread's todos, each subagent
// under the todo it took, the others under "other agents". It is the agents
// plugin's plan (plugins/agents/src/plan.luau), which the terminal shows.

import type { Agent, Todo } from "../protocol"
import type { Mark } from "./threads"

export type TaskRow =
  | { kind: "todo"; key: string; status: "completed" | "in_progress" | "pending"; text: string }
  | { kind: "others"; key: "others" }
  /** Enter opens its page; the only rows the keys stop at. */
  | { kind: "agent"; key: string; agent: Agent; mark: Mark }

export interface TaskList {
  rows: TaskRow[]
  done: number
  all: number
}

const STATUSES = new Set(["completed", "in_progress"])
const MARKS: Record<Agent["state"], Mark> = { running: "working", waiting: "needs", done: "done", failed: "failed" }

/** One that was stopped, with its thread or the agent over it, did not go wrong: the server says `failed` of it too. */
export function wasStopped(agent: Agent): boolean {
  return agent.state === "failed" && agent.result === "stopped"
}

export function agentMark(agent: Agent): Mark {
  return wasStopped(agent) ? "stopped" : MARKS[agent.state]
}

/** What came of agents that ended: `28 done, 2 failed, 6 stopped`. */
export function endsOf(agents: readonly Agent[]): { done: number; failed: number; stopped: number } {
  const ends = { done: 0, failed: 0, stopped: 0 }
  for (const agent of agents) {
    if (agent.state === "done") ends.done++
    else if (wasStopped(agent)) ends.stopped++
    else if (agent.state === "failed") ends.failed++
  }
  return ends
}

export function endsSay({ done, failed, stopped }: { done: number; failed: number; stopped: number }): string {
  return [done > 0 && `${done} done`, failed > 0 && `${failed} failed`, stopped > 0 && `${stopped} stopped`].filter(Boolean).join(", ")
}

export function taskList(todos: readonly Todo[], agents: readonly Agent[]): TaskList {
  const rows: TaskRow[] = []
  const placed = new Set<string>()
  const agentRow = (agent: Agent): TaskRow => ({ kind: "agent", key: `a:${agent.id}`, agent, mark: agentMark(agent) })
  todos.forEach((todo, i) => {
    const status = STATUSES.has(todo.status) ? (todo.status as "completed" | "in_progress") : "pending"
    rows.push({ kind: "todo", key: `todo:${i + 1}`, status, text: (status === "in_progress" && todo.active_form) || todo.content })
    for (const agent of agents) {
      if (agent.todo !== todo.content || placed.has(agent.id)) continue
      placed.add(agent.id)
      rows.push(agentRow(agent))
    }
  })
  const others = agents.filter((agent) => !placed.has(agent.id))
  if (others.length > 0) rows.push({ kind: "others", key: "others" }, ...others.map(agentRow))
  return { rows, done: todos.filter((todo) => todo.status === "completed").length, all: todos.length }
}
