// The whole window, as rows of styled text: the top line (`h7.dev`, the
// chat's title, the git branch), the chat under it, then the composer
// pinned at the bottom with the status line under it. While the chat is
// empty, the chat area is the home screen. While a turn runs, the working
// line sits just over the composer and a light runs along its top edge.
// Nothing is painted but text.
//
//  h7.dev    make hello.py take a name                                   main
//
//  ...the chat...
//
//  ⠋ Thinking…  (0:04 · ↓ 120 tokens · esc to interrupt)
// ┌──────────────────────────────────────────────────────────────────────────┐
// │ ❯                                                                        │
// └──────────────────────────────────────────────────────────────────────────┘
//   default                                  opus 5.5 · ────── 8% · $0.02
//
// The `/` menu, the chat picker and the shortcuts are boxes just over the
// composer, over the bottom of the chat: they never move it. An approval
// or a question is a box just over the composer too. Nothing here knows
// about OpenTUI: tests read the frame as text.

import type { App } from "../state/app"
import { type Line, type Style, clip, fill, plain, span, width, wrapHanging } from "../view/text"
import { box } from "./box"
import { approvalBox, questionBox } from "./cards"
import { statusLine, topLine, workingLine } from "./chrome"
import { inputBox, MAX_INPUT_ROWS } from "./composer"
import { homeScreen } from "./home"
import { MENU_ROWS, menuBox } from "./menu"
import { pickerBox } from "./picker"

export interface Screen {
  columns: number
  rows: number
  /** The top bar's rows (one, or none in a tiny window). */
  top: Line[]
  /** The chat's rows that show, from the row after the top bar. */
  chat: Line[]
  /** The first row of the chat. */
  chatTop: number
  /** The transcript item each chat row shows, if any. */
  owners: (number | undefined)[]
  /** A box over the bottom of the chat: the menu, a picker, an approval, a question, the shortcuts. */
  overlay: Line[]
  /** The rows under the chat: panels, the spinner line, the input and its hint line. */
  bottom: Line[]
  /** [column, row] of the cursor; `undefined` hides it. */
  cursor: [number, number] | undefined
}

const DIM: Style = { fg: "dim" }
const ACCENT: Style = { fg: "accent" }

export function screen(app: App, columns: number, rows: number, now = app.now()): Screen {
  columns = Math.max(10, columns)
  rows = Math.max(3, rows)
  // Boxes over the chat keep a column clear on each side, when there is room.
  const margin = columns >= 24 ? 1 : 0
  const bw = columns - 2 * margin
  const indent = (lines: Line[]): Line[] => (margin ? lines.map((l) => [span(" ".repeat(margin)), ...l]) : lines)

  const top = rows >= 8 ? [topLine(app, columns, now)] : []
  const card = app.editing === undefined ? app.cards[0] : undefined
  const entries = app.menu()
  const waiting = card !== undefined && !app.picker

  // The composer, locked while an approval or a question waits over it.
  const inputRows = Math.max(1, Math.min(MAX_INPUT_ROWS, rows - 8))
  const input = inputBox(app, columns, inputRows, now, waiting)
  const status = statusLine(app, columns)

  // Over it: the working line while a turn runs.
  const working = app.picker ? undefined : workingLine(app, now, columns)
  const over: Line[] = working ? [working] : []

  // Plugin panels, over the rest, as many as fit leaving the chat some rows.
  let panelRows = indent(panels(app, bw))
  const fixed = top.length + input.lines.length + 1 + over.length
  const keep = Math.max(0, rows - fixed - 6)
  if (panelRows.length > keep) panelRows = panelRows.slice(panelRows.length - keep)

  // What waits on the user sits just over the composer.
  let ask: Line[] = []
  const askRoom = Math.max(4, rows - top.length - input.lines.length - 1 - 3)
  if (waiting && card.kind === "approval") ask = approvalBox(card, app.cardChoice, bw, app.transcript.cwd, askRoom)
  else if (waiting && card.kind === "questions") ask = questionBox(card.questions, bw) ?? []
  // A box taller than the room loses its top rows, never the options and keys at its bottom.
  if (ask.length > askRoom) ask = ask.slice(ask.length - askRoom)

  let bottom = [...panelRows, ...indent(ask), ...over, ...input.lines, status]
  // A window too short for all of it keeps the composer and what is under it.
  const cut = Math.max(0, bottom.length - (rows - top.length))
  bottom = bottom.slice(cut)
  const chatHeight = rows - top.length - bottom.length

  // Over the bottom of the chat, without moving it: what the composer opened.
  let overlay: Line[] = []
  const room = Math.max(0, chatHeight - 1)
  if (app.picker) overlay = pickerBox(app.picker, app.cwd, bw, now, room - 2)
  else if (entries) overlay = menuBox(app, entries, bw, Math.min(MENU_ROWS, room - 2))
  else if (app.shortcuts && !waiting) overlay = shortcuts(bw)
  if (overlay.length > room) overlay = overlay.slice(overlay.length - room)
  overlay = indent(overlay)

  const all = chatRows(app, columns, chatHeight, now)
  const shown = chatHeight - overlay.length
  const chat = all.chat.slice(0, shown)
  const owners = all.owners.slice(0, shown)

  const boxTop = top.length + chatHeight + Math.max(0, panelRows.length + ask.length + over.length - cut)
  let cursor: [number, number] | undefined
  if (!waiting && app.recentSelected === undefined && cut === 0) cursor = [input.cursor[0], boxTop + input.cursor[1]]
  return { columns, rows, top, chat, chatTop: top.length, owners, overlay, bottom, cursor }
}

