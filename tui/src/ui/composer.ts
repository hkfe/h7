// The input: a rounded box in dim grey, an accent `❯` on the first row,
// and the cursor in it. While a picker is open it holds the picker's
// filter; while an approval or a question waits it is dimmed.
//
//   ╭──────────────────────────────╮
//   │ ❯ make hello.py take a name  │
//   ╰──────────────────────────────╯

import type { App } from "../state/app"
import { type Line, type Style, span, width as columnsOf } from "../view/text"
import { box } from "./box"

/** The most rows the input grows to; then it scrolls. */
export const MAX_INPUT_ROWS = 8

/** The input's prompt. */
export const PROMPT = "❯ "

const ACCENT: Style = { fg: "accent" }
const DIM: Style = { fg: "dim" }

/** The input's text rows for `width` columns of text, and the cursor in them. */
export function composerLines(app: App, width: number, rows = MAX_INPUT_ROWS, dimmed = false): { lines: Line[]; cursor: [number, number] } {
  const prompt = span(PROMPT, dimmed ? DIM : ACCENT)
  if (app.picker) {
    const filter = app.picker.picker.filter
    const shown = filter ? span(filter) : span(app.picker.kind === "chats" ? "type to filter chats" : "type to filter", DIM)
    return { lines: [[prompt, shown]], cursor: [2 + columnsOf(filter), 0] }
  }
  if (app.composer.isEmpty()) return { lines: [[prompt]], cursor: [2, 0] }
  const { rows: all, cursor } = app.composer.layout(Math.max(1, width - 2))
  const first = Math.max(0, cursor[0] - (rows - 1))
  const style = dimmed ? DIM : undefined
  const lines = all.slice(first, first + rows).map((row, i): Line => [i + first === 0 ? prompt : span("  "), span(row, style)])
  return { lines, cursor: [cursor[1] + 2, cursor[0] - first] }
}

/**
 * The input box `columns` wide, at most `rows` text rows; the cursor
 * relative to the box. `dimmed` while something above it waits on the user.
 */
export function inputBox(app: App, columns: number, rows = MAX_INPUT_ROWS, dimmed = false): { lines: Line[]; cursor: [number, number] } {
  const input = composerLines(app, Math.max(1, columns - 4), Math.max(1, rows), dimmed)
  // Editing an approval's input: the box takes the accent.
  const border: Style = app.editing !== undefined ? ACCENT : DIM
  const lines = box(input.lines, columns, { border })
  return { lines, cursor: [2 + input.cursor[0], 1 + input.cursor[1]] }
}
