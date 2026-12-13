// Styles to OpenTUI text chunks. Colour is used sparingly: "dim" is the
// terminal's own faint text, and the colours are the terminal's palette
// slots, so they read well on any background.

import { RGBA, StyledText, TextAttributes, type TextChunk } from "@opentui/core"

import type { Color, Line, Style } from "../view/text"

export type ThemeName = "dark" | "light"

const SLOTS: Record<Exclude<Color, "accent">, number> = { red: 1, green: 2, yellow: 3, blue: 4, magenta: 5, cyan: 6 }

function color(name: Color, theme: ThemeName): RGBA {
  const slot = name === "accent" ? (theme === "light" ? SLOTS.blue : SLOTS.cyan) : SLOTS[name]
  return RGBA.fromIndex(slot)
}

function attributes(style: Style): number {
  let bits = TextAttributes.NONE
  if (style.bold) bits |= TextAttributes.BOLD
  if (style.dim) bits |= TextAttributes.DIM
  if (style.italic) bits |= TextAttributes.ITALIC
  if (style.strike) bits |= TextAttributes.STRIKETHROUGH
  return bits
}

export function chunk(text: string, style: Style | undefined, theme: ThemeName): TextChunk {
  // Without a colour, the terminal's own foreground, not OpenTUI's white.
  const out: TextChunk = { __isChunk: true, text, fg: style?.fg ? color(style.fg, theme) : RGBA.defaultForeground() }
  if (style) out.attributes = attributes(style)
  return out
}

/** Lines as one styled text, a row each. */
export function styledText(lines: Line[], theme: ThemeName = "dark"): StyledText {
  const chunks: TextChunk[] = []
  lines.forEach((line, i) => {
    if (i > 0) chunks.push(chunk("\n", undefined, theme))
    for (const s of line) if (s.text) chunks.push(chunk(s.text, s.style, theme))
  })
  return new StyledText(chunks)
}
