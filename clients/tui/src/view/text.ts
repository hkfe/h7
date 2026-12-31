// Styled text as the TUI draws it: lines of spans, measured in terminal
// columns, wrapped to a width. Nothing here knows about OpenTUI.

import type { Anim } from "../model"

/**
 * A colour: a palette name (`accent`, `t3`, `user_bg`, ...), a `#rrggbb`,
 * or `fg`, the terminal's own text colour. The theme module resolves it.
 */
export type Color = string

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
  /** What a click on the span does, whatever row it wrapped to: `see-all` opens the tool in the pager. */
  action?: "see-all"
  /** The span moves (a spinner, a pulse, a sweep, a fade): `view/motion` draws it each frame. */
  anim?: Anim
  /** For a client without colour: `anim` only spins or counts, and sets no colour. */
  mono?: boolean
}

export interface Span {
  text: string
  style?: Style
}

export type Line = Span[]

export const span = (text: string, style?: Style): Span => (style ? { text, style } : { text })

/**
 * `items` added to the end of `out`, one at a time: `push(...items)` passes
 * each as an argument, and a huge list (a 750k-line edit) overflows the stack.
 */
export function append<T>(out: T[], items: readonly T[]): T[] {
  for (const item of items) out.push(item)
  return out
}

export const DIM: Style = { dim: true }
export const BOLD: Style = { bold: true }
export const ACCENT: Style = { fg: "accent" }

/** A style by palette name, with bold. */
export const ink = (fg: Color, more: Style = {}): Style => ({ fg, ...more })

/** A line's text without styles. */
export function plain(line: Line): string {
  return line.map((s) => s.text).join("")
}

/**
 * Characters that draw as nothing, or as something they are not: tabs and
 * other controls, bidi controls, zero-width and other format characters,
 * variation selectors, Hangul fillers and all else Unicode says may be
 * ignored, line and paragraph separators. Not those an emoji is drawn
 * with: U+FE0F after a pictograph, and a joiner between two (as in 👨‍💻).
 */
export const UNSEEN =
  /(?!(?<=\p{Extended_Pictographic})\uFE0F)(?!(?<=\p{Extended_Pictographic}\uFE0F?\p{Emoji_Modifier}?)\u200D(?=\p{Extended_Pictographic}))[\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}\u2028\u2029]/gu

/** True when `text` has a character that draws as nothing, or as something else. */
export const hasUnseen = (text: string): boolean => new RegExp(UNSEEN.source, "u").test(text)

/** Columns `text` takes in a terminal. */
export function width(text: string): number {
  return Bun.stringWidth(text)
}

const segmenter = new Intl.Segmenter(undefined, { granularity: "grapheme" })

/**
 * `text` as graphemes, what a terminal draws as one character: an emoji
 * with its variation selector, skin tone or joiners, a letter with its
 * marks. Measured and cut whole, so none is split across rows.
 */
export function graphemes(text: string): string[] {
  // Nothing that joins (all below the combining marks): one code point each, faster.
  if (/^[\u0000-\u02ff]*$/.test(text)) return Array.from(text)
  return Array.from(segmenter.segment(text), (s) => s.segment)
}

/** `line` padded with spaces in `style` to `columns`. */
export function fill(line: Line, columns: number, style?: Style): Line {
  const used = width(plain(line))
  return used >= columns ? line : [...line, span(" ".repeat(columns - used), style)]
}

/** Control characters, and the bidi controls that reorder what follows. */
const CONTROLS = /[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu

/**
 * `text` safe to draw on one row: tabs become spaces (as `wrap` does)
 * and other control characters, newlines included, are dropped.
 */
export function oneRow(text: string): string {
  return text.replace(/\t/g, "    ").replace(CONTROLS, "")
}

/** `line` cut to at most `columns`, with no control characters. */
export function clip(line: Line, columns: number): Line {
  const out: Line = []
  let used = 0
  for (const s of line) {
    if (used >= columns) break
    let text = ""
    for (const c of graphemes(oneRow(s.text))) {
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

/** `14:05`, local time. */
export function timeOfDay(ms: number): string {
  const d = new Date(ms)
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`
}

const DAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]

/** {@link timeOfDay} of a time to come, with its day when that is not today: `Sat 14:05`, `3 Jan 14:05` from a week on. */
export function timeAhead(ms: number, now: number): string {
  const d = new Date(ms)
  const midnight = new Date(now)
  midnight.setHours(0, 0, 0, 0)
  // Rounded: a day the clocks change has 23 or 25 hours.
  const days = Math.round((new Date(ms).setHours(0, 0, 0, 0) - midnight.getTime()) / 86_400_000)
  if (days === 0) return timeOfDay(ms)
  return `${days > 0 && days < 7 ? DAYS[d.getDay()] : `${d.getDate()} ${MONTHS[d.getMonth()]}`} ${timeOfDay(ms)}`
}

/** At most `max` characters, with `…` when cut. */
export function cut(text: string, max: number): string {
  const chars = [...text]
  if (chars.length <= max) return text
  return chars.slice(0, Math.max(0, max - 1)).join("") + "…"
}

/** `text` cut to `columns`, with `…` when cut, and no control characters. */
export function cutTo(text: string, columns: number): string {
  text = oneRow(text)
  if (width(text) <= columns) return text
  let out = ""
  let used = 0
  for (const c of graphemes(text)) {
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

/** Like `wrap`, but a space where a row breaks starts the next row: none is lost. */
export function wrapKeep(line: Line, columns: number): Line[] {
  return wrapIndented(line, columns, 0, true)
}

/** Like `wrap`, but rows after the first line up after the gutter span. */
export function wrapHanging(line: Line, columns: number): Line[] {
  const hang = line.length >= 2 ? Math.min(width(line[0]!.text), Math.floor(columns / 2)) : 0
  return wrapIndented(line, columns, hang)
}

function wrapIndented(line: Line, columns: number, hang: number, keep = false): Line[] {
  columns = Math.max(1, columns)
  const cells: Cell[] = []
  for (const s of line) {
    for (const ch of graphemes(s.text)) {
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
      next = keep ? end : end + 1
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

/** A style a plugin sent: colours by palette name or `#rrggbb`. */
export function pluginStyle(style?: {
  fg?: string
  bg?: string
  bold?: boolean
  dim?: boolean
  italic?: boolean
  underline?: boolean
  spin?: boolean
  anim?: Anim
}): Style | undefined {
  if (!style) return undefined
  const out: Style = {}
  if (style.fg) out.fg = style.fg
  if (style.bg) out.bg = style.bg
  if (style.dim && !style.fg) out.fg = "t3"
  if (style.bold) out.bold = true
  if (style.italic) out.italic = true
  if (style.underline) out.underline = true
  // `spin` is the spinner preset.
  if (style.anim) out.anim = style.anim
  else if (style.spin) out.anim = { preset: "spinner" }
  return out
}
