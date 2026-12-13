// The whole window, as rows of styled text: the top bar, the chat (or the
// home screen while the chat is empty), plugin panels and the input,
// with popups drawn over the chat just above the input.
//
//     h7                                       12% context · opus 5.5
//
//     ▌ you
//     ▌ make hello.py take a name
//
//     ◆ h7
//       I'll update hello.py to read a name.
//       ⠋ Running cargo test… 12s · esc to interrupt
//
//   ╭──────────────────────────────────────────────────────────────╮
//   │ › Ask anything…                                              │
//   ╰──────────────────────────────────────────────────────────────╯
//
// Content sits in one centred column, at most `MAX_WIDTH` wide. Nothing
// here knows about OpenTUI: tests read the frame as text.

import type { App } from "../state/app"
import { type Line, type Span, clip, fill, plain, span, width, wrapHanging } from "../view/text"
import { ANSWER_INDENT, LABEL } from "../view/transcript"
import { box } from "./box"
import { approvalPopup, questionPopup } from "./cards"
import { inputBox, MAX_INPUT_ROWS } from "./composer"
import { home } from "./home"
import { menuPopup } from "./menu"
import { pickerPopup } from "./picker"
import type { Popup } from "./popup"
import { workingLine } from "./spinner"

/** The widest the content column gets. */
export const MAX_WIDTH = 100
/** Columns between the window's edge and the content, at least. */
const MARGIN = 2

export interface Screen {
  columns: number
  rows: number
  /** The top bar, `columns` wide. */
  bar: Line
  /** The content column: its first column and width. */
  left: number
  width: number
  /** The chat's rows (or the home screen's), each `width` wide at most. */
  chat: Line[]
  /** The first row of the chat. */
  chatTop: number
  /** The transcript item each chat row shows, if any. */
  owners: (number | undefined)[]
  /** Full-width rows under the chat: panels, the input, a quiet last row. */
  bottom: Line[]
  /** A popup over the chat: its top-left corner and rows, `width` wide. */
  overlay: { x: number; y: number; lines: Line[] } | undefined
  /** [column, row] of the cursor; `undefined` hides it. */
  cursor: [number, number] | undefined
}

/** The content column for a window `columns` wide. */
export function column(columns: number): { left: number; width: number } {
  const w = Math.max(1, Math.min(MAX_WIDTH, columns - 2 * MARGIN))
  return { left: Math.max(0, Math.floor((columns - w) / 2)), width: w }
}

