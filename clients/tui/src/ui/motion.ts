// How things move. The server's motion plugin sends timing tokens, easings
// and named animations (a `motion` piece); until it does, the same values
// built in here stand in. Spans move by their style's `anim` (a spinner, a
// pulse, a sweep of light, a fade, a tween), worked out here for the time
// of each frame: the server never sends frames. Each animation also says
// when it next looks different, so the frame clock runs only while
// something moves and sleeps through the rests. With `reduced`, every
// animation is a still frame.

import type { Anim, UiPiece } from "../protocol"
import { type Line, type Span, type Style, clip, plain, width } from "../view/text"
import { FALLBACK, type Palette, hex, mix, own } from "./theme"

export type MotionPiece = Extract<UiPiece, { kind: "motion" }>

export interface Motion {
  tokens: Record<string, number>
  easings: Record<string, [number, number, number, number]>
  presets: Record<string, Anim>
  reduced: boolean
  /** The frame rate to aim for. */
  fps: number
}

const BRAILLE = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]

/** The motion plugin's defaults (`motion.luau`). */
export const FALLBACK_MOTION: Motion = {
  tokens: { instant: 0, fast: 120, normal: 240, slow: 480, step: 80, generation: 330, refresh: 1000, pulse: 1200, sweep: 2200, rest: 3800 },
  easings: {
    linear: [0, 0, 1, 1],
    standard: [0.4, 0, 0.2, 1],
    enter: [0, 0, 0.2, 1],
    exit: [0.4, 0, 1, 1],
    sine: [0.37, 0, 0.63, 1],
  },
  presets: {
    spinner: { kind: "spin", frames: BRAILLE, ms: 80 },
    spinner_dots: { kind: "spin", frames: ["⠁", "⠂", "⠄", "⡀", "⢀", "⠠", "⠐", "⠈"], ms: 80 },
    spinner_line: { kind: "spin", frames: ["-", "\\", "|", "/"], ms: 120 },
    twinkle: { kind: "spin", frames: ["·", "+", "×", "*", "×", "+"], ms: 120 },
    flicker: { kind: "pulse", ms: 720, to: "gold", ease: "sine" },
    pulse: { kind: "pulse", ms: 1200, to: "gold", ease: "sine", strength: 0.7 },
    ember_sweep: { kind: "sweep", ms: 2200, delay_ms: 3800, ease: "sine", to: "forge_light", width: 4, strength: 0.9 },
    bead: { kind: "sweep", ms: 4000, to: "accent", width: 12 },
    bead_idle: { kind: "sweep", ms: 8500, to: "accent", width: 12, strength: 0.42 },
    fade_in: { kind: "fade", ms: 240, ease: "enter" },
    fade_out: { kind: "fade", ms: 240, ease: "exit", to: "bg" },
    tween: { kind: "tween", ms: 240, ease: "standard" },
  },
  reduced: false,
  fps: 60,
}

/** The motion a piece sets, over the built-in defaults name by name. */
export function motionFrom(piece: MotionPiece): Motion {
  return {
    tokens: { ...FALLBACK_MOTION.tokens, ...piece.tokens },
    easings: { ...FALLBACK_MOTION.easings, ...piece.easings },
    presets: { ...FALLBACK_MOTION.presets, ...piece.presets },
    reduced: piece.reduced,
    fps: Math.max(1, Math.min(120, piece.fps ?? FALLBACK_MOTION.fps)),
  }
}

/** A token's milliseconds. */
export function token(motion: Motion, name: string): number {
  return own(motion.tokens, name) ?? own(FALLBACK_MOTION.tokens, name) ?? 240
}

const solvers = new Map<string, (x: number) => number>()

