// Styled text as the TUI draws it: lines of spans, measured in terminal
// columns, wrapped to a width. Nothing here knows about OpenTUI.

/** Named colours plugins may use; the theme picks their shades. */
export type PluginColor = "accent" | "green" | "red" | "yellow" | "blue" | "magenta" | "cyan"

/**
 * Every named colour. Text without a colour is the terminal's own
 * foreground, and nothing has a background but the few that may:
 * `added` and `removed` (diff lines). The selection is the window's.
 */
export type Color =
  | PluginColor
  /** The terminal's default foreground. */
  | "fg"
  /** Secondary text: hints, borders, summaries. */
  | "dim"
  /** Inline code and what waits on the user (Claude Code's blue-violet). */
  | "violet"
  /** Diff line backgrounds. */
  | "added"
  | "removed"

export interface Style {
  fg?: Color
  bg?: Color
  bold?: boolean
  /** Dim text: the theme's dim grey unless `fg` is set. */
  dim?: boolean
  italic?: boolean
  strike?: boolean
  underline?: boolean
  /** A link the terminal can open (OSC 8). */
  link?: string
}

export interface Span {
  text: string
  style?: Style
}

export type Line = Span[]

export const span = (text: string, style?: Style): Span => (style ? { text, style } : { text })

export const DIM: Style = { dim: true }
export const BOLD: Style = { bold: true }
export const ACCENT: Style = { fg: "accent" }

/** A line's text without styles. */
export function plain(line: Line): string {
  return line.map((s) => s.text).join("")
}

/** Columns `text` takes in a terminal. */
export function width(text: string): number {
  return Bun.stringWidth(text)
}

/** `line` padded with spaces in `style` to `columns`. */
export function fill(line: Line, columns: number, style?: Style): Line {
  const used = width(plain(line))
  return used >= columns ? line : [...line, span(" ".repeat(columns - used), style)]
}

/** `line` cut to at most `columns`. */
export function clip(line: Line, columns: number): Line {
  const out: Line = []
  let used = 0
  for (const s of line) {
    if (used >= columns) break
    let text = ""
    for (const c of s.text) {
      const w = width(c)
      if (used + w > columns) break
      text += c
      used += w
    }
    if (text) out.push(span(text, s.style))
  }
  return out
}

/** `style` added under every span's own style. */
export function styled(line: Line, style: Style): Line {
  return line.map((s) => span(s.text, { ...style, ...s.style }))
}

/** At most `max` characters, with `…` when cut. */
export function cut(text: string, max: number): string {
  const chars = [...text]
  if (chars.length <= max) return text
  return chars.slice(0, Math.max(0, max - 1)).join("") + "…"
}

/** `text` cut to `columns`, with `…` when cut. */
export function cutTo(text: string, columns: number): string {
  if (width(text) <= columns) return text
  let out = ""
  let used = 0
  for (const c of text) {
    const w = width(c)
    if (used + w + 1 > columns) break
    out += c
    used += w
  }
  return out + "…"
}

type Cell = { c: string; style?: Style }

/**
 * Wraps `line` to `columns`, at spaces where it can. Tabs become spaces
 * and other control characters are dropped, so nothing reaches the
 * terminal as a command.
 */
export function wrap(line: Line, columns: number): Line[] {
  return wrapIndented(line, columns, 0)
}

/** Like `wrap`, but rows after the first line up after the gutter span. */
export function wrapHanging(line: Line, columns: number): Line[] {
  const hang = line.length >= 2 ? Math.min(width(line[0]!.text), Math.floor(columns / 2)) : 0
  return wrapIndented(line, columns, hang)
}

function wrapIndented(line: Line, columns: number, hang: number): Line[] {
  columns = Math.max(1, columns)
  const cells: Cell[] = []
  for (const s of line) {
    for (const ch of s.text) {
      if (ch === "\t") for (let i = 0; i < 4; i++) cells.push({ c: " ", style: s.style })
      else if (!/\p{Cc}/u.test(ch)) cells.push({ c: ch, style: s.style })
    }
  }
  const rows: Line[] = []
  let start = 0
  while (start < cells.length) {
    const indent = rows.length === 0 ? 0 : hang
    const room = Math.max(1, columns - indent)
    let used = 0
    let end = start
    let lastSpace = -1
    while (end < cells.length) {
      const w = width(cells[end]!.c)
      if (used + w > room) break
      if (cells[end]!.c === " ") lastSpace = end
      used += w
      end++
    }
    let next = end
    if (end < cells.length && cells[end]!.c === " ") {
      next = end + 1
    } else if (end < cells.length && lastSpace > start) {
      end = lastSpace + 1
      next = end
    }
    if (end === start) {
      end++
      next = end
    }
    const piece = row(cells.slice(start, end))
    if (indent > 0) piece.unshift(span(" ".repeat(indent)))
    rows.push(piece)
    start = next
  }
  if (rows.length === 0) rows.push([])
  return rows
}

function row(cells: Cell[]): Line {
  const spans: Line = []
  for (const cell of cells) {
    const last = spans[spans.length - 1]
    if (last && last.style === cell.style) last.text += cell.c
    else spans.push(span(cell.c, cell.style))
  }
  return spans
}

const COLORS = new Set<string>(["accent", "green", "red", "yellow", "blue", "magenta", "cyan"] satisfies PluginColor[])

/** A style a plugin sent; its `fg: "dim"` is the dim attribute. */
export function pluginStyle(style?: { fg?: string; bold?: boolean; dim?: boolean; italic?: boolean }): Style | undefined {
  if (!style) return undefined
  const out: Style = {}
  if (style.fg && COLORS.has(style.fg)) out.fg = style.fg as PluginColor
  if (style.fg === "dim" || style.dim) out.dim = true
  if (style.bold) out.bold = true
  if (style.italic) out.italic = true
  return out
}
