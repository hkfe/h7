// The chat picker and the option pickers (a model, effort, mode): a rounded
// box over the input, like the `/` menu. What is typed goes in the input and
// filters the list. An option picker draws the server's labels, help and
// reasons as sent, and marks what the thread has now:
//
//   ╭─ Pick a model ───────────────────────────────── 2 ─╮
//   │ ❯ Opus 5.5    The most capable, for complex work ✓ │
//   │   Sonnet 5    Fast and capable, for everyday tasks │
//   ╰─────────────────── ↑↓ select · enter choose · esc cancel ─╯
//
//   ╭─ chats ─────────────────────────────────────── 4 ─╮
//   │ ❯ fix login button                here    2m ago  │
//   │   refactor parser                 h7-try  1d ago  │
//   ╰──────────────── ↑↓ select · enter open · esc cancel ─╯

import type { OptionPick, PickerState } from "../state/app"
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
  if (state.kind === "option") return optionBox(state, columns, rows)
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

/** An option picker's box: the choices in the server's order, what the thread has now marked, a refusal's reason under them. */
function optionBox(state: OptionPick, columns: number, rows: number): Line[] {
  const list = state.list
  const inner = Math.max(8, columns - 4)
  const choices = list.choices
  const listRows = Math.max(1, Math.min(PICKER_ROWS, rows - (state.reason ? 1 : 0)))
  const first = Math.max(0, list.selected - (listRows - 1))
  const current = list.all.find((c) => c.value === state.current)?.value
  const labels = Math.min(24, Math.max(0, ...choices.map((c) => width(c.label))))
  const lines: Line[] = []
  for (let i = first; i < Math.min(choices.length, first + listRows); i++) {
    const on = i === list.selected
    const choice = choices[i]!
    const off = choice.enabled === false
    const label = cutTo(choice.label, 24)
    const line: Line = [span(on ? "❯ " : "  ", ACCENT), span(label, on ? { fg: "accent", bold: true } : { fg: off ? "t3" : "t1" })]
    const help = off && choice.reason ? choice.reason : choice.help
    if (help) line.push(span(" ".repeat(labels - width(label) + 2)), span(cutTo(help, Math.max(0, inner - labels - 6)), { fg: on ? "t1" : "t3" }))
    if (choice.value === current) line.push(span(" ✓", { fg: "ok" }))
    lines.push(line)
  }
  if (state.reason) lines.push([span(`  ${state.reason}`, { fg: "err" })])
  return box(lines, columns, {
    title: [span(state.title, { bold: true })],
    note: [span(String(choices.length), DIM)],
    footer: [span("↑↓ select · enter choose · esc cancel", DIM)],
  })
}