/** A CSS `cubic-bezier(x1, y1, x2, y2)` as a function of x in 0..1. */
function bezier([x1, y1, x2, y2]: [number, number, number, number]): (x: number) => number {
  const key = `${x1},${y1},${x2},${y2}`
  let solve = solvers.get(key)
  if (solve) return solve
  const at = (a: number, b: number, s: number) => 3 * a * s * (1 - s) ** 2 + 3 * b * s * s * (1 - s) + s ** 3
  const slope = (a: number, b: number, s: number) => 3 * a * (1 - s) ** 2 + 6 * (b - a) * s * (1 - s) + 3 * (1 - b) * s * s
  solve = (x: number) => {
    if (x <= 0) return 0
    if (x >= 1) return 1
    if (x1 === y1 && x2 === y2) return x
    // Newton's method from x, then bisection if it wanders.
    let s = x
    for (let i = 0; i < 8; i++) {
      const err = at(x1, x2, s) - x
      if (Math.abs(err) < 1e-5) return at(y1, y2, s)
      const d = slope(x1, x2, s)
      if (Math.abs(d) < 1e-6) break
      s -= err / d
    }
    let lo = 0
    let hi = 1
    s = x
    for (let i = 0; i < 30; i++) {
      if (at(x1, x2, s) < x) lo = s
      else hi = s
      s = (lo + hi) / 2
    }
    return at(y1, y2, s)
  }
  solvers.set(key, solve)
  return solve
}

/** Easing `name` at `x` (0 to 1); an unknown name is `standard`. */
export function ease(motion: Motion, name: string | undefined, x: number): number {
  const curve = own(motion.easings, name ?? "standard") ?? own(FALLBACK_MOTION.easings, name ?? "") ?? FALLBACK_MOTION.easings.standard!
  return bezier(curve)(Math.min(1, Math.max(0, x)))
}

/** An anim with its preset and its kind's defaults filled in. */
export interface Resolved {
  kind: NonNullable<Anim["kind"]>
  ms: number
  ease: string
  loop: boolean
  delay: number
  from?: string
  to?: string
  strength: number
  width: number
  frames: string[]
  fromValue?: number
  /** No kind of its own and no preset found: the text is drawn still. */
  still: boolean
}

export function resolve(motion: Motion, anim: Anim): Resolved {
  const preset = anim.preset ? (own(motion.presets, anim.preset) ?? own(FALLBACK_MOTION.presets, anim.preset)) : undefined
  const a: Anim = { ...preset, ...strip(anim) }
  const kind = a.kind ?? "spin"
  // Frames alone still spin; nothing to go on draws the text as it is.
  const still = a.kind === undefined && !(a.frames && a.frames.length > 0)
  const spinner = motion.presets.spinner ?? FALLBACK_MOTION.presets.spinner!
  const defaults: Record<Resolved["kind"], { ms: number; ease: string; loop: boolean; to?: string; width: number }> = {
    spin: { ms: spinner.ms ?? token(motion, "step"), ease: "linear", loop: true, width: 1 },
    pulse: { ms: token(motion, "pulse"), ease: "sine", loop: true, to: "gold", width: 1 },
    sweep: { ms: token(motion, "sweep"), ease: "linear", loop: true, to: "forge_light", width: 4 },
    fade: { ms: token(motion, "normal"), ease: "enter", loop: false, width: 1 },
    tween: { ms: token(motion, "normal"), ease: "standard", loop: false, width: 1 },
  }
  const d = own(defaults, kind) ?? defaults.spin
  return {
    kind,
    ms: Math.max(1, a.ms ?? d.ms),
    ease: a.ease ?? d.ease,
    loop: a.loop ?? d.loop,
    delay: Math.max(0, a.delay_ms ?? 0),
    from: a.from,
    to: a.to ?? d.to,
    strength: Math.min(1, Math.max(0, a.strength ?? 1)),
    width: Math.max(1, a.width ?? d.width),
    frames: a.frames && a.frames.length > 0 ? a.frames : (spinner.frames ?? BRAILLE),
    fromValue: a.from_value,
    still,
  }
}

/** `anim` without its unset fields, so they do not hide the preset's. */
function strip(anim: Anim): Anim {
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(anim)) if (v !== undefined && v !== null && k !== "preset") out[k] = v
  return out as Anim
}

/** How bright a light is `d` cells from its middle, `width` cells to each side. */
export function glow(d: number, width: number): number {
  return d >= width ? 0 : (1 - d / width) ** 1.6
}

/** The frame of spinner preset `name` (or `frames`) `t` ms in, and how long until the next. */
export function spinAt(motion: Motion, t: number, name = "spinner"): { frame: string; next?: number } {
  const r = resolve(motion, { preset: name })
  if (motion.reduced) return { frame: r.frames[0]! }
  const step = Math.floor(Math.max(0, t) / r.ms)
  return { frame: r.frames[step % r.frames.length]!, next: (step + 1) * r.ms - t }
}

