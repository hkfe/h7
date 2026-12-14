// The whole window, as rows of styled text, after Claude Code: the chat
// flows from the top (the welcome box first), and the input is pinned at
// the bottom with a dim hint line under it. While a turn runs, the
// spinner line sits just over the input. No top bar, no backgrounds.
//
//   ╭──────────────────────────────╮
//   │ * Welcome to H7!             │
//   ╰──────────────────────────────╯
//
//   > make hello.py take a name
//
//   ● Read(hello.py)
//     └ Read 6 lines
//
//   · Pondering… (4s · esc to interrupt)
//
//   ╭──────────────────────────────────────────────────────────────╮
//   │ >                                                            │
//   ╰──────────────────────────────────────────────────────────────╯
//     ? for shortcuts                                12% context · opus 5.5
//
// The `/` menu lists under the input, in the hint line's place; an
// approval, a question or a picker takes the input's place. Nothing here
// knows about OpenTUI: tests read the frame as text.

import type { App } from "../state/app"
import { type Line, type Span, clip, fill, plain, span, width, wrapHanging } from "../view/text"
import { box } from "./box"
import { approvalPopup, questionPopup } from "./cards"
import { inputBox, MAX_INPUT_ROWS } from "./composer"
import { recentChats, welcome } from "./home"
import { MENU_ROWS, menuRows } from "./menu"
import { pickerPopup } from "./picker"
import type { Popup } from "./popup"
import { workingLine } from "./spinner"

export interface Screen {
  columns: number
  rows: number
  /** The content's first column and width: the whole window. */
  left: number
  width: number
  /** The chat's rows, from the top of the window. */
  chat: Line[]
  /** The first row of the chat. */
  chatTop: number
  /** The transcript item each chat row shows, if any. */
  owners: (number | undefined)[]
  /** The rows under the chat: panels, the spinner line, the input and its hint line. */
  bottom: Line[]
  /** [column, row] of the cursor; `undefined` hides it. */
  cursor: [number, number] | undefined
}

const DIM = { fg: "dim" as const }

export function screen(app: App, columns: number, rows: number, now = app.now()): Screen {
  columns = Math.max(10, columns)
  rows = Math.max(3, rows)
  const w = columns
  const roomy = rows >= 12

  // In the input's place: an approval, a question or a picker, else the input.
  const popup = currentPopup(app, w, now, Math.max(5, rows - 3))
  const inputRows = Math.max(1, Math.min(MAX_INPUT_ROWS, rows - 8))
  const input = popup ? undefined : inputBox(app, w, inputRows)
  const boxLines = popup?.lines ?? input!.lines

  // Under it: the `/` menu, the shortcuts, or the hint line.
  const entries = popup ? undefined : app.menu()
  let under: Line[]
  if (entries) under = menuRows(app, entries, w, Math.max(1, Math.min(MENU_ROWS, rows - boxLines.length - 4)))
  else if (app.shortcuts && !popup) under = shortcuts(w)
  else under = [hintLine(app, w, popup)]

  // Over it: the spinner line while a turn runs (not while Claude waits on the user).
  const word = app.verb()
  const elapsed = app.workingFor(now)
  const spinning = word !== undefined && elapsed !== undefined && app.cards.length === 0
  const over: Line[] = spinning ? [[], workingLine(word, elapsed)] : []
  const gap: Line[] = roomy ? [[]] : []

  // Plugin panels, over the rest, as many as fit leaving the chat some rows.
  let panelRows = panels(app, w)
  const fixed = boxLines.length + under.length + over.length + gap.length
  const keep = Math.max(0, rows - fixed - 4)
  if (panelRows.length > keep) panelRows = panelRows.slice(panelRows.length - keep)

  let bottom = [...panelRows, ...over, ...gap, ...boxLines, ...under]
  // A window too short for all of it keeps the input and what is under it.
  const cut = Math.max(0, bottom.length - rows)
  bottom = bottom.slice(cut)
  const chatHeight = rows - bottom.length
  const { chat, owners } = chatRows(app, w, chatHeight, now)

  const boxTop = chatHeight + Math.max(0, panelRows.length + over.length + gap.length - cut)
  let cursor: [number, number] | undefined
  if (popup?.cursor) cursor = [popup.cursor[0], boxTop + popup.cursor[1]]
  else if (input && app.recentSelected === undefined && cut === 0) cursor = [input.cursor[0], boxTop + input.cursor[1]]
  return { columns, rows, left: 0, width: w, chat, chatTop: 0, owners, bottom, cursor }
}

