// The whole window, as rows of styled text: the header bar, the chat,
// plugin panels, a popup, the input and the hint line, in one frame.
//
//   ┌ h7 · ~\proj · main ─────────── model · mode · 3% · $0.02 ┐
//   │  chat rows                                                │
//   ├─ Panel title ─────────────────────────────────────────────┤
//   │ ╭─ Popup title ─────────────────────────────────────────╮ │
//   │ ╰─ popup keys ──────────────────────────────────────────╯ │
//   ├───────────────────────────────────────────────────────────┤
//   │ > input                                                   │
//   └ hints ────────────────────────────────────────────────────┘
//
// Nothing here knows about OpenTUI: tests read the frame as text.

import type { App } from "../state/app"
import { type Line, type Span, type Style, clip, fill, plain, span, width, wrapHanging } from "../view/text"
import { approvalPopup, questionPopup } from "./cards"
import { composerLines } from "./composer"
import { menuPopup } from "./menu"
import { pickerPopup } from "./picker"
import type { Popup } from "./popup"
import { duration } from "../state/picker"
import { shimmer, working } from "./working"

const BORDER: Style = { fg: "border" }
const MUTED: Style = { dim: true }

/** The chat area's sides: `│` and two spaces on each. */
export const SIDE = 3

export interface Screen {
  columns: number
  rows: number
  header: Line
  /** The chat's rows, each `chatWidth(columns)` wide at most. */
  chat: Line[]
  /** The transcript item each chat row shows, if any. */
  owners: (number | undefined)[]
  /** The first row of the chat. */
  chatTop: number
  /** Full-width rows under the chat. */
  lower: Line[]
  /** [column, row] of the cursor; `undefined` hides it. */
  cursor: [number, number] | undefined
}

export const chatWidth = (columns: number) => Math.max(1, columns - 2 * SIDE)

export function screen(app: App, columns: number, rows: number): Screen {
  columns = Math.max(10, columns)
  rows = Math.max(3, rows)
  const inner = columns - 4

  // The input, under a separator, and the hint line under it.
  const input = composerLines(app, inner)
  const hintLine = bottom(app, columns)

  // A popup, if one is open.
  const card = app.editing === undefined ? app.cards[0] : undefined
  let popup: Popup | undefined
  const popupWidth = columns - 8
  if (app.picker) popup = pickerPopup(app.picker, app.cwd, popupWidth, app.now())
  else if (card?.kind === "approval") popup = approvalPopup(card, app.cardChoice, popupWidth)
  else if (card?.kind === "questions") popup = questionPopup(card.questions, popupWidth)
  else {
    const entries = app.menu()
    if (entries) popup = menuPopup(app, entries, popupWidth)
  }

  // Room: the chat keeps at least a few rows; the popup comes first, then panels, then input rows.
  const minChat = Math.min(3, Math.max(0, rows - 4))
  let room = rows - 1 - minChat - 2
  const inputRows = input.lines.slice(0, Math.max(1, Math.min(input.lines.length, room - 2)))
  const inputShift = input.lines.length - inputRows.length
  room -= inputRows.length
  let popupRows: Line[] = []
  let popupCursor: [number, number] | undefined
  if (popup && room >= 2) {
    let content = popup.lines
    const fits = Math.max(0, room - 2)
    let dropped = 0
    if (content.length > fits) {
      // Cards keep their options (last); lists keep their first rows.
      const keepLast = card !== undefined && !app.picker
      dropped = keepLast ? content.length - fits : 0
      content = keepLast ? content.slice(-fits || content.length) : content.slice(0, fits)
      if (fits === 0) content = []
    }
    popupRows = box(popup, content, columns)
    room -= popupRows.length
    if (popup.cursor && popup.cursor[1] - dropped >= 0 && popup.cursor[1] - dropped < content.length) {
      popupCursor = [4 + popup.cursor[0], popup.cursor[1] - dropped + 1]
    }
  }
  let panelRows = panels(app, columns)
  if (panelRows.length > room) panelRows = room > 0 ? panelRows.slice(panelRows.length - room) : []

  let lower: Line[] = [
    ...panelRows,
    ...popupRows,
    rule("├", "┤", columns),
    ...inputRows.map((line) => side(line, inner, 1)),
    hintLine,
  ]
  // A window too short for all of it keeps the input and the hints.
  const cut = Math.max(0, lower.length - (rows - 1))
  lower = lower.slice(cut)
  const chatHeight = Math.max(0, rows - 1 - lower.length)
  const { chat, owners } = chatRows(app, columns, chatHeight)

  let cursor: [number, number] | undefined
  const lowerTop = 1 + chatHeight
  if (app.picker) {
    cursor = popupCursor && [popupCursor[0], lowerTop + panelRows.length + popupCursor[1]]
  } else if (!card) {
    const row = input.cursor[1] - inputShift
    if (row >= 0 && row < inputRows.length) {
      cursor = [2 + input.cursor[0], lowerTop + panelRows.length + popupRows.length + 1 + row]
    }
  }
  if (cut > 0) cursor = undefined
  return { columns, rows, header: header(app, columns), chat, owners, chatTop: 1, lower, cursor }
}

