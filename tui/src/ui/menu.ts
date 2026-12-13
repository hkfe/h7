// The `/` menu: name, description, and where it comes from on the right.

import type { App } from "../state/app"
import { tag } from "../state/menu"
import type { Command } from "../protocol"
import { cutTo, span, width } from "../view/text"
import type { Popup } from "./popup"

/** Rows of the `/` menu. */
const MENU_ROWS = 8

export function menuPopup(app: App, entries: Command[], columns: number): Popup {
  const selected = Math.min(app.menuSelected, entries.length - 1)
  const first = Math.max(0, selected - (MENU_ROWS - 1))
  const nameWidth = Math.min(28, Math.max(12, ...entries.map((e) => width(e.name) + 1)))
  const lines = entries.slice(first, first + MENU_ROWS).map((entry, n) => {
    const i = first + n
    const on = i === selected
    const name = `/${entry.name}`
    const style = on ? { fg: "accent" as const, bold: true } : undefined
    const pad = Math.max(0, nameWidth - width(name)) + 2
    const right = tag(entry, app.commands)
    const tagStyle = entry.source === "h7" ? { fg: "accent" as const } : { dim: true }
    const room = Math.max(0, columns - (2 + width(name) + pad + width(right) + 3))
    const description = cutTo(entry.description, room)
    const gap = Math.max(1, columns - (2 + width(name) + pad + width(description) + width(right)))
    return [
      span(on ? "› " : "  ", style),
      span(name, style),
      span(" ".repeat(pad)),
      span(description, { dim: true }),
      span(" ".repeat(gap)),
      span(right, tagStyle),
    ]
  })
  const more = entries.length > MENU_ROWS ? ` ${selected + 1}/${entries.length}` : ""
  return { title: `Commands${more}`, lines, hint: "up/down select · tab complete · enter run · esc close" }
}