function currentPopup(app: App, columns: number, now: number, rows: number): Popup | undefined {
  const card = app.editing === undefined ? app.cards[0] : undefined
  if (app.picker) return pickerPopup(app.picker, app.cwd, columns, now, rows)
  if (card?.kind === "approval") return approvalPopup(card, app.cardChoice, columns, app.transcript.cwd, rows)
  if (card?.kind === "questions") return questionPopup(card.questions, columns)
  return undefined
}

/** All rows of the frame, each `columns` wide. */
export function frame(s: Screen): Line[] {
  return [...s.chat, ...s.bottom].map((line) => fill(clip(line, s.columns), s.columns))
}

/** The frame as plain text, a string per row with trailing spaces trimmed. */
export function frameText(s: Screen): string[] {
  return frame(s).map((line) => plain(line).trimEnd())
}

// The parts.

/**
 * The dim line under the input: what keys do on the left (or a toast),
 * plugin status segments on the right, in order of their keys.
 */
function hintLine(app: App, w: number, popup: Popup | undefined): Line {
  const toast = app.toastText()
  let left: Line
  if (toast) left = [span(toast)]
  else if (app.editing !== undefined) left = [span("editing the tool's input · enter to allow · esc to go back", { fg: "accent" })]
  else if (popup) left = [span(popup.hint, DIM)]
  else if (app.recentSelected !== undefined) left = [span("enter to open · esc to cancel", DIM)]
  else {
    const mode = app.session?.mode
    left = mode && mode !== "default" ? [span(`${modeName(mode)} on`, { fg: "violet" })] : [span("? for shortcuts", DIM)]
  }
  left = [span("  "), ...left]
  const segments = [...app.segments.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([, s]) => s)
  const room = Math.max(0, w - width(plain(left)) - 4)
  let right: Span[] = []
  // Segments that do not fit go, the first ones first.
  for (let from = 0; from <= segments.length; from++) {
    right = segments.slice(from).flatMap((s, i) => [...(i > 0 ? [span(" · ", DIM)] : []), span(s.text, s.style ?? DIM)])
    if (width(plain(right)) <= room) break
  }
  if (right.length === 0) return clip(left, w)
  const gap = Math.max(1, w - 2 - width(plain(left)) - width(plain(right)))
  return clip([...left, span(" ".repeat(gap)), ...right], w)
}

/** Claude Code's names for the permission modes. */
function modeName(mode: string): string {
  const names: Record<string, string> = {
    acceptEdits: "accept edits",
    plan: "plan mode",
    bypassPermissions: "bypass permissions",
  }
  return names[mode] ?? mode
}

const SHORTCUTS: [string, string, string][] = [
  ["/ for commands", "shift+enter for new line", "ctrl+o to expand tools"],
  ["ctrl+r for chats", "↑↓ for history", "ctrl+c to clear or quit"],
  ["esc to interrupt", "pgup/pgdn to scroll", "drag to select and copy"],
]

/** `?` on an empty input: the keys, in three columns, in the hint line's place. */
function shortcuts(w: number): Line[] {
  const col = Math.max(12, Math.floor((w - 2) / 3))
  return SHORTCUTS.map((row) => {
    const cells = w >= 72 ? row : row.slice(0, 2)
    return [span("  "), ...cells.map((cell, i) => span(i < cells.length - 1 ? cell.padEnd(col) : cell, DIM))]
  })
}

function chatRows(app: App, w: number, height: number, now: number): { chat: Line[]; owners: (number | undefined)[] } {
  const lines: Line[] = [...welcome(app, w)]
  const owners: (number | undefined)[] = lines.map(() => undefined)
  const recent = app.isHome() ? recentChats(app, w, now) : []
  if (recent.length > 0) {
    lines.push([], ...recent)
    owners.push(undefined, ...recent.map(() => undefined))
  }
  const all = app.transcript.rows(w, {
    expanded: (i) => app.isExpanded(i),
    shown: (item) => (item.kind === "assistant" ? app.shownText(item, now) : undefined),
    blink: app.blink(now),
  })
  if (all.lines.length > 0) {
    lines.push([], ...all.lines)
    owners.push(undefined, ...all.owners)
  }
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
