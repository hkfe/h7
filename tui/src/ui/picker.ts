// The chat picker and plugin pick-lists, with the cursor in the filter.

import type { PickerState } from "../state/app"
import { ago, chatTitle } from "../state/picker"
import { type Line, cutTo, span, width } from "../view/text"
import type { Popup } from "./popup"

/** Rows of a picker. */
const PICKER_ROWS = 10

export function pickerPopup(state: PickerState, cwd: string, columns: number, now = Date.now()): Popup {
  const picker = state.picker
  const title = state.kind === "chats" ? "Resume a chat" : state.title
  const lines: Line[] = [
    [span("› ", { fg: "accent", bold: true }), picker.filter ? span(picker.filter, { fg: "fg" }) : span("type to filter", { fg: "dim" })],
    [],
  ]
  const cursor: [number, number] = [2 + width(picker.filter), 0]
  const first = Math.max(0, picker.selected - (PICKER_ROWS - 1))
  const mark = (on: boolean) => span(on ? "› " : "  ", { fg: "accent", bold: true })
  const empty = (text: string) => lines.push([span(`  ${text}`, { fg: "dim" })])
  let selected: number | undefined
  if (state.kind === "chats") {
    const visible = state.picker.visible()
    for (let i = first; i < Math.min(visible.length, first + PICKER_ROWS); i++) {
      const on = i === picker.selected
      if (on) selected = lines.length
      const chat = visible[i]!
      const here = chat.cwd.toLowerCase() === cwd.toLowerCase()
      const folder = here ? "here" : [...(chat.cwd.split(/[\\/]/).filter(Boolean).pop() ?? "")].slice(0, 12).join("")
      const when = ago(chat.updated_at, now)
      const room = Math.max(0, columns - 2 - 14 - 11)
      const name = cutTo(chatTitle(chat), room)
      const gap = Math.max(1, columns - 2 - width(name) - 14 - 11)
      lines.push([
        mark(on),
        span(name, on ? { fg: "fg", bold: true } : { fg: "fg" }),
        span(" ".repeat(gap)),
        span(folder.padEnd(13), { fg: here ? "accent" : "muted" }),
        span(when.padStart(10), { fg: "dim" }),
      ])
    }
    if (visible.length === 0) empty("no chats")
    return { title, lines, selected, hint: "up/down select · enter open · esc close", cursor }
  }
  const visible = state.picker.visible()
  for (let i = first; i < Math.min(visible.length, first + PICKER_ROWS); i++) {
    const on = i === picker.selected
    if (on) selected = lines.length
    const option = visible[i]!
    const line: Line = [mark(on), span(option.label, on ? { fg: "fg", bold: true } : { fg: "fg" })]
    if (option.description) line.push(span(`  ${option.description}`, { fg: "muted" }))
    lines.push(line)
  }
  if (visible.length === 0) empty("nothing matches")
  return { title, lines, selected, hint: "up/down select · enter choose · esc dismiss", cursor }
}