/** All rows of the frame, each `columns` wide. */
export function frame(s: Screen): Line[] {
  const w = chatWidth(s.columns)
  const pad = " ".repeat(SIDE - 1)
  return [
    s.header,
    ...s.chat.map((line) => [span("│", BORDER), span(pad), ...fill(clip(line, w), w), span(pad), span("│", BORDER)]),
    ...s.lower,
  ]
}

/** The frame as plain text, a string per row with trailing spaces trimmed. */
export function frameText(s: Screen): string[] {
  return frame(s).map((line) => plain(line).trimEnd())
}

// The parts.

function chatRows(app: App, columns: number, height: number): { chat: Line[]; owners: (number | undefined)[] } {
  const w = chatWidth(columns)
  if (app.transcript.items.length === 0) {
    const lines = welcome(app, w)
    const top = Math.max(0, Math.floor((height - lines.length) / 3))
    const chat = Array.from({ length: height }, (_, i) => lines[i - top] ?? [])
    return { chat, owners: chat.map(() => undefined) }
  }
  const all = app.transcript.rows(w, (i) => app.isExpanded(i))
  // A blank row above the first message.
  const lines = [[], ...all.lines]
  const ownersAll: (number | undefined)[] = [undefined, ...all.owners]
  const top = app.scroll.window(lines.length, height)
  const chat: Line[] = []
  const owners: (number | undefined)[] = []
  for (let i = 0; i < height; i++) {
    chat.push(lines[top + i] ?? [])
    owners.push(ownersAll[top + i])
  }
  if (!app.scroll.following && height > 0) {
    const note = app.scroll.newBelow ? span("↓ new messages", { fg: "accent", bold: true }) : span("↓ more below", MUTED)
    const at = Math.max(0, w - width(note.text))
    chat[height - 1] = [...fill(clip(chat[height - 1]!, at), at), note]
  }
  return { chat, owners }
}

function welcome(app: App, columns: number): Line[] {
  const center = (line: Line): Line => {
    const pad = Math.max(0, Math.floor((columns - width(plain(line))) / 2))
    return clip([span(" ".repeat(pad)), ...line], columns)
  }
  const branch = app.branch()
  return [
    center([span("h7", { fg: "accent", bold: true }), span(`  v${app.version}`, MUTED)]),
    center([span(branch ? `${app.folder()} · ${branch}` : app.folder(), MUTED)]),
    [],
    center([span("Ask anything below, or type / for commands", MUTED)]),
  ]
}

interface Part {
  spans: Span[]
  /** Parts with a lower rank go first when room is short; `Infinity` stays. */
  rank: number
  /** Shown instead once the part is dropped, until `alt.rank` is. */
  alt?: Part
}

const sep = () => span(" · ", MUTED)

function join(parts: Part[], threshold: number): Span[] {
  const out: Span[] = []
  for (const part of parts) {
    const shown = part.rank > threshold ? part : part.alt && part.alt.rank > threshold ? part.alt : undefined
    if (!shown || shown.spans.length === 0) continue
    if (out.length > 0) out.push(sep())
    out.push(...shown.spans)
  }
  return out
}

