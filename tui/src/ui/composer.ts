// The input, after Claude Code: a rounded box in dim grey, `>` on the
// first row, and the cursor in it.
//
//   ╭──────────────────────────────╮
//   │ > Try "fix the failing test" │
//   ╰──────────────────────────────╯

import type { App } from "../state/app"
import { type Line, span } from "../view/text"
import { box } from "./box"

/** The most rows the input grows to; then it scrolls. */
export const MAX_INPUT_ROWS = 8

/** What the empty input says. */
export const PLACEHOLDER = 'Try "explain this codebase" or "fix the failing test"'

/** The input's text rows for `width` columns of text, and the cursor in them. */
export function composerLines(app: App, width: number, rows = MAX_INPUT_ROWS): { lines: Line[]; cursor: [number, number] } {
  if (app.composer.isEmpty()) {
    const placeholder = app.editing !== undefined ? "" : PLACEHOLDER
    return { lines: [[span("> "), span(placeholder, { fg: "dim" })]], cursor: [2, 0] }
  }
  const { rows: all, cursor } = app.composer.layout(Math.max(1, width - 2))
  const first = Math.max(0, cursor[0] - (rows - 1))
  const lines = all.slice(first, first + rows).map((row, i): Line => [span(i + first === 0 ? "> " : "  "), span(row)])
  return { lines, cursor: [cursor[1] + 2, cursor[0] - first] }
}

/** The input box `columns` wide, at most `rows` text rows; the cursor relative to the box. */
export function inputBox(app: App, columns: number, rows = MAX_INPUT_ROWS): { lines: Line[]; cursor: [number, number] } {
  const input = composerLines(app, Math.max(1, columns - 4), Math.max(1, rows))
  // Editing an approval's input: the box takes the accent.
  const border = app.editing !== undefined ? { fg: "accent" as const } : { fg: "dim" as const }
  const lines = box(input.lines, columns, { border })
  return { lines, cursor: [2 + input.cursor[0], 1 + input.cursor[1]] }
}
