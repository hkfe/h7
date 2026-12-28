// A live card under each running subagent's Task (or Agent) row: 0.5's
// agents plugin card, built in. While the subagent runs or waits on you
// the card shows its name, how long it has run, what it is doing, its
// tools and tokens, and its todos as a meter; when it ends the card goes
// and the row's own one line (time, tokens, answer) is the record.
//
//   ⠋ Task  audit the parser                        ← the row
//     ╭─ agent 2 · audit ──────────── running 1:05 ─╮
//     │ Reading src/lexer.rs                         │
//     │ 12 tools · 4.1k tokens · todos ▰▰▱ 2/3       │
//     ╰──────────────────────────────────────────────╯

import type { Agent } from "../model"
import type { App } from "../state/app"
import { dur } from "../view/tools"
import type { RowDecor } from "../view/transcript"
import { type Line, span } from "../view/text"
import { box } from "./box"
import { tokens } from "./chrome"

const live = (a: Agent | undefined): a is Agent => a?.state === "running" || a?.state === "waiting"

/** The card's lines for `agent`, `columns` wide, at `now`. */
export function subagentCard(agent: Agent, columns: number, now: number, spinner = "⠋"): Line[] {
  const waiting = agent.state === "waiting"
  const state = waiting ? span("waiting on you", { fg: "accent", bold: true }) : span(`${spinner} running`, { fg: "agent" })
  // A start this window's clock has not reached yet (another clock's) says nothing.
  const ran = agent.started_at > 0 && now >= agent.started_at ? [span(` ${dur(now - agent.started_at)}`, { fg: "t3" })] : []
  const lines: Line[] = [[span(agent.action ?? "working", { fg: agent.action ? "t1" : "t3" })]]
  // The 0.6 tree has no tool count yet (thread.agent_progress): none until it does.
  const spent = agent.tools > 0 ? `${agent.tools} ${agent.tools === 1 ? "tool" : "tools"} · ${tokens(agent.tokens)} tokens` : `${tokens(agent.tokens)} tokens`
  const facts: Line = [span(spent, { fg: "t3" })]
  if (agent.todos.length > 0) {
    const done = agent.todos.filter((t) => t.status === "completed").length
    const meter = agent.todos.map((t) => (t.status === "completed" ? "▰" : "▱")).join("")
    facts.push(span(" · todos ", { fg: "t3" }), span(meter, { fg: "meter_on" }), span(` ${done}/${agent.todos.length}`, { fg: "t3" }))
  }
  lines.push(facts)
  return box(lines, columns, {
    title: [span(`agent ${agent.n}`, { fg: "t3" }), span(" · ", { fg: "t4" }), span(agent.name, { fg: "t1", bold: true })],
    note: [state, ...ran],
    border: { fg: waiting ? "accent" : "agent_rail" },
  })
}

/** Each live subagent's card, under the Task row that started it (the agent's id is the call's). */
export function subagentDecor(app: App, now: number): Map<string, RowDecor> {
  const decor = new Map<string, RowDecor>()
  if (app.agents.size === 0) return decor
  const spinner = app.spinner(now) ?? "⠋"
  for (const item of app.transcript.items) {
    if (item.kind !== "tool") continue
    const agent = app.agents.get(item.tool.id)
    if (!live(agent)) continue
    decor.set(item.tool.id, { below: [(columns) => subagentCard(agent, Math.max(4, columns - 4), now, spinner).map((l) => [span("  "), ...l])], label: [] })
  }
  return decor
}