/** A colour name or value as `#rrggbb`; `fg`, the terminal's own, is the palette's `fg`. */
export function colour(name: string | undefined, palette: Palette): string {
  return (name ? hex(name, palette) : undefined) ?? palette.fg ?? FALLBACK.fg!
}

/** The text colour of `style` as `#rrggbb`. */
export function fgOf(style: Style | undefined, palette: Palette): string {
  return colour(style?.fg ?? (style?.dim ? "t3" : undefined), palette)
}

export interface Frame {
  /** The span's look now. */
  spans: Span[]
  /** When it next looks different, in ms from now; `undefined`: never. */
  next?: number
}

/**
 * Span `s` with animation `anim` at `now`; `start` is when it first showed
 * (one-off animations count from it; loops keep the clock's own phase, so
 * equal ones move together).
 */
export function animate(s: Span, anim: Anim, now: number, start: number, motion: Motion, palette: Palette): Frame {
  const r = resolve(motion, anim)
  const base = s.style ? { ...s.style, anim: undefined, mono: undefined } : undefined
  const plainSpan = (style?: Style, text = s.text): Span => (style ? { text, style } : { text })
  const own = fgOf(s.style, palette)
  // Without colour, a span only spins or counts.
  const mono = s.style?.mono === true
  if (r.still) return { spans: [plainSpan(base)] }
  if (r.kind === "spin") {
    if (motion.reduced) return { spans: [plainSpan(base, fitFrame(r.frames[0]!, s.text))] }
    const step = Math.floor(now / r.ms)
    return { spans: [plainSpan(base, fitFrame(r.frames[step % r.frames.length]!, s.text))], next: (step + 1) * r.ms - now }
  }
  if (r.kind === "fade" || r.kind === "tween") {
    // From `from` (a fade's default: the background) to the span's own, or from its own to `to`.
    const from = r.from ? colour(r.from, palette) : r.to ? own : r.kind === "fade" ? colour("bg", palette) : own
    const to = r.to ? colour(r.to, palette) : own
    const t = (now - start - r.delay) / r.ms
    const done = motion.reduced || t >= 1
    const x = done ? 1 : t <= 0 ? 0 : ease(motion, r.ease, t)
    // Once done, the text is the plugin's own, exactly.
    const text = r.fromValue !== undefined && !done ? fitCount(counted(s.text, r.fromValue, x), s.text) : s.text
    const spans = [plainSpan(mono ? base : { ...base, fg: mix(from, to, x, palette) }, text)]
    return { spans, next: done ? undefined : t < 0 ? start + r.delay - now : 0 }
  }
  if (motion.reduced || mono) return { spans: [plainSpan(base)] }
  const cycle = r.ms + r.delay
  const phase = (((now - (r.loop ? 0 : start)) % cycle) + cycle) % cycle
  if (!r.loop && now - start >= cycle) return { spans: [plainSpan(base)] }
  const to = colour(r.to ?? "gold", palette)
  if (r.kind === "pulse") {
    if (phase >= r.ms) return { spans: [plainSpan(base)], next: cycle - phase }
    const p = phase / r.ms
    const x = ease(motion, r.ease, p < 0.5 ? p * 2 : (1 - p) * 2) * r.strength
    return { spans: [plainSpan({ ...base, fg: mix(own, to, x, palette) })], next: 0 }
  }
  // A sweep: the light crosses the text, then rests.
  if (phase >= r.ms) return { spans: [plainSpan(base)], next: cycle - phase }
  const cells = [...s.text]
  const pos = -r.width + (cells.length + 2 * r.width) * ease(motion, r.ease, phase / r.ms)
  const out: Span[] = []
  cells.forEach((ch, c) => {
    const g = glow(Math.abs(c - pos), r.width) * r.strength
    const fg = g > 0 ? mix(own, to, g, palette) : own
    const last = out[out.length - 1]
    if (last && last.style?.fg === fg) last.text += ch
    else out.push({ text: ch, style: { ...base, fg } })
  })
  return { spans: out, next: 0 }
}

