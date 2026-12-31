// The chat picker, the option pickers (a model, effort, mode) and a server's
// question with choices: a rounded box over the input, like the `/` menu.
// What is typed goes in the input and filters the list. An option picker is
// `ui/options`' choice box; a question's choices are drawn as sent:
//
//   ╭─ Deploy? ───────────────────────────────────── 2 ─╮
//   │ ❯ yes                                              │
//   │   no                                               │
//   ╰──────────────── ↑↓ select · enter answer · esc ─╯
//
//   ╭─ chats ─────────────────────────────────────── 4 ─╮
//   │ ~/work/h7 (here)                                   │
//   │ ❯ fix login button                         2m ago  │
//   │ ~/work/h7-try                                      │
//   │   refactor parser                          1d ago  │
//   ╰──────────────── ↑↓ select · enter open · esc cancel ─╯

import type { AccountPick, PickerState, PromptPick } from "../state/app"
import { choiceBox } from "./options"
import { folderKey, folderLabel } from "../state/folders"
import { ago, chatTitle } from "../state/picker"
import { type Line, type Style, cutTo, span, width } from "../view/text"
import { box } from "./box"

/** Rows of a picker's list, at most. */
export const PICKER_ROWS = 8

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }

/** True when `a` and `b` are one folder however each is spelled (see `folderKey`). No folder is none. */
export function sameFolder(a: string, b: string, platform: string = process.platform): boolean {
  return a !== "" && b !== "" && folderKey(a, platform) === folderKey(b, platform)
}

/** The picker box, `columns` wide, showing at most `rows` entries. */
export function pickerBox(state: Exclude<PickerState, AccountPick>, cwd: string, columns: number, now = Date.now(), rows = PICKER_ROWS, home = ""): Line[] {
  if (state.kind === "option") return choiceBox(state.option, columns, rows, state.off, state.routes?.())
  if (state.kind === "pick") return promptBox(state, columns, rows)
  const picker = state.picker
  const inner = Math.max(8, columns - 4)
  const listRows = Math.max(1, Math.min(PICKER_ROWS, rows))
  const mark = (on: boolean) => span(on ? "❯ " : "  ", ACCENT)
  const lines: Line[] = []
  const empty = (text: string) => lines.push([span(`  ${text}`, DIM)])
  const count = picker.visible().length
  const options = (title: string, footer: string) => ({
    title: [span(title, { bold: true })],
    note: [span(String(count), DIM)],
    footer: [span(footer, DIM)],
  })
  const visible = state.picker.visible()
  // Each folder's chats under a heading (the chats come grouped by folder).
  const all: { line: Line; chat?: number }[] = []
  let folder: string | undefined
  for (let i = 0; i < visible.length; i++) {
    const chat = visible[i]!
    if (folder === undefined || folderKey(chat.cwd) !== folder) {
      folder = folderKey(chat.cwd)
      const label = sameFolder(chat.cwd, cwd) ? `${folderLabel(chat.cwd, home)} (here)` : folderLabel(chat.cwd, home)
      all.push({ line: [span(cutTo(label, inner), { fg: "t2", bold: true })] })
    }
    const on = i === picker.selected
    const raw = ago(chat.updated_at, now)
    const when = raw === "now" || raw === "yesterday" ? raw : `${raw} ago`
    const tail = 11
    const pin = chat.pinned ? " · pinned" : ""
    const name = cutTo(chatTitle(chat) || "(untitled)", Math.max(4, inner - 2 - tail - 1 - pin.length))
    const gap = Math.max(1, inner - 2 - width(name) - pin.length - tail)
    all.push({
      chat: i,
      line: [mark(on), span(name, on ? { fg: "accent" } : {}), ...(pin ? [span(pin, DIM)] : []), span(" ".repeat(gap)), span(when.padStart(10), DIM)],
    })
  }
  // The selected chat in sight, with its folder's heading when there is room.
  const at = all.findIndex((r) => r.chat === picker.selected)
  let top = Math.max(0, at - (listRows - 1))
  if (top > 0 && all[top - 1]?.chat === undefined && at - top < listRows - 1) top--
  for (const r of all.slice(top, top + listRows)) lines.push(r.line)
  if (visible.length === 0) empty("no chats")
  return box(lines, columns, options("chats", "↑↓ select · enter open · esc cancel"))
}

/** A server's question: its choices in its order, the highlighted one marked, each one's help beside it. */
function promptBox(state: PromptPick, columns: number, rows: number): Line[] {
  const list = state.list
  // A question answered with text: one line, what is typed or the placeholder.
  if (state.text) {
    const typed = list.filter
    const shown = typed !== "" ? span(cutTo(typed, Math.max(1, columns - 8)), { fg: "t1" }) : span(state.text.placeholder ?? "type the answer", DIM)
    return box([[span("❯ ", ACCENT), shown]], columns, { title: [span(state.title, { bold: true })], footer: [span("enter answer · esc", DIM)] })
  }
  const choices = list.choices
  const listRows = Math.max(1, Math.min(PICKER_ROWS, rows))
  const first = Math.max(0, list.selected - (listRows - 1))
  const labels = Math.min(24, Math.max(0, ...choices.map((c) => width(c.label))))
  const inner = Math.max(8, columns - 4)
  const lines: Line[] = []
  for (let i = first; i < Math.min(choices.length, first + listRows); i++) {
    const on = i === list.selected
    const choice = choices[i]!
    const label = cutTo(choice.label, 24)
    const line: Line = [span(on ? "❯ " : "  ", ACCENT), span(label, on ? { fg: "accent", bold: true } : { fg: "t1" })]
    if (choice.help) line.push(span(" ".repeat(labels - width(label) + 2)), span(cutTo(choice.help, Math.max(0, inner - labels - 4)), { fg: "t3" }))
    lines.push(line)
  }
  return box(lines, columns, {
    title: [span(state.title, { bold: true })],
    note: [span(String(choices.length), DIM)],
    footer: [span("↑↓ select · enter answer · esc", DIM)],
  })
}
