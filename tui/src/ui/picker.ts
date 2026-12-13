// The chat picker and plugin pick-lists, with the cursor in the filter.

import type { PickerState } from "../state/app"
import { age, chatTitle } from "../state/picker"
import { type Line, cutTo, span, width } from "../view/text"
import { hint } from "./footer"

/** Rows of a picker. */
const PICKER_ROWS = 10

export function pickerLines(state: PickerState, cwd: string, columns: number, now = Date.now()) {
  const picker = state.picker
  const title = state.kind === "chats" ? "Resume a chat" : state.title
  const lines: Line[] = [[span("• ", { fg: "accent" }), span(title, { bold: true })]]
  const cursor: [number, number] = [2 + width(picker.filter), lines.length]
  lines.push([span("› ", { bold: true }), picker.filter ? span(picker.filter) : span("type to filter", { dim: true })])
  const first = Math.max(0, picker.selected - (PICKER_ROWS - 1))
  const rows = (render: (index: number, on: boolean) => Line) => {
    const visible = picker.visible()
    for (let i = first; i < Math.min(visible.length, first + PICKER_ROWS); i++) lines.push(render(i, i === picker.selected))
    if (visible.length === 0) lines.push(hint(state.kind === "chats" ? "no chats" : "nothing matches"))
  }
  const style = (on: boolean) => (on ? { fg: "accent" as const, bold: true } : undefined)
  if (state.kind === "chats") {
    const visible = state.picker.visible()
    rows((i, on) => {
      const chat = visible[i]!
      const here = chat.cwd.toLowerCase() === cwd.toLowerCase()
      const folder = here ? "here" : [...(chat.cwd.split(/[\\/]/).filter(Boolean).pop() ?? "")].slice(0, 12).join("")
      const lead = `${age(chat.updated_at, now).padStart(4)}  ${folder.padEnd(12)} `
      const room = Math.max(0, columns - 4 - width(lead))
      return [span(on ? "  › " : "    ", style(on)), span(lead, { dim: true }), span(cutTo(chatTitle(chat), room), style(on))]
    })
    lines.push(hint("↑↓ select · ⏎ open · esc close"))
  } else {
    const visible = state.picker.visible()
    rows((i, on) => {
      const option = visible[i]!
      const line: Line = [span(on ? "  › " : "    ", style(on)), span(option.label, style(on))]
      if (option.description) line.push(span(`  ${option.description}`, { dim: true }))
      return line
    })
    lines.push(hint("↑↓ select · ⏎ choose · esc dismiss"))
  }
  return { lines, cursor }
}
