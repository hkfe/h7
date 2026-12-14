// The chat picker and plugin pick-lists, in the input's place: a dim box
// with the title, the filter (and the cursor in it), and the list.
//
//   ╭──────────────────────────────────────────────╮
//   │ Resume a chat                                │
//   │ > type to filter                             │
//   │                                              │
//   │ ❯ fix login button             here      2m  │
//   │   refactor parser              h7-try    1d  │
//   ╰──────────────────────────────────────────────╯

import type { PickerState } from "../state/app"
import { ago, chatTitle } from "../state/picker"
import { type Line, cutTo, span, width } from "../view/text"
import { box } from "./box"
import type { Popup } from "./popup"

/** Rows of a picker's list, at most. */
const PICKER_ROWS = 10

export function pickerPopup(state: PickerState, cwd: string, columns: number, now = Date.now(), rows = 24): Popup {
  const picker = state.picker
  const inner = Math.max(8, columns - 4)
  const title = state.kind === "chats" ? "Resume a chat" : state.title
  const lines: Line[] = [
    [span(title, { bold: true })],
    [span("> "), picker.filter ? span(picker.filter) : span("type to filter", { fg: "dim" })],
    [],
  ]
  const cursor: [number, number] = [2 + 2 + width(picker.filter), 2]
  const listRows = Math.max(1, Math.min(PICKER_ROWS, rows - 2 - lines.length))
  const first = Math.max(0, picker.selected - (listRows - 1))
  const mark = (on: boolean) => span(on ? "❯ " : "  ", { fg: "accent" })
  const empty = (text: string) => lines.push([span(`  ${text}`, { fg: "dim" })])
  if (state.kind === "chats") {
    const visible = state.picker.visible()
    for (let i = first; i < Math.min(visible.length, first + listRows); i++) {
      const on = i === picker.selected
      const chat = visible[i]!
      const here = chat.cwd.toLowerCase() === cwd.toLowerCase()
      const folder = here ? "here" : [...(chat.cwd.split(/[\\/]/).filter(Boolean).pop() ?? "")].slice(0, 12).join("")
      const when = ago(chat.updated_at, now)
      const room = Math.max(0, inner - 2 - 14 - 11)
      const name = cutTo(chatTitle(chat), room)
      const gap = Math.max(1, inner - 2 - width(name) - 14 - 11)
      lines.push([
        mark(on),
        span(name, on ? { fg: "accent" } : {}),
        span(" ".repeat(gap)),
        span(folder.padEnd(13), { fg: "dim" }),
        span(when.padStart(10), { fg: "dim" }),
      ])
    }
    if (visible.length === 0) empty("no chats")
    return { lines: box(lines, columns), hint: "↑↓ to select · enter to open · esc to cancel", cursor }
  }
  const visible = state.picker.visible()
  for (let i = first; i < Math.min(visible.length, first + listRows); i++) {
    const on = i === picker.selected
    const option = visible[i]!
    const line: Line = [mark(on), span(option.label, on ? { fg: "accent" } : {})]
    if (option.description) line.push(span(`  ${option.description}`, { fg: "dim" }))
    lines.push(line)
  }
  if (visible.length === 0) empty("nothing matches")
  return { lines: box(lines, columns), hint: "↑↓ to select · enter to choose · esc to cancel", cursor }
}