export function screen(app: App, columns: number, rows: number, now = app.now()): Screen {
  columns = Math.max(10, columns)
  rows = Math.max(3, rows)
  const { left, width: w } = column(columns)
  const row = (line: Line): Line => [span(" ".repeat(left)), ...fill(clip(line, w), w), span(" ".repeat(Math.max(0, columns - left - w)))]

  const isHome = app.isHome()
  // The last row: a toast or the editing hint, else blank. Short windows go without.
  const last: Line[] = rows >= 10 ? [row(quiet(app, w))] : []
  // Plugin panels, above the input.
  let panelRows = panels(app, w).map(row)
  // The input, pinned at the bottom (inside the home block on the home screen).
  // The chat starts under the bar, a blank row apart when there is room.
  const chatTop = rows >= 12 ? 2 : 1
  const room = rows - chatTop - last.length
  const inputRows = Math.max(1, Math.min(MAX_INPUT_ROWS, room - 2 - 3))
  const input = isHome ? undefined : inputBox(app, w, inputRows)
  // Over the input: the working line while a turn runs, blank otherwise,
  // so it comes and goes without moving anything.
  const status: Line[] = isHome ? [] : [row(working(app, now)), row([])]
  const inputLines = [...status, ...(input?.lines ?? []).map(row)]
  const keep = Math.max(0, room - inputLines.length - 3)
  if (panelRows.length > keep) panelRows = panelRows.slice(panelRows.length - keep)
  let bottom = [...panelRows, ...inputLines, ...last]
  // A window too short for all of it keeps the input.
  const cut = Math.max(0, bottom.length - (rows - chatTop))
  bottom = bottom.slice(cut)
  const chatHeight = Math.max(0, rows - chatTop - bottom.length)

  let chat: Line[]
  let owners: (number | undefined)[]
  let cursor: [number, number] | undefined
  let inputTop: number
  if (isHome) {
    const block = home(app, w, now)
    const pad = Math.max(0, Math.floor((w - Math.min(w, widest(block.lines))) / 2))
    const top = Math.max(0, Math.floor((chatHeight - block.lines.length) * 0.45))
    chat = Array.from({ length: chatHeight }, (_, i) => {
      const line = block.lines[i - top]
      return line ? [span(" ".repeat(pad)), ...line] : []
    })
    owners = chat.map(() => undefined)
    inputTop = chatTop + top + block.inputRow
    if (block.cursor && top + block.cursor[1] < chatHeight) cursor = [left + pad + block.cursor[0], chatTop + top + block.cursor[1]]
  } else {
    ;({ chat, owners } = chatRows(app, w, chatHeight, now))
    // Popups go over the chat, above the working line, which stays in view.
    inputTop = chatTop + chatHeight + Math.max(0, panelRows.length - cut)
    const boxTop = inputTop + status.length
    if (input && cut === 0 && !app.picker && !app.cards[0]) cursor = [left + input.cursor[0], boxTop + input.cursor[1]]
  }

  // A popup, over the chat, its bottom just above the input (and the working line).
  let overlay: Screen["overlay"]
  const popup = currentPopup(app, w - 4, now)
  if (popup) {
    const fits = Math.max(0, inputTop - chatTop - 2)
    let content = popup.lines
    let dropped = 0
    let selected = popup.selected
    if (content.length > fits) {
      // Cards keep their options (last); lists keep their first rows.
      const keepLast = popup.tone === "warn"
      dropped = keepLast ? content.length - fits : 0
      content = fits === 0 ? [] : keepLast ? content.slice(-fits) : content.slice(0, fits)
      if (selected !== undefined) selected -= dropped
    }
    if (fits > 0) {
      const lines = box(content, w, {
        title: [span(popup.title, popup.tone === "warn" ? { fg: "yellow", bold: true } : { fg: "accent", bold: true })],
        hint: [span(popup.hint, { fg: "dim" })],
        border: popup.tone === "warn" ? { fg: "yellow" } : { fg: "border" },
        bg: "panel",
        ...(selected !== undefined && selected >= 0 ? { selected } : {}),
      })
      const y = inputTop - lines.length
      overlay = { x: left, y, lines }
      if (popup.cursor && app.picker) {
        const r = popup.cursor[1] - dropped
        if (r >= 0 && r < content.length) cursor = [left + 2 + popup.cursor[0], y + 1 + r]
      }
    }
  }
  if (app.picker && !overlay) cursor = undefined
  return { columns, rows, bar: bar(app, columns, left, w), left, width: w, chat, chatTop, owners, bottom, overlay, cursor }
}

function currentPopup(app: App, columns: number, now: number): Popup | undefined {
  const card = app.editing === undefined ? app.cards[0] : undefined
  if (app.picker) return pickerPopup(app.picker, app.cwd, columns, now)
  if (card?.kind === "approval") return approvalPopup(card, app.cardChoice, columns)
  if (card?.kind === "questions") return questionPopup(card.questions, columns)
  const entries = app.menu()
  return entries ? menuPopup(app, entries, columns) : undefined
}

/** All rows of the frame, each `columns` wide, with the popup drawn in. */
export function frame(s: Screen): Line[] {
  const pad = (line: Line): Line => [
    span(" ".repeat(s.left)),
    ...fill(clip(line, s.width), s.width),
    span(" ".repeat(Math.max(0, s.columns - s.left - s.width))),
  ]
  const rows = [s.bar, ...Array.from({ length: s.chatTop - 1 }, (): Line => [span(" ".repeat(s.columns))]), ...s.chat.map(pad), ...s.bottom]
  if (s.overlay) {
    s.overlay.lines.forEach((line, i) => {
      const at = s.overlay!.y + i
      if (rows[at]) rows[at] = over(rows[at]!, s.overlay!.x, line, s.width)
    })
  }
  return rows
}

/** The frame as plain text, a string per row with trailing spaces trimmed. */
export function frameText(s: Screen): string[] {
  return frame(s).map((line) => plain(line).trimEnd())
}

