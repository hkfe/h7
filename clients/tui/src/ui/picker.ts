// The chat picker and plugin pick-lists: a rounded box over the input,
// like the `/` menu. What is typed goes in the input and filters the list.
// A plugin's list is numbered like an approval's options, what each one is
// beside it and what is set now marked:
//
//   ╭─ model ──────────────────────────────────────── 4 ─╮
//   │ ❯ 1. opus      The most capable, for complex work ✓ │
//   │   2. sonnet    Fast and capable, for everyday tasks │
//   ╰────────────── 1-4 or ↑↓ · enter choose · esc cancel ─╯
//
//   ╭─ chats ─────────────────────────────────────── 4 ─╮
//   │ ❯ fix login button                here    2m ago  │
//   │   refactor parser · Codex         h7-try  1d ago  │
//   ╰──────────────── ↑↓ select · enter open · esc cancel ─╯

import type { Chat } from "../protocol"
import type { PickerState } from "../state/app"
import { ago, chatTitle } from "../state/picker"
import { type Line, type Style, cutTo, oneRow, span, width, wrap } from "../view/text"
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

/** The most columns a chat's agent takes: a custom one is named in config.toml. */
const AGENT_MAX = 16

/**
 * ` · Codex` after a chat's title, when it is not on Claude Code. The title
 * and this share `room` cells: the title gives way first, down to four; a
 * name cut to less than three letters says nothing and goes.
 */
export function agentTag(chat: Chat, room: number): string {
  const full = oneRow(chat.backend?.name ?? "")
  const name = cutTo(full, Math.min(AGENT_MAX, room - 4 - 3))
  return full && (name === full || width(name) >= 4) ? ` · ${name}` : ""
}

/** The picker box, `columns` wide, showing at most `rows` entries. */
export function pickerBox(state: PickerState, cwd: string, columns: number, now = Date.now(), rows = PICKER_ROWS): Line[] {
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
  if (state.kind === "chats") {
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
      const room = inner - 2 - tail - 1 - pin.length
      const agent = agentTag(chat, room)
      const name = cutTo(chatTitle(chat) || "(untitled)", Math.max(4, room - width(agent)))
      const gap = Math.max(1, inner - 2 - width(name) - width(agent) - pin.length - tail)
      lines.push([
        mark(on),
        span(name, on ? { fg: "accent" } : {}),
        ...(agent ? [span(agent, DIM)] : []),
        ...(pin ? [span(pin, DIM)] : []),
        span(" ".repeat(gap)),
        span(folder.padEnd(14), DIM),
        span(when.padStart(10), DIM),
      ])
    }
    if (visible.length === 0) empty("no chats")
    return box(lines, columns, options("chats", "↑↓ select · enter open · esc cancel"))
  }
  const visible = state.picker.visible()
  // A plugin's question that does not fit in the top border is shown in
  // full above the options, so nothing it says is lost (a consent warning).
  const titleFits = width(state.title) + width(String(count)) + 10 <= columns
  if (!titleFits) {
    for (const row of wrap([span(state.title, { bold: true })], inner)) lines.push(row)
    lines.push([])
  }
  const optionRows = titleFits ? listRows : Math.max(1, Math.min(PICKER_ROWS, rows - lines.length))
  const firstOption = Math.max(0, picker.selected - (optionRows - 1))
  const numbered = !picker.filter && visible.length <= 9
  const labels = Math.min(24, Math.max(0, ...visible.map((o) => width(o.label))))
  for (let i = firstOption; i < Math.min(visible.length, firstOption + optionRows); i++) {
    const on = i === picker.selected
    const option = visible[i]!
    const line: Line = [mark(on)]
    if (numbered) line.push(span(`${i + 1}. `, on ? ACCENT : DIM))
    const label = cutTo(option.label, 24)
    line.push(span(label, on ? { fg: "accent", bold: true } : { fg: "t1" }))
    if (option.description) line.push(span(" ".repeat(labels - width(label) + 2)), span(option.description, { fg: on ? "t1" : "t3" }))
    if (option.current) line.push(span(" ✓", { fg: "ok" }))
    lines.push(line)
  }
  if (visible.length === 0) empty("nothing matches")
  const keys = numbered && visible.length > 1 ? `1-${visible.length} or ↑↓ · enter choose · esc cancel` : "↑↓ select · enter choose · esc cancel"
  const shown = options(titleFits ? state.title : "", keys)
  return box(lines, columns, titleFits ? shown : { ...shown, title: [] })
}