function header(app: App, columns: number): Line {
  const session = app.session
  const folder = app.folder()
  const base = folder.split(/[\\/]/).filter(Boolean).pop() ?? folder
  const left: Part[] = [{ spans: [span("h7", { fg: "accent", bold: true })], rank: Infinity }]
  left.push({ spans: [span(folder)], rank: 2, alt: { spans: [span(base)], rank: 5.5 } })
  const branch = app.branch()
  if (branch) left.push({ spans: [span(branch, { fg: "magenta" })], rank: 1 })
  const elapsed = app.workingFor()
  if (elapsed !== undefined) {
    const label = app.transcript.thinking() ? "Thinking" : "Working"
    const full = working(label, elapsed)
    const short = [...shimmer(label, elapsed), span(` ${duration(elapsed)}`, MUTED)]
    left.push({ spans: full, rank: 4.5, alt: { spans: short, rank: Infinity } })
  }
  const right: Part[] = [{ spans: [span(session?.model || "default model")], rank: 8 }]
  right.push({ spans: [span(session?.mode || "default", MUTED)], rank: 3 })
  const { used, window } = app.context
  if (window > 0) right.push({ spans: [span(`${Math.round((Math.min(used, window) * 100) / window)}%`, MUTED)], rank: 6 })
  if (app.cost > 0) right.push({ spans: [span(`$${app.cost.toFixed(2)}`, MUTED)], rank: 4 })
  for (const segment of app.segments.values()) right.push({ spans: [span(segment.text, segment.style)], rank: 7 })

  const ranks = [...new Set([...left, ...right].flatMap((p) => [p.rank, p.alt?.rank ?? -1]))]
    .filter((r) => Number.isFinite(r) && r >= 0)
    .sort((a, b) => a - b)
  for (const threshold of [-1, ...ranks]) {
    const l = join(left, threshold)
    const r = join(right, threshold)
    const used = 2 + width(plain(l)) + 1 + (r.length > 0 ? 1 + width(plain(r)) : 0) + 2
    if (used + 1 <= columns || threshold === ranks[ranks.length - 1]) {
      const dashes = Math.max(1, columns - used)
      const line: Line = [span("┌ ", BORDER), ...l, span(` ${"─".repeat(dashes)}`, BORDER)]
      if (r.length > 0) line.push(span(" "), ...r)
      line.push(span(" ┐", BORDER))
      return width(plain(line)) > columns ? [...clip(line, columns - 1), span("┐", BORDER)] : line
    }
  }
  return [span("┌", BORDER), span("─".repeat(columns - 2), BORDER), span("┐", BORDER)]
}

const HINTS = ["enter send", "shift+enter newline", "/ commands", "ctrl+r chats", "ctrl+c quit", "pgup/pgdn scroll"]

function bottom(app: App, columns: number): Line {
  const toast = app.toastText()
  let words: Span[]
  if (toast) words = [span(toast, { fg: "accent", bold: true })]
  else {
    const hints = app.editing !== undefined ? ["enter allow with this input", "esc back"] : HINTS
    let text = ""
    for (let n = hints.length; n > 0; n--) {
      text = hints.slice(0, n).join(" · ")
      if (width(text) + 5 <= columns) break
      text = ""
    }
    words = text ? [span(text, MUTED)] : []
  }
  const used = 2 + width(plain(words)) + (words.length > 0 ? 1 : 0) + 1
  const line: Line = [span("└ ", BORDER), ...words]
  if (words.length > 0) line.push(span(" "))
  line.push(span(`${"─".repeat(Math.max(0, columns - used))}┘`, BORDER))
  return clip(line, columns)
}

/** `├─ title ───┤` or a plain rule. */
function rule(leftEnd: string, rightEnd: string, columns: number, title?: Span[]): Line {
  if (!title || title.length === 0) return [span(`${leftEnd}${"─".repeat(columns - 2)}${rightEnd}`, BORDER)]
  const t = clip(title, columns - 6)
  const rest = columns - 4 - width(plain(t)) - 1
  return [span(`${leftEnd}─ `, BORDER), ...t, span(` ${"─".repeat(Math.max(0, rest))}${rightEnd}`, BORDER)]
}

/** `line` between the side borders, with `pad` spaces each side. */
function side(line: Line, w: number, pad: number): Line {
  return [span("│", BORDER), span(" ".repeat(pad)), ...fill(clip(line, w), w), span(" ".repeat(pad)), span("│", BORDER)]
}

function panels(app: App, columns: number): Line[] {
  const w = chatWidth(columns)
  const rows: Line[] = []
  for (const panel of app.panels.values()) {
    rows.push(rule("├", "┤", columns, [span(panel.title, { fg: "accent", bold: true })]))
    for (const row of panel.lines) {
      for (const line of wrapHanging(row.map((s) => span(s.text, s.style)), w)) rows.push(side(line, w, SIDE - 1))
    }
  }
  return rows
}

/** A popup's box, inside the side borders. */
function box(popup: Popup, content: Line[], columns: number): Line[] {
  const w = columns - 8
  const inside = (line: Line): Line => [
    span("│ ", BORDER),
    span("│", { fg: "accent" }),
    span(" "),
    ...fill(clip(line, w), w),
    span(" "),
    span("│", { fg: "accent" }),
    span(" │", BORDER),
  ]
  const edge = (l: string, r: string, title: Span[]): Line => {
    const t = clip(title, Math.max(0, w - 2))
    const dashes = Math.max(0, columns - 7 - (t.length > 0 ? 2 + width(plain(t)) : 0))
    const out: Line = [span("│ ", BORDER), span(`${l}─`, { fg: "accent" })]
    if (t.length > 0) out.push(span(" "), ...t, span(" "))
    out.push(span(`${"─".repeat(dashes)}${r}`, { fg: "accent" }), span(" │", BORDER))
    return out
  }
  return [
    edge("╭", "╮", [span(popup.title, { bold: true })]),
    ...content.map(inside),
    edge("╰", "╯", [span(popup.hint, MUTED)]),
  ]
}