/** `line` with `piece` drawn over it from column `x`, `w` wide. */
function over(line: Line, x: number, piece: Line, w: number): Line {
  return [...fill(clip(line, x), x), ...fill(clip(piece, w), w), ...drop(line, x + w)]
}

/** `line` without its first `columns` columns. */
function drop(line: Line, columns: number): Line {
  const out: Line = []
  let used = 0
  for (const s of line) {
    let text = ""
    for (const c of s.text) {
      if (used >= columns) text += c
      else used += width(c)
    }
    if (text) out.push(span(text, s.style))
  }
  return out
}

const widest = (lines: Line[]) => Math.max(0, ...lines.map((l) => width(plain(l))))

// The parts.

/** `h7` on the left, plugin segments on the right, in order of their keys. */
function bar(app: App, columns: number, left: number, w: number): Line {
  const bg = (line: Line) => line.map((s) => span(s.text, { ...s.style, bg: "panel" }))
  const mark: Line = [span("h7", { fg: "accent", bold: true })]
  const segments = [...app.segments.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([, s]) => s)
  const room = Math.max(0, w - 2 - 3)
  let right: Span[] = []
  // Segments that do not fit go, the first ones first.
  for (let from = 0; from <= segments.length; from++) {
    right = segments.slice(from).flatMap((s, i) => [...(i > 0 ? [span("  ·  ", { fg: "dim" })] : []), span(s.text, s.style ?? { fg: "muted" })])
    if (width(plain(right)) <= room) break
  }
  const gap = Math.max(1, w - 2 - width(plain(right)))
  const line: Line = [span(" ".repeat(left)), ...mark, span(" ".repeat(gap)), ...right]
  return bg(fill(clip(line, columns), columns))
}

/** The working line, under the answer's indent, while a turn runs. */
function working(app: App, now: number): Line {
  const phase = app.phase()
  const elapsed = app.workingFor(now)
  return phase && elapsed !== undefined ? [span(" ".repeat(ANSWER_INDENT)), ...workingLine(phase, elapsed)] : []
}

/** The last row: a toast. */
function quiet(app: App, w: number): Line {
  const toast = app.toastText()
  if (toast) {
    const text = clip([span(toast, { fg: "accent" })], w)
    return [span(" ".repeat(Math.max(0, w - width(plain(text))))), ...text]
  }
  return []
}

function chatRows(app: App, w: number, height: number, now: number): { chat: Line[]; owners: (number | undefined)[] } {
  const all = app.transcript.rows(w, {
    expanded: (i) => app.isExpanded(i),
    shown: (item) => (item.kind === "assistant" ? app.shownText(item, now) : undefined),
    spinner: app.spinner(now),
  })
  // A blank row above the first message; once a message is sent, the
  // label its answer will go under.
  const lines: Line[] = [[], ...all.lines]
  const owners: (number | undefined)[] = [undefined, ...all.owners]
  if (app.phase() && !all.answering) {
    lines.push([], LABEL)
    owners.push(undefined, undefined)
  }
  // And a blank row under the last, over the working line.
  lines.push([])
  owners.push(undefined)
  // A short chat sits at the bottom, by the input and the working line.
  const top = app.scroll.window(lines.length, height)
  const chat: Line[] = []
  const shown: (number | undefined)[] = []
  for (let i = 0; i < height; i++) {
    chat.push(lines[top + i] ?? [])
    shown.push(owners[top + i])
  }
  if (app.scroll.below && height > 0) {
    const note = app.scroll.newBelow ? span(" ↓ new messages ", { fg: "bg", bg: "accent", bold: true }) : span(" ↓ more below ", { fg: "fg", bg: "highlight" })
    const at = Math.max(0, w - width(note.text))
    chat[height - 1] = [...fill(clip(chat[height - 1]!, at), at), note]
  }
  return { chat, owners: shown }
}

/** Plugin panels, each in a box with its title. */
function panels(app: App, w: number): Line[] {
  const rows: Line[] = []
  for (const panel of app.panels.values()) {
    const content = panel.lines.flatMap((row) => wrapHanging(row.map((s) => span(s.text, s.style ?? { fg: "fg" })), Math.max(1, w - 4)))
    rows.push(...box(content, w, { title: [span(panel.title, { fg: "accent", bold: true })] }))
  }
  return rows
}
