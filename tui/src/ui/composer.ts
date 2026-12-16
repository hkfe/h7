// The composer: a square box the width of the window, an accent `❯` on the
// first row, the text from the fifth column. On the home screen an empty
// composer says what to do. While a turn runs, an ember light runs along
// its top edge (fast and bright); while only subagents work, slow and faint.
// While a picker is open it holds the picker's filter.
//
//   ┌────────────────────────────────────────────────────────┐
//   │ ❯ make hello.py take a name                            │
//   └────────────────────────────────────────────────────────┘

import type { App } from "../state/app"
import { type Line, type Style, clip, fill, span, width as columnsOf } from "../view/text"
import { hex, mix } from "./theme"

/** The most rows the composer grows to; then it scrolls. */
export const MAX_INPUT_ROWS = 8

/** The input's prompt. */
export const PROMPT = "❯"

const BORDER: Style = { fg: "t4" }
const ACCENT: Style = { fg: "accent" }
const PLACEHOLDER = "ask h7 to change, explain or run something"

/** The composer's text rows for `width` columns of text, and the cursor in them. */
export function composerLines(app: App, width: number, rows = MAX_INPUT_ROWS): { lines: Line[]; cursor: [number, number] } {
  if (app.picker) {
    const filter = app.picker.picker.filter
    const shown = filter ? span(filter, { fg: "t0" }) : span(app.picker.kind === "chats" ? "type to filter chats" : "type to filter", { fg: "t3" })
    return { lines: [[shown]], cursor: [columnsOf(filter), 0] }
  }
  if (app.composer.isEmpty()) {
    const hint = app.isHome() && app.recentSelected === undefined ? [span(PLACEHOLDER, { fg: "t3" })] : []
    return { lines: [hint], cursor: [0, 0] }
  }
  const { rows: all, cursor } = app.composer.layout(Math.max(1, width))
  const first = Math.max(0, cursor[0] - (rows - 1))
  const lines = all.slice(first, first + rows).map((row): Line => [span(row, { fg: "t0" })])
  return { lines, cursor: [cursor[1], cursor[0] - first] }
}

/** The light along the top edge, `null` when none runs. */
export function bead(app: App, now: number): { speed: number; peak: number; t: number } | null {
  const elapsed = app.workingFor(now)
  if (elapsed !== undefined && app.cards.length === 0) return { speed: 40, peak: 1, t: elapsed }
  if (elapsed === undefined && app.agentsRunning()) return { speed: 85, peak: 0.42, t: now }
  return null
}

/** The top edge, `columns` wide, with the light on it at `now`. */
function topEdge(app: App, columns: number, now: number): Line {
  const light = bead(app, now)
  if (!light) return [span(`┌${"─".repeat(columns - 2)}┐`, BORDER)]
  const span_ = columns - 2
  const pos = 1 + (Math.floor(light.t / light.speed) % (span_ + 30)) - 15
  const base = hex("t4", app.palette) ?? "t4"
  const line: Line = [span("┌", BORDER)]
  let run = ""
  for (let c = 1; c < columns - 1; c++) {
    const d = Math.abs(c - pos)
    if (d >= 12) {
      run += "─"
      continue
    }
    if (run) line.push(span(run, BORDER))
    run = ""
    line.push(span("─", { fg: mix(base, "accent", light.peak * (1 - d / 12) ** 1.6, app.palette) }))
  }
  if (run) line.push(span(run, BORDER))
  line.push(span("┐", BORDER))
  return line
}

/**
 * The composer box `columns` wide, at most `rows` text rows; the cursor
 * relative to the box. `locked` while a box above it waits on the user.
 */
export function inputBox(app: App, columns: number, rows = MAX_INPUT_ROWS, now = app.now(), locked = false): { lines: Line[]; cursor: [number, number] } {
  columns = Math.max(10, columns)
  const inner = columns - 7
  const input = composerLines(app, inner, Math.max(1, rows))
  const border: Style = app.editing !== undefined ? ACCENT : BORDER
  const body = input.lines.map((row, i): Line => [
    span("│ ", border),
    span(i === 0 ? PROMPT : " ", locked ? { fg: "t4" } : ACCENT),
    span(" "),
    ...fill(clip(row, inner), inner),
    span("  │", border),
  ])
  const top = app.editing !== undefined ? [span(`┌${"─".repeat(columns - 2)}┐`, ACCENT)] : topEdge(app, columns, now)
  const bottom = [span(`└${"─".repeat(columns - 2)}┘`, border)]
  return { lines: [top, ...body, bottom], cursor: [4 + input.cursor[0], 1 + input.cursor[1]] }
}
