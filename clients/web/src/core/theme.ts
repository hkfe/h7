// Every colour the web client draws comes from a palette: names (`accent`,
// `t3`, `user_bg`, ...) to `#rrggbb`, the same names the TUI uses. The
// server sends it in a `theme` UI piece (the themes plugin, or the user's
// own); until it does, and for names it leaves out, the built-in ember
// palette stands in. Each name becomes a CSS custom property on the root
// element (`accent_dim` -> `--h7-accent-dim`), and the stylesheets use only
// those properties.
//
// Nothing outside this module names a colour value (test/core/colours.test.ts
// checks it), and FALLBACK is the TUI's (test/core/theme.test.ts keeps the
// two equal).

/** Colour names to `#rrggbb`. */
export type Palette = Record<string, string>

/** The ember palette: clients/tui/src/ui/theme.ts FALLBACK, entry for entry. */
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

/** Older plugin colour names, as palette names (the TUI's ALIASES). */
export const ALIASES: Record<string, string> = {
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

/**
 * Colours the web client needs that the palette has no name for, as
 * palette names: what the page is made of. A theme may set any of them
 * by name; otherwise they follow the palette entry named here.
 */
export const WEB_DEFAULTS: Record<string, string> = {
  // The sidebar and cards sit one step above the page.
  surface: "faint",
  // Borders and dividers.
  line: "hair",
  // Text selected with the mouse.
  select_bg: "accent_deep",
  select_fg: "t0b",
}

/** `#rgb` or `#rrggbb` as lowercase `#rrggbb`, or undefined for anything else. */
export function fullHex(value: string): string | undefined {
  if (/^#[0-9a-fA-F]{6}$/.test(value)) return value.toLowerCase()
  if (/^#[0-9a-fA-F]{3}$/.test(value)) return `#${[...value.slice(1)].map((c) => c + c).join("")}`.toLowerCase()
  return undefined
}

/** `#rrggbb` for a colour name (or alias) or value, from `palette`, else FALLBACK. */
export function hex(name: string, palette: Palette = FALLBACK): string | undefined {
  const own = fullHex(name)
  if (own) return own
  const key = ALIASES[name] ?? name
  return palette[key] ?? FALLBACK[key]
}

/**
 * A theme's colours as the palette takes them, as the TUI does: `#rgb`
 * grows to `#rrggbb`, a palette name or alias (`user_mark = "accent"`)
 * becomes that colour, and anything else is left out so the built-in one
 * is used. `bad` names what was left out.
 */
export function themeColors(colors: Record<string, unknown>): { palette: Palette; bad: string[] } {
  const own: Palette = {}
  const bad: string[] = []
  const named: [string, string][] = []
  for (const [key, value] of Object.entries(colors)) {
    const full = typeof value === "string" ? fullHex(value) : undefined
    if (full) own[key] = full
    else if (typeof value === "string") named.push([key, value])
    else bad.push(key)
  }
  for (const [key, value] of named) {
    const name = ALIASES[value] ?? value
    const found = own[name] ?? FALLBACK[name]
    if (found && value !== "fg") own[key] = found
    else bad.push(`${key} = ${value}`)
  }
  return { palette: { ...FALLBACK, ...own }, bad }
}

/** `a` mixed towards `b` by `t` (0 to 1); colours by name or value. */
export function mix(a: string, b: string, t: number, palette: Palette = FALLBACK): string {
  const ca = hex(a, palette) ?? FALLBACK.fg!
  const cb = hex(b, palette) ?? FALLBACK.fg!
  if (ca === cb || t <= 0) return ca
  if (t >= 1) return cb
  const part = (c: string, i: number) => Number.parseInt(c.slice(1 + 2 * i, 3 + 2 * i), 16)
  const out = [0, 1, 2].map((i) => Math.round(part(ca, i) + (part(cb, i) - part(ca, i)) * t))
  return `#${out.map((n) => n.toString(16).padStart(2, "0")).join("")}`
}

/** The CSS custom property for a palette name: `accent_dim` -> `--h7-accent-dim`. */
export function cssVar(name: string): string {
  return `--h7-${name.replace(/_/g, "-")}`
}

/** `var(--h7-...)` for a palette name, for inline styles. */
export function color(name: string): string {
  return `var(${cssVar(ALIASES[name] ?? name)})`
}

/** Every custom property a palette sets: its own names, then the web-only ones. */
export function cssVars(palette: Palette): Record<string, string> {
  const full = { ...FALLBACK, ...palette }
  const out: Record<string, string> = {}
  for (const [name, value] of Object.entries(full)) out[cssVar(name)] = value
  for (const [name, from] of Object.entries(WEB_DEFAULTS)) {
    out[cssVar(name)] = full[name] ?? full[from] ?? FALLBACK[from]!
  }
  return out
}

/** Something with a `style.setProperty`: the root element, or a test's stand-in. */
export interface Styled {
  style: { setProperty(name: string, value: string): void }
}

/** Puts `palette` on `root` (the document element by default). */
export function applyPalette(palette: Palette, root: Styled = document.documentElement): void {
  for (const [name, value] of Object.entries(cssVars(palette))) root.style.setProperty(name, value)
}
