// The chat picker and plugin pick-lists, with the cursor in the filter.

import type { PickerState } from "../state/app"
import { age, chatTitle } from "../state/picker"
import { type Line, cutTo, span, width } from "../view/text"
import type { Popup } from "./popup"

/** Rows of a picker. */
const PICKER_ROWS = 10

export function pickerPopup(state: PickerState, cwd: string, columns: number, now = Date.now()): Popup {
  const picker = state.picker
  const title = state.kind === "chats" ? "Resume a chat" : state.title
  const lines: Line[] = [[span("› ", { fg: "accent", bold: true }), picker.filter ? span(picker.filter) : span("type to filter", { dim: true })], []]
  const cursor: [number, number] = [2 + width(picker.filter), 0]
  const first = Math.max(0, picker.selected - (PICKER_ROWS - 1))
  const style = (on: boolean) => (on ? { fg: "accent" as const, bold: true } : undefined)
  const empty = (text: string) => lines.push([span(`  ${text}`, { dim: true })])
  if (state.kind === "chats") {
    const visible = state.picker.visible()
    for (let i = first; i < Math.min(visible.length, first + PICKER_ROWS); i++) {
      const on = i === picker.selected
      const chat = visible[i]!
      const here = chat.cwd.toLowerCase() === cwd.toLowerCase()
      const folder = here ? "here" : [...(chat.cwd.split(/[\\/]/).filter(Boolean).pop() ?? "")].slice(0, 12).join("")
      const lead = `${age(chat.updated_at, now).padStart(4)}  ${folder.padEnd(12)} `
      const room = Math.max(0, columns - 2 - width(lead))
      lines.push([span(on ? "› " : "  ", style(on)), span(lead, { dim: true }), span(cutTo(chatTitle(chat), room), style(on))])
    }
    if (visible.length === 0) empty("no chats")
    return { title, lines, hint: "up/down select · enter open · esc close", cursor }
  }
  const visible = state.picker.visible()
  for (let i = first; i < Math.min(visible.length, first + PICKER_ROWS); i++) {
    const on = i === picker.selected
    const option = visible[i]!
    const line: Line = [span(on ? "› " : "  ", style(on)), span(option.label, style(on))]
    if (option.description) line.push(span(`  ${option.description}`, { dim: true }))
    lines.push(line)
  }
  if (visible.length === 0) empty("nothing matches")
  return { title, lines, hint: "up/down select · enter choose · esc dismiss", cursor }
}
