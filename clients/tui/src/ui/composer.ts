// The composer: a square box the width of the window, an accent `❯` on the
// first row, the text from the fifth column. On the home screen an empty
// composer says what to do. While a turn runs, an ember light runs along
// its top edge (fast and bright); while only subagents work, slow and faint.
// While a picker is open it holds the picker's filter. The plugins'
// `composer.left` and `composer.right` segments sit on its bottom edge.
//
//   ┌────────────────────────────────────────────────────────┐
//   │ ❯ make hello.py take a name                            │
//   └─ 2 files ─────────────────────────────────── ↵ send ───┘

import type { App } from "../state/app"
import { type Line, type Style, clip, fill, plain, span, width as columnsOf } from "../view/text"
import { barSegments } from "./chrome"
import { glow, resolve } from "../view/motion"
import { hex, mix } from "../view/palette"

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

/** The light along the top edge: its preset (`bead`, or `bead_idle`) and how far in it is; `null` when none runs. */
export function bead(app: App, now: number): { preset: string; t: number } | null {
  if (app.motion.reduced) return null
  const elapsed = app.workingFor(now)
  if (elapsed !== undefined && app.cards.length === 0) return { preset: "bead", t: elapsed }
  if (elapsed === undefined && app.agentsRunning()) return { preset: "bead_idle", t: now }
  return null
}

/** The top edge, `columns` wide, with the light on it at `now`, moving a fraction of a cell each frame. */
function topEdge(app: App, columns: number, now: number): Line {
  const light = bead(app, now)
  if (!light) return [span(`┌${"─".repeat(columns - 2)}┐`, BORDER)]
  const r = resolve(app.motion, { preset: light.preset })
  app.animator.need(0)
  const cycle = r.ms + r.delay
  const phase = light.t % cycle
  // From the left end to the right one, half the light showing at each, then a rest of `delay_ms`.
  const pos = phase < r.ms ? -r.width / 2 + (columns + r.width) * (phase / r.ms) : -2 * r.width
  const base = hex("t4", app.palette) ?? "t4"
  const line: Line = [span("┌", BORDER)]
  let run = ""
  for (let c = 1; c < columns - 1; c++) {
    const g = glow(Math.abs(c - pos), r.width) * r.strength
    if (g <= 0) {
      run += "─"
      continue
    }
    if (run) line.push(span(run, BORDER))
    run = ""
    line.push(span("─", { fg: mix(base, r.to ?? "accent", g, app.palette) }))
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
  return { lines: [top, ...body, bottomEdge(app, columns, border)], cursor: [4 + input.cursor[0], 1 + input.cursor[1]] }
}

/** The bottom edge, `columns` wide: the `composer.left` segments after its corner, the `composer.right` ones before the other, each side in half the room. */
export function bottomEdge(app: App, columns: number, border: Style): Line {
  const half = Math.floor((columns - 10) / 2)
  const left = half > 0 ? barSegments(app, "composer.left", half) : []
  const right = half > 0 ? barSegments(app, "composer.right", half) : []
  if (left.length === 0 && right.length === 0) return [span(`└${"─".repeat(columns - 2)}┘`, border)]
  const padded = (segs: Line): Line => (segs.length > 0 ? [span(" "), ...segs, span(" ")] : [])
  const l = padded(left)
  const r = padded(right)
  const dashes = Math.max(0, columns - 6 - columnsOf(plain(l)) - columnsOf(plain(r)))
  return [span("└─", border), ...l, span("─".repeat(dashes), border), ...r, span("───┘", border)]
}