/** All rows of the frame, each `columns` wide. */
export function frame(s: Screen): Line[] {
  return [...s.top, ...s.chat, ...s.overlay, ...s.bottom].map((line) => fill(clip(line, s.columns), s.columns))
}

/** The frame as plain text, a string per row with trailing spaces trimmed. */
export function frameText(s: Screen): string[] {
  return frame(s).map((line) => plain(line).trimEnd())
}

// The parts.

const SHORTCUTS: [string, string][] = [
  ["enter", "send"],
  ["shift+enter", "new line"],
  ["/", "commands"],
  ["ctrl+r", "recent chats"],
  ["↑ ↓", "history"],
  ["ctrl+o", "expand tools"],
  ["esc", "stop the turn"],
  ["pgup pgdn", "scroll"],
  ["ctrl+c", "clear or quit"],
  ["drag", "select and copy"],
  ["shift+drag", "terminal select"],
  ["ctrl+d", "quit"],
]

/** `?` on an empty input: the keys, in columns, in a box over the input. */
function shortcuts(w: number): Line[] {
  const inner = Math.max(8, w - 4)
  const keyWidth = 13
  const cell = 31
  const per = Math.max(1, Math.min(3, Math.floor(inner / cell)))
  const rows: Line[] = []
  for (let i = 0; i < SHORTCUTS.length; i += per) {
    const row: Line = []
    SHORTCUTS.slice(i, i + per).forEach(([k, what], n, cells) => {
      row.push(span(k.padEnd(keyWidth), ACCENT), span(n < cells.length - 1 ? what.padEnd(cell - keyWidth) : what))
    })
    rows.push(row)
  }
  return box(rows, w, { title: [span("shortcuts", { bold: true })], footer: [span("? or esc close", DIM)] })
}

function chatRows(app: App, w: number, height: number, now: number): { chat: Line[]; owners: (number | undefined)[] } {
  if (app.isHome()) return { chat: homeScreen(app, w, height, now), owners: [] }
  const all = app.transcript.rows(w, {
    expanded: (i) => app.isExpanded(i),
    shown: (item) => (item.kind === "assistant" ? app.shownText(item, now) : undefined),
    spinner: app.spinner(now),
    now,
  })
  // A row to spare under the last line, so it never touches the input.
  const lines: Line[] = [[], ...all.lines, []]
  const owners: (number | undefined)[] = [undefined, ...all.owners, undefined]
  const top = app.scroll.window(lines.length, height)
  const chat: Line[] = []
  const shown: (number | undefined)[] = []
  for (let i = 0; i < height; i++) {
    chat.push(lines[top + i] ?? [])
    shown.push(owners[top + i])
  }
  if (app.scroll.below && height > 0) {
    const note = app.scroll.newBelow ? span("↓ new messages ", { fg: "accent", bold: true }) : span("↓ more below ", DIM)
    const at = Math.max(0, w - width(note.text))
    chat[height - 1] = [...fill(clip(chat[height - 1]!, at), at), note]
  }
  return { chat, owners: shown }
}

/** Plugin panels, each in a dim box with its title. */
function panels(app: App, w: number): Line[] {
  const rows: Line[] = []
  for (const panel of app.panels.values()) {
    const content = panel.lines.flatMap((row) => wrapHanging(row.map((s) => span(s.text, s.style)), Math.max(1, w - 4)))
    rows.push(...box(content, w, { title: [span(panel.title, { bold: true })] }))
  }
  return rows
}
