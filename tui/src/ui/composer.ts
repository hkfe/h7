// The input: a rounded box, `›` on the first row, and the cursor in it.
//
//   ╭──────────────────────────────╮
//   │ › Ask anything…              │
//   ╰──────────────────────────────╯

import type { App } from "../state/app"
import { type Line, span } from "../view/text"
import { box } from "./box"

/** The most rows the input grows to; then it scrolls. */
export const MAX_INPUT_ROWS = 8

/** The input's text rows for `width` columns of text, and the cursor in them. */
export function composerLines(app: App, width: number, rows = MAX_INPUT_ROWS): { lines: Line[]; cursor: [number, number] } {
  const prompt = { fg: "accent" as const, bold: true }
  if (app.composer.isEmpty()) {
    const placeholder = app.editing !== undefined ? "" : app.cards.length > 0 ? "Answer above first" : "Ask anything…"
    return { lines: [[span("› ", prompt), span(placeholder, { fg: "dim" })]], cursor: [2, 0] }
  }
  const { rows: all, cursor } = app.composer.layout(Math.max(1, width - 2))
  const first = Math.max(0, cursor[0] - (rows - 1))
  const lines = all
    .slice(first, first + rows)
    .map((row, i): Line => [span(i + first === 0 ? "› " : "  ", prompt), span(row, { fg: "fg" })])
  return { lines, cursor: [cursor[1] + 2, cursor[0] - first] }
}

/** The input box `columns` wide, at most `rows` text rows; the cursor relative to the box. */
export function inputBox(app: App, columns: number, rows = MAX_INPUT_ROWS): { lines: Line[]; cursor: [number, number] } {
  const input = composerLines(app, Math.max(1, columns - 4), Math.max(1, rows))
  const title = app.editing !== undefined ? [span("Edit the input · enter allow · esc back", { fg: "yellow" })] : undefined
  const border = app.editing !== undefined ? { fg: "yellow" as const } : { fg: "border" as const }
  const lines = box(input.lines, columns, { border, ...(title ? { title } : {}) })
  return { lines, cursor: [2 + input.cursor[0], 1 + input.cursor[1]] }
}
