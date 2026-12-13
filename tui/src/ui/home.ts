// The home screen, shown while a chat is empty: the wordmark and folder,
// this folder's recent chats, the input, and the keys.
//
//   h7 · ~\h7-test
//
//   Recent
//   › fix login button       2m
//     add goodbye function   1h
//
//   ╭─────────────────────────────────╮
//   │ › Ask anything…                 │
//   ╰─────────────────────────────────╯
//    /  commands    ctrl+r  chats

import type { App } from "../state/app"
import { ago, chatTitle } from "../state/picker"
import { type Line, cutTo, span, width } from "../view/text"
import { onBg } from "./box"
import { inputBox } from "./composer"

/** The widest the home block gets. */
export const HOME_WIDTH = 64

export interface Home {
  lines: Line[]
  /** The cursor in `lines`, when the input has it. */
  cursor: [number, number] | undefined
  /** The first row of the input box in `lines`. */
  inputRow: number
}

export function home(app: App, columns: number, now: number): Home {
  const w = Math.min(columns, HOME_WIDTH)
  const lines: Line[] = [[span("h7", { fg: "accent", bold: true }), span("  ·  ", { fg: "dim" }), span(app.folder(), { fg: "muted" })], []]
  const recent = app.recent
  if (recent.length > 0) {
    lines.push([span("Recent", { fg: "muted", bold: true })])
    recent.forEach((chat, i) => {
      const on = i === app.recentSelected
      const when = ago(chat.updated_at, now)
      const title = cutTo(chatTitle(chat) || "(untitled)", Math.max(4, w - 4 - 12))
      const gap = Math.max(1, w - 2 - width(title) - width(when))
      const row: Line = [
        span(on ? "› " : "  ", { fg: "accent", bold: true }),
        span(title, on ? { fg: "fg", bold: true } : { fg: "muted" }),
        span(" ".repeat(gap)),
        span(when, { fg: "dim" }),
      ]
      lines.push(on ? onBg(row, "highlight") : row)
    })
    lines.push([])
  }
  const inputRow = lines.length
  const input = inputBox(app, w, 4)
  lines.push(...input.lines)
  const key = (k: string, what: string) => [span(k, { fg: "muted" }), span(`  ${what}`, { fg: "dim" })]
  const keys: Line = [span(" "), ...key("/", "commands"), span("    "), ...key("ctrl+r", "chats")]
  if (recent.length > 0) keys.push(span("    "), ...key("up/down", "recent"))
  lines.push(keys)
  const cursor: [number, number] | undefined =
    app.recentSelected === undefined && !app.picker ? [input.cursor[0], inputRow + input.cursor[1]] : undefined
  return { lines, cursor, inputRow }
}
