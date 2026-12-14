// Every colour the TUI draws, in one place. There is one theme, the
// terminal's: text is the terminal's own foreground on its own background,
// and the TUI never paints a background but on diff lines and the mouse
// selection. H7's accent is a teal; it and a handful of other colours
// have a shade for dark terminals and one for light ones; the terminal
// says which it is.
// Nothing outside this module names a colour value.

import { RGBA, StyledText, TextAttributes, type TextChunk } from "@opentui/core"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { Color, Line, Style } from "../view/text"

/** Which shades: for a dark terminal background or a light one. */
export type ThemeName = "dark" | "light"

/** Every named colour's shade; `fg` is the terminal's own. */
export type Palette = Record<Exclude<Color, "fg">, string>

const PALETTES: Record<ThemeName, Palette> = {
  dark: {
    accent: "#2ac3de",
    dim: "#999999",
    violet: "#b1b9f9",
    green: "#4eba65",
    red: "#ff6b80",
    yellow: "#ffc107",
    blue: "#6fa8ff",
    magenta: "#c678dd",
    cyan: "#56b6c2",
    added: "#1f4a2a",
    removed: "#5a2330",
  },
  light: {
    accent: "#007f91",
    dim: "#6b6b6b",
    violet: "#5769f7",
    green: "#2c7a39",
    red: "#ab2b3f",
    yellow: "#966c1e",
    blue: "#2f6fdd",
    magenta: "#a626a4",
    cyan: "#0e7c86",
    added: "#d3f3d9",
    removed: "#fbdde1",
  },
}

/** The mouse selection: its own text and background, so it reads on any terminal. */
const SELECTION: Record<ThemeName, { fg: string; bg: string }> = {
  dark: { fg: "#ffffff", bg: "#264f78" },
  light: { fg: "#000000", bg: "#add6ff" },
}

/** The colours that may paint a background. */
export const BACKGROUNDS: readonly Color[] = ["added", "removed"]

export function palette(theme: ThemeName): Palette {
  return PALETTES[theme]
}

const cache = new Map<string, RGBA>()

function rgba(hex: string): RGBA {
  let out = cache.get(hex)
  if (!out) cache.set(hex, (out = RGBA.fromHex(hex)))
  return out
}

/** The terminal's own foreground and background: drawn as SGR 39 and 49. */
export const DEFAULT_FG = RGBA.defaultForeground()
export const DEFAULT_BG = RGBA.defaultBackground()

export function color(name: Color, theme: ThemeName): RGBA {
  return name === "fg" ? DEFAULT_FG : rgba(PALETTES[theme][name])
}

export function selectionColors(theme: ThemeName): { fg: RGBA; bg: RGBA } {
  return { fg: rgba(SELECTION[theme].fg), bg: rgba(SELECTION[theme].bg) }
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
 * colour, and the terminal's background unless it is a diff line.
 */
export function chunk(text: string, style: Style | undefined, theme: ThemeName): TextChunk {
  const fg = style?.fg ? color(style.fg, theme) : style?.dim ? color("dim", theme) : DEFAULT_FG
  const bg = style?.bg && BACKGROUNDS.includes(style.bg) ? color(style.bg, theme) : DEFAULT_BG
  const out: TextChunk = { __isChunk: true, text, fg, bg }
  if (style?.link) out.link = { url: style.link }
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

/**
 * Dark or light shades: `H7_THEME`, else `theme = "dark" | "light"` in the
 * H7 home's `config.toml`, else what the terminal says its background is,
 * else dark.
 */
export function pickTheme(options: { env?: string; home: string; detected?: string | null }): ThemeName {
  const valid = (v: string | undefined | null): v is ThemeName => v === "dark" || v === "light"
  if (valid(options.env)) return options.env
  let configured: string | undefined
  try {
    const text = readFileSync(join(options.home, "config.toml"), "utf8")
    configured = /^\s*theme\s*=\s*["']([a-z]+)["']/m.exec(text)?.[1]
  } catch {
    // No config: not configured.
  }
  if (valid(configured)) return configured
  return options.detected === "light" ? "light" : "dark"
}
