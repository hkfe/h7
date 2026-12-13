// The input's rows, `>` on the first, and the cursor in them.

import type { App } from "../state/app"
import { type Line, span } from "../view/text"

/** The most rows the input grows to; then it scrolls. */
export const MAX_INPUT_ROWS = 8

export function composerLines(app: App, width: number): { lines: Line[]; cursor: [number, number] } {
  const prompt = { fg: "accent" as const, bold: true }
  if (app.composer.isEmpty()) {
    const placeholder = app.editing !== undefined ? "" : app.cards.length > 0 ? "Answer above first" : "Ask anything, or type / for commands"
    return { lines: [[span("> ", prompt), span(placeholder, { dim: true })]], cursor: [2, 0] }
  }
  const { rows, cursor } = app.composer.layout(Math.max(1, width - 2))
  const first = Math.max(0, cursor[0] - (MAX_INPUT_ROWS - 1))
  const lines = rows
    .slice(first, first + MAX_INPUT_ROWS)
    .map((row, i): Line => [span(i + first === 0 ? "> " : "  ", prompt), span(row)])
  return { lines, cursor: [cursor[1] + 2, cursor[0] - first] }
}
