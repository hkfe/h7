// Every colour the TUI draws, in one place: Tokyo Night (night) for dark
// terminals and Tokyo Night Day for light ones. The TUI paints its own
// background and foreground, so it looks the same whatever colours the
// terminal has. Nothing outside this module names a colour value.

import { RGBA, StyledText, TextAttributes, type TextChunk } from "@opentui/core"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { Color, Line, Style } from "../view/text"

export type ThemeName = "dark" | "light"

/** Every named colour's shade. */
export type Palette = Record<Color, string>

const PALETTES: Record<ThemeName, Palette> = {
  // https://github.com/folke/tokyonight.nvim, the "night" style.
  dark: {
    bg: "#1a1b26",
    panel: "#16161e",
    surface: "#1f2335",
    code: "#1f2335",
    highlight: "#292e42",
    fg: "#c0caf5",
    muted: "#737aa2",
    dim: "#565f89",
    border: "#3b4261",
    selection: "#283457",
    accent: "#7aa2f7",
    blue: "#7aa2f7",
    magenta: "#bb9af7",
    cyan: "#7dcfff",
    green: "#9ece6a",
    red: "#f7768e",
    orange: "#ff9e64",
    yellow: "#e0af68",
  },
  // The "day" style.
  light: {
    bg: "#e1e2e7",
    panel: "#d0d5e3",
    surface: "#d5d9e6",
    code: "#d0d5e3",
    highlight: "#c4c8da",
    fg: "#3760bf",
    muted: "#6172b0",
    dim: "#848cb5",
    border: "#a8aecb",
    selection: "#b6bfe2",
    accent: "#2e7de9",
    blue: "#2e7de9",
    magenta: "#9854f1",
    cyan: "#007197",
    green: "#587539",
    red: "#f52a65",
    orange: "#b15c00",
    yellow: "#8c6c3e",
  },
}

export function palette(theme: ThemeName): Palette {
  return PALETTES[theme]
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

/**
 * A span as an OpenTUI chunk. Every chunk has a real foreground and
 * background, never the terminal's defaults: a selection drawn over the
 * terminal's defaults swaps them, and dark text on the dark background
 * reads as nothing.
 */
export function chunk(text: string, style: Style | undefined, theme: ThemeName, bg: Color = "bg"): TextChunk {
  const fg = color(style?.fg ?? (style?.dim ? "dim" : "fg"), theme)
  const out: TextChunk = { __isChunk: true, text, fg, bg: color(style?.bg ?? bg, theme) }
  if (style?.link) out.link = { url: style.link }
  if (style) out.attributes = attributes(style)
  return out
}

/** Lines as one styled text, a row each, on `bg` where a span sets none. */
export function styledText(lines: Line[], theme: ThemeName = "dark", bg: Color = "bg"): StyledText {
  const chunks: TextChunk[] = []
  lines.forEach((line, i) => {
    if (i > 0) chunks.push(chunk("\n", undefined, theme, bg))
    for (const s of line) if (s.text) chunks.push(chunk(s.text, s.style, theme, bg))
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
