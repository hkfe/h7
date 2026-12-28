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
//   │ ❯ fix login button                here    2m ago  │
//   │   refactor parser                 h7-try  1d ago  │
//   ╰──────────────── ↑↓ select · enter open · esc cancel ─╯

import type { PickerState, PromptPick } from "../state/app"
import { choiceBox } from "./options"
import { ago, chatTitle } from "../state/picker"
import { type Line, type Style, cutTo, span, width } from "../view/text"
import { box } from "./box"

/** Rows of a picker's list, at most. */
export const PICKER_ROWS = 8

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }

/**
 * One folder however it is spelled: on Windows `C:/repo/` is `C:\repo`, and
 * a share's `\\host` keeps its two separators; elsewhere only `/` separates.
 * Case does not count on Windows and macOS, as h7-history matches folders.
 * `.` and `..` parts go, as the server tidies a folder. No folder is none.
 */
export function sameFolder(a: string, b: string, platform: string = process.platform): boolean {
  const windows = platform === "win32"
  const caseless = windows || platform === "darwin"
  const spell = (folder: string) => {
    let slashed = windows ? folder.replace(/[\\/]+/g, "/") : folder.replace(/\/+/g, "/")
    if (windows && /^[\\/]{2}[^\\/]/.test(folder)) slashed = `/${slashed}`
    if (caseless) slashed = slashed.toLowerCase()
    slashed = tidy(slashed)
    // A root keeps its separator: `/` is not no folder.
    return /^([a-z]:)?\/$/i.test(slashed) ? slashed : slashed.replace(/\/$/, "")
  }
  return a !== "" && b !== "" && spell(a) === spell(b)
}

/** `slashed` without `.` and `..` parts; `..` at the root stays there. */
function tidy(slashed: string): string {
  const root = /^([a-z]:)?\/*/i.exec(slashed)![0]
  const out: string[] = []
  for (const part of slashed.slice(root.length).split("/")) {
    if (part === "" || part === ".") continue
    if (part !== "..") out.push(part)
    else if (out.length > 0 && out.at(-1) !== "..") out.pop()
    else if (root === "") out.push(part)
  }
  return root + out.join("/") || "."
}

/** The picker box, `columns` wide, showing at most `rows` entries. */
export function pickerBox(state: PickerState, cwd: string, columns: number, now = Date.now(), rows = PICKER_ROWS): Line[] {
  if (state.kind === "option") return choiceBox(state.option, columns, rows, state.off)
  if (state.kind === "pick") return promptBox(state, columns, rows)
  const picker = state.picker
  const inner = Math.max(8, columns - 4)
  const listRows = Math.max(1, Math.min(PICKER_ROWS, rows))
  const first = Math.max(0, picker.selected - (listRows - 1))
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
  for (let i = first; i < Math.min(visible.length, first + listRows); i++) {
    const on = i === picker.selected
    const chat = visible[i]!
    const here = sameFolder(chat.cwd, cwd)
    const folder = here ? "here" : [...(chat.cwd.split(/[\\/]/).filter(Boolean).pop() ?? "")].slice(0, 12).join("")
    const raw = ago(chat.updated_at, now)
    const when = raw === "now" || raw === "yesterday" ? raw : `${raw} ago`
    const tail = 14 + 11
    const pin = chat.pinned ? " · pinned" : ""
    const name = cutTo(chatTitle(chat) || "(untitled)", Math.max(4, inner - 2 - tail - 1 - pin.length))
    const gap = Math.max(1, inner - 2 - width(name) - pin.length - tail)
    lines.push([
      mark(on),
      span(name, on ? { fg: "accent" } : {}),
      ...(pin ? [span(pin, DIM)] : []),
      span(" ".repeat(gap)),
      span(folder.padEnd(14), DIM),
      span(when.padStart(10), DIM),
    ])
  }
  if (visible.length === 0) empty("no chats")
  return box(lines, columns, options("chats", "↑↓ select · enter open · esc cancel"))
}

/** A server's question: its choices in its order, the highlighted one marked, each one's help beside it. */
function promptBox(state: PromptPick, columns: number, rows: number): Line[] {
  const list = state.list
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
