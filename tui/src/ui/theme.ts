// The two themes and styles to OpenTUI text chunks. Text without a colour
// is the terminal's own foreground on its own background; the theme adds
// one accent, muted text, borders and two quiet surfaces.

import { RGBA, StyledText, TextAttributes, type TextChunk } from "@opentui/core"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { Color, Line, Style } from "../view/text"

export type ThemeName = "dark" | "light"

const PALETTES: Record<ThemeName, Record<Color, string>> = {
  dark: {
    accent: "#7aa2f7",
    green: "#9ece6a",
    red: "#f7768e",
    yellow: "#e0af68",
    blue: "#7aa2f7",
    magenta: "#bb9af7",
    cyan: "#7dcfff",
    muted: "#7f8699",
    border: "#3b4261",
    surface: "#1f2335",
    code: "#16161e",
  },
  light: {
    accent: "#2e5bd8",
    green: "#2f7d32",
    red: "#c4314b",
    yellow: "#9a6700",
    blue: "#2e5bd8",
    magenta: "#8250df",
    cyan: "#0e7490",
    muted: "#6b7280",
    border: "#c3c8d4",
    surface: "#eef1f8",
    code: "#f3f4f6",
  },
}

const cache = new Map<string, RGBA>()

export function color(name: Color, theme: ThemeName): RGBA {
  const hex = PALETTES[theme][name]
  let rgba = cache.get(hex)
  if (!rgba) cache.set(hex, (rgba = RGBA.fromHex(hex)))
  return rgba
}

function attributes(style: Style): number {
  let bits = TextAttributes.NONE
  if (style.bold) bits |= TextAttributes.BOLD
  if (style.italic) bits |= TextAttributes.ITALIC
  if (style.strike) bits |= TextAttributes.STRIKETHROUGH
  if (style.underline) bits |= TextAttributes.UNDERLINE
  return bits
}

export function chunk(text: string, style: Style | undefined, theme: ThemeName): TextChunk {
  const fg = style?.fg ? color(style.fg, theme) : style?.dim ? color("muted", theme) : RGBA.defaultForeground()
  const out: TextChunk = { __isChunk: true, text, fg }
  if (style?.bg) out.bg = color(style.bg, theme)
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
 * The theme: `H7_THEME`, else `theme = "dark" | "light"` in the H7 home's
 * `config.toml`, else what the terminal says its background is, else dark.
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
