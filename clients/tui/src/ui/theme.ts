// Every colour the TUI draws comes from a palette: names (`accent`, `t3`,
// `user_bg`, ...) to `#rrggbb`. The server sends it (the bundled themes
// plugin, or the user's); until it does, and for names it leaves out, the
// built-in ember palette here stands in. A colour may also be a `#rrggbb`
// of its own, or `fg`, the terminal's own text colour. Text without a
// colour is the terminal's own; nothing paints a background but the spans
// that ask for one (your message's band, diff lines, the selection row),
// so the window keeps the terminal's background.
// Nothing outside this module and `view/palette` names a colour value.

import { RGBA, StyledText, TextAttributes, type TextChunk } from "@opentui/core"

import { type Line, oneRow, type Style } from "../view/text"
import { FALLBACK, type Palette, hex } from "../view/palette"

/** The mouse selection: its own text and background. */
const SELECTION = { fg: "#ffffff", bg: "#5a3018" }

const cache = new Map<string, RGBA>()

function rgba(hex: string): RGBA {
  let out = cache.get(hex)
  if (!out) cache.set(hex, (out = RGBA.fromHex(hex)))
  return out
}

/** The terminal's own foreground and background: drawn as SGR 39 and 49. */
export const DEFAULT_FG = RGBA.defaultForeground()
export const DEFAULT_BG = RGBA.defaultBackground()

export function color(name: string, palette: Palette = FALLBACK): RGBA {
  const value = hex(name, palette)
  return value ? rgba(value) : DEFAULT_FG
}

export function selectionColors(): { fg: RGBA; bg: RGBA } {
  return { fg: rgba(SELECTION.fg), bg: rgba(SELECTION.bg) }
}

function attributes(style: Style): number {
  let bits = TextAttributes.NONE
  if (style.bold) bits |= TextAttributes.BOLD
  if (style.italic) bits |= TextAttributes.ITALIC
  if (style.strike) bits |= TextAttributes.STRIKETHROUGH
  if (style.underline) bits |= TextAttributes.UNDERLINE
  return bits
}

/**
 * A span as an OpenTUI chunk: the terminal's foreground unless it has a
 * colour, and the terminal's background unless it asks for one.
 */
export function chunk(text: string, style: Style | undefined, palette: Palette = FALLBACK): TextChunk {
  const fg = style?.fg ? color(style.fg, palette) : style?.dim ? color("t3", palette) : DEFAULT_FG
  const bg = style?.bg ? color(style.bg, palette) : DEFAULT_BG
  const out: TextChunk = { __isChunk: true, text, fg, bg: bg === DEFAULT_FG ? DEFAULT_BG : bg }
  if (style?.link) out.link = { url: oneRow(style.link) }
  if (style) out.attributes = attributes(style)
  return out
}

/** Lines as one styled text, a row each. */
export function styledText(lines: Line[], palette: Palette = FALLBACK): StyledText {
  const chunks: TextChunk[] = []
  lines.forEach((line, i) => {
    if (i > 0) chunks.push(chunk("\n", undefined, palette))
    // Whatever path made a row, nothing in it reaches the terminal as a command or a line break.
    for (const s of line) {
      const text = oneRow(s.text)
      if (text) chunks.push(chunk(text, s.style, palette))
    }
  })
  return new StyledText(chunks)
}
