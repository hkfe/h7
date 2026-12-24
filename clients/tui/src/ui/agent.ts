// Inside a subagent: its whole transcript full-screen, read-only. An ember
// header bar says whose it is, an ember rail runs down the left and the
// status line says `agent 4/15`, so it is never mistaken for the main chat.
//
//  ← viewing agent 4/15: fix flaky test · ⠦ running 1:59 · read-only   ◆ 2 waiting   [ ] prev/next   esc to return
// │
// │▌ task from h7  ·  agent 4 of 15
// │▌ parser::tests::nested_arrays fails about 1 run in 20 on CI. Find the cause.
// │
// │● Read crates/parser/src/lexer.rs …………………………………………………… 330 lines  ▸
// ┌─ read-only ─────────────────────────────────────────────────────────────┐
// │ ⠦ it is working; you are watching       [ ] other agents · esc back to the main chat │
// └─────────────────────────────────────────────────────────────────────────┘
//   agent 4/15   main chat idle                          3/14 tasks   │   ⠼ 15 agents

import type { Agent } from "../protocol"
import type { App } from "../state/app"
import { type Line, type Style, clip, fill, plain, span, width, wrap } from "../view/text"
import { clock, statusLine } from "./chrome"
import type { Screen } from "./screen"
import { FALLBACK_MOTION } from "../view/motion"

const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
const HEAD = "head_bg"
const RAIL: Style = { fg: "agent_rail" }

/** An agent's state as a glyph and a word, in its colour; a running one's glyph spins. */
export function stateMark(agent: Agent, _now?: number): { glyph: string; word: string; style: Style; glyphStyle?: Style } {
  switch (agent.state) {
    case "running":
      return {
        glyph: FALLBACK_MOTION.presets.spinner!.frames![0]!,
        word: "running",
        style: { fg: "agent" },
        glyphStyle: { fg: "agent", anim: { preset: "spinner" } },
      }
    case "waiting":
      return { glyph: "◆", word: "waiting", style: { fg: "accent", bold: true } }
    case "done":
      return { glyph: "✓", word: "done", style: { fg: "ok" } }
    default:
      return { glyph: "×", word: "failed", style: { fg: "err" } }
  }
}

/** How long an agent has run, or ran. */
export function agentTime(agent: Agent, now: number): number {
  return Math.max(0, (agent.ended_at ?? now) - agent.started_at)
}

/** The header bar, painted `head_bg` the width of the window. */
function header(app: App, agent: Agent, columns: number, now: number): Line {
  const bg = (fg: string, bold = false): Style => ({ fg, bg: HEAD, ...(bold ? { bold } : {}) })
  const mark = stateMark(agent, now)
  const total = app.agents.size
  const left: Line = [
    span(" ", bg("t1")),
    span("← ", bg("accent")),
    span("viewing ", bg("t1")),
    span(`agent ${agent.n}/${total}: `, bg("agent", true)),
    span(agent.name, bg("t0b", true)),
    span(" · ", bg("t3")),
    span(mark.glyph, { ...(mark.glyphStyle ?? mark.style), bg: HEAD }),
    span(` ${mark.word}`, { ...mark.style, bg: HEAD }),
    span(` ${clock(agentTime(agent, now))}`, bg("t2")),
  ]
  if (agent.state === "running" || agent.state === "waiting") left.push(span(" · ", bg("t3")), span("read-only", bg("t2")))
  const waiting = [...app.agents.values()].filter((a) => a.state === "waiting").length
  const right: Line = [
    ...(waiting > 0 ? [span("◆ ", bg("accent", true)), span(`${waiting} waiting`, bg("accent")), span("   ", bg("t3"))] : []),
    span("[ ]", bg("t1", true)),
    span(" prev/next   ", bg("t3")),
    span("esc", bg("t1", true)),
    span(" to return", bg("t3")),
    span("  ", bg("t3")),
  ]
  const room = Math.max(0, columns - width(plain(right)) - 2)
  let head = clip(left, room)
  if (width(plain(head)) < width(plain(left))) head = [...clip(left, Math.max(0, room - 1)), span("…", bg("t3"))]
  return [...fill(head, columns - width(plain(right)), { bg: HEAD }), ...right]
}

