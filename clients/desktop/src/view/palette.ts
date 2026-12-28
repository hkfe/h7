// Every colour a view draws comes from a palette: names (`accent`, `t3`,
// `user_bg`, ...) to `#rrggbb`, here the built-in ember. A view names
// colours only by CSS variables (`colorVar`), so a theme can recolour what
// is already drawn. `fg` is the page's own text colour, and text without a
// colour has it too. Pure data: nothing here touches the page.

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
  warn: "#f2c14e",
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

/** Older plugin colour names, and a client's own few, as palette names. */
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

/** `map[key]` only when `map` has it itself: `constructor` and the like are not names. */
export function own<T>(map: Record<string, T>, key: string): T | undefined {
  return Object.hasOwn(map, key) ? map[key] : undefined
}

/**
 * The CSS for colour `name`: its variable, with the built-in colour until
 * the variable is set. `undefined` (draw it in the page's own) for `fg`
 * and for whatever is not a palette name: a view never sets a colour value.
 */
export function colorVar(name: string): string | undefined {
  const key = own(ALIASES, name) ?? name
  const builtIn = key === "fg" ? undefined : own(FALLBACK, key)
  return builtIn && `var(--h7-${key}, ${builtIn})`
}
