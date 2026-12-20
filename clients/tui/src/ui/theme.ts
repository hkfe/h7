// Every colour the TUI draws comes from a palette: names (`accent`, `t3`,
// `user_bg`, ...) to `#rrggbb`. The server sends it (the bundled themes
// plugin, or the user's); until it does, and for names it leaves out, the
// built-in ember palette here stands in. A colour may also be a `#rrggbb`
// of its own, or `fg`, the terminal's own text colour. Text without a
// colour is the terminal's own; nothing paints a background but the spans
// that ask for one (your message's band, diff lines, the selection row),
// so the window keeps the terminal's background.
// Nothing outside this module names a colour value.

import { RGBA, StyledText, TextAttributes, type TextChunk } from "@opentui/core"

import { type Line, oneRow, type Style } from "../view/text"

/** Colour names to `#rrggbb`. */
export type Palette = Record<string, string>

/** The ember palette: the server's themes plugin sends the same. */
export const FALLBACK: Palette = {
  bg: "#0c0c0c",
  fg: "#cccccc",
  t0: "#ececec",
  t0b: "#f2f2f2",
  t1: "#cccccc",
  t2: "#8c8c8c",
  t3: "#5f5f5f",
  t4: "#363636",
  hair: "#262626",
  faint: "#1f1f1f",
  cursor: "#d0d0d0",
  accent: "#ff8f40",
  accent_dim: "#a8602e",
  accent_deep: "#5a3018",
  user_bg: "#2a1d13",
  user_mark: "#ff8f40",
  user_fg: "#fff4ea",
  assistant: "#d2ccc6",
  strong: "#f6f2ee",
  code: "#ffb27a",
  heading: "#ff9a52",
  code_kw: "#ff8f40",
  code_str: "#c9c48a",
  lnum: "#4a4440",
  tool_text: "#a8a29c",
  look: "#e2bf8a",
  edit: "#ff8f40",
  create: "#ffc48a",
  run: "#a3cf8a",
  fail: "#ef7a68",
  web: "#8fc1b6",
  mcp: "#d6a7d0",
  agent: "#e7a87c",
  think: "#9d8f84",
  think_txt: "#857a72",
  plan: "#ff8f40",
  ok: "#a3cf8a",
  err: "#ef7a68",
  err_dim: "#b0645a",
  add_fg: "#a3cf8a",
  del_fg: "#ef7a68",
  add_bg: "#15200f",
  del_bg: "#2a1512",
  diff_txt: "#d6d0ca",
  sel_bg: "#2e2016",
  meter_on: "#ff8f40",
  meter_off: "#2e2a27",
  agent_band: "#1b1511",
  agent_rail: "#4a3526",
  head_bg: "#3a2214",
  badge_bg: "#ff8f40",
  badge_fg: "#1a0e06",
  src_h7: "#ff8f40",
  src_claude: "#e2bf8a",
  src_user: "#ffc48a",
  src_project: "#a3cf8a",
  src_skill: "#d6a7d0",
  src_plugin: "#8fc1b6",
  src_script: "#e7a87c",
  gold: "#ffd08a",
  forge_1: "#ffd08a",
  forge_2: "#ffa552",
  forge_3: "#f47d30",
  forge_4: "#c9561d",
  forge_light: "#fff3dc",
}

/** Older plugin colour names, and the TUI's own few, as palette names. */
const ALIASES: Record<string, string> = {
  green: "ok",
  red: "err",
  yellow: "accent",
  dim: "t3",
  violet: "code",
  blue: "web",
  cyan: "web",
  magenta: "mcp",
  added: "add_bg",
  removed: "del_bg",
}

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

/** `#rrggbb` for a colour name or value, or `undefined` for the terminal's own. */
export function hex(name: string, palette: Palette = FALLBACK): string | undefined {
  if (name === "fg") return undefined
  if (/^#[0-9a-fA-F]{6}$/.test(name)) return name
  const key = own(ALIASES, name) ?? name
  return own(palette, key) ?? own(FALLBACK, key)
}

/** `map[key]` only when `map` has it itself: `constructor` and the like are not names. */
export function own<T>(map: Record<string, T>, key: string): T | undefined {
  return Object.hasOwn(map, key) ? map[key] : undefined
}

export function color(name: string, palette: Palette = FALLBACK): RGBA {
  const value = hex(name, palette)
  return value ? rgba(value) : DEFAULT_FG
}

/** `#rgb` or `#rrggbb` as `#rrggbb`, or undefined for anything else. */
function fullHex(value: string): string | undefined {
  if (/^#[0-9a-fA-F]{6}$/.test(value)) return value
  if (/^#[0-9a-fA-F]{3}$/.test(value)) return `#${[...value.slice(1)].map((c) => c + c).join("")}`.toLowerCase()
  return undefined
}

/**
 * A theme's colours as the palette takes them: `#rgb` grows to `#rrggbb`,
 * a palette name or alias (`user_mark = "accent"`) becomes that colour,
 * and anything else is left out, so the built-in one is used. `bad` names
 * what was left out.
 */
export function themeColors(colors: Record<string, unknown>): { palette: Palette; bad: string[] } {
  const mine: Palette = {}
  const bad: string[] = []
  const named: [string, string][] = []
  for (const [key, value] of Object.entries(colors)) {
    const full = typeof value === "string" ? fullHex(value) : undefined
    if (full) mine[key] = full
    else if (typeof value === "string") named.push([key, value])
    else bad.push(key)
  }
  for (const [key, value] of named) {
    const name = own(ALIASES, value) ?? value
    const found = own(mine, name) ?? own(FALLBACK, name)
    if (found && value !== "fg") mine[key] = found
    else bad.push(`${key} = ${value}`)
  }
  return { palette: { ...FALLBACK, ...mine }, bad }
}

/** `a` mixed towards `b` by `t` (0 to 1); colours by name or value. */
export function mix(a: string, b: string, t: number, palette: Palette = FALLBACK): string {
  const ca = fullHex(hex(a, palette) ?? "") ?? FALLBACK.fg!
  const cb = fullHex(hex(b, palette) ?? "") ?? FALLBACK.fg!
  if (ca === cb || t <= 0) return ca
  if (t >= 1) return cb
  const part = (c: string, i: number) => Number.parseInt(c.slice(1 + 2 * i, 3 + 2 * i), 16)
  const out = [0, 1, 2].map((i) => Math.round(part(ca, i) + (part(cb, i) - part(ca, i)) * Math.min(1, Math.max(0, t))))
  return `#${out.map((n) => n.toString(16).padStart(2, "0")).join("")}`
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