/** The brief: what h7 asked the agent to do, on its band. */
function brief(app: App, agent: Agent, columns: number): Line[] {
  const band = (row: Line): Line => fill(clip(row, columns - 1), columns - 1, { bg: "agent_band" })
  const mark = span("▌", { fg: "agent", bg: "agent_band" })
  const text: Style = { fg: "assistant", bg: "agent_band" }
  const prompt = app.agentBrief(agent.id) || agent.name
  const rows: Line[] = [
    band([mark, span(" ", text), span("task from h7", { fg: "agent", bold: true, bg: "agent_band" }), span(`  ·  agent ${agent.n} of ${app.agents.size}`, { fg: "t3", bg: "agent_band" })]),
  ]
  for (const row of wrap([span(prompt.replace(/\s+/g, " ").trim(), text)], Math.max(8, columns - 10))) rows.push(band([mark, span(" ", text), ...row]))
  return rows
}

/** The read-only notice in the composer's place. */
function notice(agent: Agent, columns: number, now: number): Line[] {
  const mark = stateMark(agent, now)
  const say = {
    running: "it is working; you are watching",
    waiting: "it is waiting for you: answer it from the main chat",
    done: "it has finished",
    failed: "it failed; the main agent has been told",
  }[agent.state]
  const keys: Line = [span("[ ]", T2), span(" other agents · ", T3), span("esc", T2), span(" back to the main chat", T3)]
  const inner = columns - 4
  const left: Line = [span(mark.glyph, mark.glyphStyle ?? mark.style), span(" ", T1), span(say, T2)]
  const gap = Math.max(1, inner - width(plain(left)) - width(plain(keys)))
  const label: Line = [span("─ ", T4), span("read-only", T2), span(" ", T4)]
  return [
    [span("┌", T4), ...label, span("─".repeat(Math.max(0, columns - 2 - width(plain(label)))), T4), span("┐", T4)],
    [span("│ ", T4), ...clip([...left, span(" ".repeat(gap)), ...keys], inner), span(" │", T4)],
    [span(`└${"─".repeat(columns - 2)}┘`, T4)],
  ]
}

/** The agent view, `columns` by `rows`. */
export function agentScreen(app: App, agent: Agent, columns: number, rows: number, now: number): Screen {
  columns = Math.max(20, columns)
  const top = [header(app, agent, columns, now)]
  const bottom = [...notice(agent, columns, now), agentStatus(app, agent, columns)]
  const height = Math.max(0, rows - top.length - bottom.length)
  const transcript = app.agentTranscript(agent.id)
  const body = transcript.rows(columns - 1, {
    expanded: (i) => app.agentExpanded.has(i),
    spinner: agent.state === "running" ? app.spin(now) : undefined,
    now,
  })
  // The transcript starts in the second column: the rail takes the first.
  const lines: Line[] = [[], ...brief(app, agent, columns), [], ...body.lines.map((l) => (l[0]?.text === " " ? l.slice(1) : l)), []]
  const owners: (number | string | undefined)[] = [undefined, ...brief(app, agent, columns).map(() => undefined), undefined, ...body.owners, undefined]
  const first = app.agentScroll.window(lines.length, height)
  const chat: Line[] = []
  const shown: (number | string | undefined)[] = []
  for (let i = 0; i < height; i++) {
    chat.push([span("│", RAIL), ...(lines[first + i] ?? [])])
    shown.push(owners[first + i])
  }
  return { columns, rows, top, chat, chatTop: top.length, owners: shown, overlay: [], bottom, cursor: undefined }
}

/** The status line inside an agent: which agent, and whether the main chat works. */
function agentStatus(app: App, agent: Agent, columns: number): Line {
  return statusLine(app, columns, [
    span(`agent ${agent.n}/${app.agents.size}`, { fg: "agent", bold: true }),
    span("   ", T4),
    span("main chat ", T3),
    span(app.session?.busy ? "working" : "idle", T2),
  ])
}
