// The `/` menu, after Claude Code: a plain list under the input, the
// highlighted command and its description in the accent, the others'
// descriptions dim, and where each comes from on the right.
//
//   /help        Show the keys and the commands                 h7
//   /resume      Open another chat                              h7

import type { App } from "../state/app"
import { tag } from "../state/menu"
import type { Command } from "../protocol"
import { type Line, cutTo, span, width } from "../view/text"

/** Rows of the `/` menu, at most. */
export const MENU_ROWS = 8

export function menuRows(app: App, entries: Command[], columns: number, rows = MENU_ROWS): Line[] {
  rows = Math.max(1, rows)
  const selected = Math.min(app.menuSelected, entries.length - 1)
  const first = Math.max(0, selected - (rows - 1))
  const nameWidth = Math.min(28, Math.max(12, ...entries.map((e) => width(e.name) + 1)))
  return entries.slice(first, first + rows).map((entry, n): Line => {
    const on = first + n === selected
    const name = `/${entry.name}`
    const pad = Math.max(0, nameWidth - width(name)) + 3
    const right = tag(entry, app.commands)
    const room = Math.max(0, columns - (2 + width(name) + pad + width(right) + 3))
    const description = cutTo(entry.description, room)
    const gap = Math.max(1, columns - (2 + width(name) + pad + width(description) + width(right)) - 1)
    return [
      span("  "),
      span(name, on ? { fg: "accent", bold: true } : {}),
      span(" ".repeat(pad)),
      span(description, on ? { fg: "accent" } : { fg: "dim" }),
      span(" ".repeat(gap)),
      span(right, { fg: "dim" }),
    ]
  })
}
