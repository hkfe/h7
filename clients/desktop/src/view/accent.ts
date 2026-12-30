// A palette a plugin offers (H7 0.6, spec 9.6) as this window's colours. It
// has up to eight, by what they mean; every other colour of the window
// (./palette.ts) follows from them. All text stays readable on every ground,
// whatever the plugin chose: a palette must not hide what a card asks.

import { FALLBACK, type Palette } from "./palette"

/** What each of the plugin's colours is here. As the TUI's, but dim text is `t2` in this window. */
const TONES: Record<string, readonly string[]> = {
  normal: ["t1", "fg", "assistant", "diff_txt"],
  dim: ["t2", "t3", "think", "think_txt", "tool_text"],
  accent: ["accent", "user_mark", "meter_on", "badge_bg", "heading", "plan", "edit", "src_h7", "code_kw"],
  ok: ["ok", "run", "add_fg"],
  warn: ["look"],
  error: ["err", "fail", "del_fg"],
  bg: ["bg"],
  border: ["hair", "t4"],
}

/** Drawn on: a share of a colour over `bg`. */
const GROUNDS: Record<string, readonly [over: string, share: number]> = {
  faint: ["fg", 0.09],
  hair: ["fg", 0.13],
  t4: ["fg", 0.22],
  meter_off: ["fg", 0.16],
  user_bg: ["accent", 0.12],
  sel_bg: ["accent", 0.14],
  head_bg: ["accent", 0.2],
  agent_band: ["accent", 0.06],
  agent_rail: ["accent", 0.3],
  accent_deep: ["accent", 0.35],
  add_bg: ["ok", 0.12],
  del_bg: ["err", 0.12],
}
/** What text is never on, or never drawn with. */
const NO_TEXT = new Set([...Object.keys(GROUNDS), "bg", "badge_bg", "badge_fg", "meter_on"])
const PICTURES = /^forge_/

const parts = (hex: string) => [1, 3, 5].map((at) => Number.parseInt(hex.slice(at, at + 2), 16))
const mix = (from: string, to: string, share: number) => {
  const other = parts(to)
  return `#${parts(from)
    .map((v, i) => Math.round(v + (other[i]! - v) * share).toString(16).padStart(2, "0"))
    .join("")}`
}

function light(hex: string): number {
  const [r, g, b] = parts(hex).map((v) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4))
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!
}

/** WCAG's contrast of two colours. */
export function contrast(a: string, b: string): number {
  const [more, less] = [light(a), light(b)].sort((x, y) => y - x)
  return (more! + 0.05) / (less! + 0.05)
}

/** WCAG's least for text. */
const LEAST = 4.5

/** `colour`, taken towards `end` until it can be read on each of `grounds`. */
function readable(colour: string, grounds: readonly string[], end: string): string {
  for (let share = 0; share < 1; share += 0.1) {
    const now = mix(colour, end, share)
    if (grounds.every((ground) => contrast(now, ground) >= LEAST)) return now
  }
  return end
}

export interface AccentLook {
  /** The page's variables to set. */
  vars: Record<string, string>
  scheme: "light" | "dark"
}

/** The window in the plugin's `colors` (`#rrggbb` by tone); none when its text could not be read on its ground. */
export function accentLook(colors: Readonly<Record<string, string>>): AccentLook | undefined {
  const out: Palette = { ...FALLBACK }
  for (const [tone, keys] of Object.entries(TONES)) {
    const colour = Object.hasOwn(colors, tone) ? colors[tone]! : undefined
    if (colour && /^#[0-9a-f]{6}$/i.test(colour)) for (const key of keys) out[key] = colour
  }
  const bg = out.bg!
  const end = contrast("#ffffff", bg) >= contrast("#000000", bg) ? "#ffffff" : "#000000"
  if (!colors.normal && contrast(out.fg!, bg) < LEAST) for (const key of TONES.normal!) out[key] = mix(end, bg, 0.12)
  if (contrast(out.fg!, bg) < LEAST) return undefined
  const other = bg !== FALLBACK.bg
  if (other || colors.accent) {
    for (const [key, [over, share]] of Object.entries(GROUNDS)) {
      if ((key === "hair" || key === "t4") && colors.border) continue
      if (other || over === "accent") out[key] = mix(bg, out[over]!, share)
    }
  }
  const [panel, raised] = other ? [mix(bg, out.fg!, 0.03), mix(bg, out.fg!, 0.05)] : ["#111111", "#141414"]
  const grounds = [bg, panel!, raised!, out.faint!, out.sel_bg!, out.user_bg!, out.add_bg!, out.del_bg!, out.agent_band!]
  for (const key of ["t0", "t0b", "strong", "user_fg"]) out[key] = other || colors.normal ? mix(out.fg!, end, 0.6) : out[key]!
  for (const key of Object.keys(out)) {
    // The dimmest is for signs, not for text.
    if (NO_TEXT.has(key) || PICTURES.test(key) || key === "t3" || key === "lnum") continue
    out[key] = readable(out[key]!, grounds, end)
  }
  out.t3 = mix(out.t2!, bg, 0.35)
  out.lnum = mix(out.t2!, bg, 0.5)
  out.badge_fg = contrast("#ffffff", out.badge_bg!) >= contrast("#000000", out.badge_bg!) ? "#ffffff" : "#000000"
  return {
    vars: { ...Object.fromEntries(Object.entries(out).map(([key, value]) => [`--h7-${key}`, value])), "--color-panel": panel!, "--color-raised": raised! },
    scheme: end === "#000000" ? "light" : "dark",
  }
}
