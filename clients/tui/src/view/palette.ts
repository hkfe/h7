// Every colour the TUI draws comes from a palette: names (`accent`, `t3`,
// `user_bg`, ...) to `#rrggbb`. The server sends it (the bundled themes
// plugin, or the user's); until it does, and for names it leaves out, the
// built-in ember palette here stands in. A colour may also be a `#rrggbb`
// of its own, or `fg`, the terminal's own text colour. Text without a
// colour is the terminal's own; nothing paints a background but the spans
// that ask for one (your message's band, diff lines, the selection row),
// so the window keeps the terminal's background.
// Pure data and colour math: the drawing side (`ui/theme`) turns these into
// terminal colours.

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
  accent: "#ff6a1f",
  accent_dim: "#a8562e",
  accent_deep: "#5a2b18",
  user_bg: "#2a1b13",
  user_mark: "#ff6a1f",
  user_fg: "#fff4ea",
  assistant: "#d2ccc6",
  strong: "#f6f2ee",
  code: "#ffa87a",
  heading: "#ff8c52",
  code_kw: "#ff6a1f",
  code_str: "#c9c48a",
  lnum: "#4a4440",
  tool_text: "#a8a29c",
  look: "#e2bf8a",
  edit: "#ff6a1f",
  create: "#ffbb8a",
  run: "#a3cf8a",
  fail: "#ef7a68",
  web: "#8fc1b6",
  mcp: "#d6a7d0",
  agent: "#e7a07c",
  think: "#9d8f84",
  think_txt: "#857a72",
  plan: "#ff6a1f",
  ok: "#a3cf8a",
  err: "#ef7a68",
  err_dim: "#b0645a",
  add_fg: "#a3cf8a",
  del_fg: "#ef7a68",
  add_bg: "#15200f",
  del_bg: "#2a1512",
  diff_txt: "#d6d0ca",
  sel_bg: "#2e2016",
  meter_on: "#ff6a1f",
  meter_off: "#2e2a27",
  agent_band: "#1b1511",
  agent_rail: "#4a3526",
  head_bg: "#3a2214",
  badge_bg: "#ff6a1f",
  badge_fg: "#1a0e06",
  src_h7: "#ff6a1f",
  src_claude: "#e2bf8a",
  src_user: "#ffbb8a",
  src_project: "#a3cf8a",
  src_skill: "#d6a7d0",
  src_plugin: "#8fc1b6",
  src_script: "#e7a07c",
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
  // A provider's rows in the `/` menu. Until the Theme API has a
  // src_provider token, a theme colours them with its src_claude one.
  src_provider: "src_claude",
}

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
