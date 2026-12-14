// The `/` menu: a rounded box over the input, the commands matching what
// is typed, how many in the title, and the keys in the bottom border. The
// highlighted row has an accent `❯` and name; descriptions are dim; where
// each command comes from is on the right (`h7` in the accent).
//
//   ╭─ commands ─────────────────────────────────── 12 ─╮
//   │ ❯ /model      switch the model               h7   │
//   │   /compact    summarise the chat         claude   │
//   ╰───────────────────────── ↑↓ select · tab fill ─╯

import type { App } from "../state/app"
import { tag } from "../state/menu"
import type { Command } from "../protocol"
import { type Line, type Style, cutTo, span, width } from "../view/text"
import { box } from "./box"

/** Rows of the `/` menu, at most. */
export const MENU_ROWS = 8

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }

/** The source tag, `h7` in the accent and the rest dim. */
function tagSpans(text: string): Line {
  if (text === "h7" || text.startsWith("h7 ")) return [span("h7", ACCENT), span(text.slice(2), DIM)]
  return [span(text, DIM)]
}

/** The menu box, `columns` wide, showing at most `rows` commands. */
export function menuBox(app: App, entries: Command[], columns: number, rows = MENU_ROWS): Line[] {
  rows = Math.max(1, rows)
  const inner = Math.max(8, columns - 4)
  const selected = Math.min(app.menuSelected, entries.length - 1)
  const first = Math.max(0, selected - (rows - 1))
  const nameWidth = Math.min(24, Math.max(10, ...entries.map((e) => width(e.name) + 1)))
  const content = entries.slice(first, first + rows).map((entry, n): Line => {
    const on = first + n === selected
    const name = `/${entry.name}`
    const pad = Math.max(1, nameWidth - width(name) + 2)
    const right = tag(entry, app.commands)
    const used = 2 + width(name) + pad
    const room = Math.max(0, inner - used - width(right) - 3)
    const description = cutTo(entry.description, room)
    const gap = Math.max(2, inner - used - width(description) - width(right) - 1)
    return [
      span(on ? "❯ " : "  ", ACCENT),
      span(name, on ? { fg: "accent", bold: true } : {}),
      span(" ".repeat(pad)),
      span(description, DIM),
      span(" ".repeat(gap)),
      ...tagSpans(right),
    ]
  })
  return box(content, columns, {
    title: [span("commands", { bold: true })],
    note: [span(String(entries.length), DIM)],
    footer: [span("↑↓ select · tab fill · enter run", DIM)],
  })
}