/**
 * A spin frame as wide as the text it stands in for, cut or padded with
 * spaces, so a line keeps its width as frames change. Empty text, which
 * holds no room, shows the frame as it is.
 */
function fitFrame(frame: string, text: string): string {
  const w = width(text)
  if (w === 0) return frame
  const cut = plain(clip([{ text: frame }], w))
  return cut + " ".repeat(Math.max(0, w - width(cut)))
}

/**
 * A counted text as wide as the text it counts towards: padded with spaces
 * at the start, so numbers stay right-aligned. `counted` already keeps the
 * number within its room; the cut is only a guard.
 */
function fitCount(count: string, text: string): string {
  const w = width(text)
  const cut = plain(clip([{ text: count }], w))
  return " ".repeat(Math.max(0, w - width(cut))) + cut
}

/**
 * `text` with its first number counted from `from` towards itself, `x` of
 * the way. A number written with leading zeros (`09`) keeps its digits.
 * The count takes no more room than the number it ends on: one that would
 * is held at the widest value that fits on its side, or at 0, so the rest
 * of the text is never cut. A number with more decimals than `toFixed`
 * takes (past 20), or too big for it to write out (1e21 and up), is left
 * as it is.
 */
function counted(text: string, from: number, x: number): string {
  return text.replace(/-?\d+(?:\.\d+)?/, (n) => {
    const [int, frac] = n.replace("-", "").split(".")
    const digits = frac?.length ?? 0
    const to = Number(n)
    if (digits > 20 || !Number.isFinite(to) || Math.abs(to) >= 1e21) return n
    const pad = int!.length >= 2 && int!.startsWith("0") ? int!.length : 0
    const show = (v: number) => {
      const s = v.toFixed(digits)
      const sign = s.startsWith("-") ? "-" : ""
      const [vi, vf] = s.slice(sign.length).split(".")
      return sign + vi!.padStart(pad, "0") + (vf === undefined ? "" : `.${vf}`)
    }
    // `toFixed` writes 1e21 and up as an exponent: too wide, whatever its length.
    const fits = (v: number) => Number.isFinite(v) && Math.abs(v) < 1e21 && show(v).length <= n.length
    const v = from + (to - from) * x
    if (fits(v)) return show(v)
    // Too wide: the widest value of this sign that fits, else 0.
    const sign = v < 0 ? -1 : 1
    for (let k = Math.min(n.length, 300); k >= 1; k--) {
      const held = sign * (10 ** k - 10 ** -digits)
      if (fits(held)) return show(held)
    }
    return show(0)
  })
}

/**
 * Runs the spans' animations, frame by frame: keeps when each one-off
 * first showed, and gathers when the frame next changes.
 */
export class Animator {
  private starts = new Map<string, { at: number; seen: number }>()
  private now = 0
  /** When the frame next looks different (absolute ms); `undefined`: it is still. */
  next: number | undefined

  /** A new frame at `now`. */
  begin(now: number) {
    this.now = now
    this.next = undefined
    // One-offs not shown for a while start again if they come back.
    if (this.starts.size > 256) {
      for (const [key, s] of this.starts) if (now - s.seen > 2000) this.starts.delete(key)
    }
  }

  /** Something changes `ms` from now (0: next frame). */
  need(ms: number) {
    const at = this.now + Math.max(0, ms)
    if (this.next === undefined || at < this.next) this.next = at
  }

  /** `lines` as they look now; `slot` names where they show, for one-offs' start times. */
  lines(lines: Line[], slot: string, motion: Motion, palette: Palette): Line[] {
    let out: Line[] | undefined
    lines.forEach((line, row) => {
      if (!line.some((s) => s.style?.anim)) return
      const spans: Span[] = []
      line.forEach((s, i) => {
        const anim = s.style?.anim
        if (!anim) return void spans.push(s)
        const key = `${slot}|${i}|${s.text}|${JSON.stringify(anim)}`
        let start = this.starts.get(key)
        if (!start) this.starts.set(key, (start = { at: this.now, seen: this.now }))
        start.seen = this.now
        const frame = animate(s, anim, this.now, start.at, motion, palette)
        if (frame.next !== undefined) this.need(frame.next)
        spans.push(...frame.spans)
      })
      out ??= [...lines]
      out[row] = spans
    })
    return out ?? lines
  }
}
