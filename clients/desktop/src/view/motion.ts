// How things in a view move. The motion plugin's settings do not reach the
// page, so its defaults (`motion.luau`) are built in. A Spinner's frames
// are drawn by the time (`DrawOptions.moves`, `Drawn.next`); the rest is
// CSS: a class of this file's own, with its times and colours as variables
// that ui/plugins.css reads.
//
// Unlike the TUI's: a number does not count up to its value, a pulse has no
// rest between its beats, and a sweep keeps one speed.

import type { Anim, AnimKind } from "../protocol"
import { type Style, num } from "./layout"
import { colorVar, own } from "./palette"
import { oneRow, width } from "./text"

const BRAILLE = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]

/** The motion plugin's named animations. */
export const PRESETS: Record<string, Anim> = {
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
}

const EASINGS: Record<string, string> = {
  linear: "linear",
  standard: "cubic-bezier(0.4, 0, 0.2, 1)",
  enter: "cubic-bezier(0, 0, 0.2, 1)",
  exit: "cubic-bezier(0.4, 0, 1, 1)",
  sine: "cubic-bezier(0.37, 0, 0.63, 1)",
}

const DEFAULTS: Record<AnimKind, { ms: number; ease: string; loop: boolean; to?: string; width: number }> = {
  spin: { ms: 80, ease: "linear", loop: true, width: 1 },
  pulse: { ms: 1200, ease: "sine", loop: true, to: "gold", width: 1 },
  sweep: { ms: 2200, ease: "linear", loop: true, to: "forge_light", width: 4 },
  fade: { ms: 240, ease: "enter", loop: false, width: 1 },
  tween: { ms: 240, ease: "standard", loop: false, width: 1 },
}

/** The shortest a frame shows: a plugin does not make the page draw all the time. */
const MIN_FRAME = 50
/** The shortest beat: what flashes more than three times a second can make people ill. */
const MIN_BEAT = 400
const MAX_MS = 60_000

const within = (v: number, least: number, most: number) => Math.min(most, Math.max(least, v))

/** A preset by its name, or a plugin's own anim, over its preset and its kind's defaults; `undefined`: it does not move. */
function resolve(anim: unknown) {
  const given = typeof anim === "string" ? { preset: anim } : anim
  if (given === null || typeof given !== "object" || Array.isArray(given)) return undefined
  const { preset, ...rest } = given as Record<string, unknown>
  const a: Record<string, unknown> = { ...(typeof preset === "string" ? own(PRESETS, preset) : undefined) }
  for (const [key, v] of Object.entries(rest)) if (v !== undefined && v !== null) a[key] = v
  const frames = Array.isArray(a.frames) && a.frames.length > 0 && a.frames.every((f) => typeof f === "string") ? (a.frames as string[]) : undefined
  // Frames alone spin too.
  const kind = a.kind ?? (frames && "spin")
  const d = typeof kind === "string" ? own(DEFAULTS as Record<string, (typeof DEFAULTS)[AnimKind]>, kind) : undefined
  if (!d) return undefined
  const color = (v: unknown) => (typeof v === "string" ? (v === "fg" ? OWN : colorVar(v)) : undefined)
  return {
    kind: kind as AnimKind,
    frames: frames ?? BRAILLE,
    ms: num(a.ms) ?? d.ms,
    delay: within(num(a.delay_ms) ?? 0, 0, MAX_MS),
    ease: (typeof a.ease === "string" ? own(EASINGS, a.ease) : undefined) ?? EASINGS[d.ease]!,
    loop: typeof a.loop === "boolean" ? a.loop : d.loop,
    from: color(a.from),
    to: color(a.to) ?? color(d.to),
    strength: within(num(a.strength) ?? 1, 0, 1),
    width: within(num(a.width) ?? d.width, 1, 100),
  }
}

/** The colour of a text that has none of its own. Not `currentcolor`: at the end of a fade WebKit takes that for the colour it began with. */
const OWN = "var(--h7-fg, #cccccc)"

/** The frame of `anim` (a preset's name, or a plugin's own) at `now` (Unix ms), and when the next one comes; the spinner's when it does not spin. */
export function spinAt(now: number, anim: unknown = "spinner"): { frame: string; next: number } {
  const found = resolve(anim)
  const { frames, ms } = found?.kind === "spin" ? found : { frames: BRAILLE, ms: 80 }
  const each = within(ms, MIN_FRAME, MAX_MS)
  const n = Math.floor(now / each)
  return { frame: oneRow(frames[n % frames.length]!), next: (n + 1) * each }
}

/** The first frame of `anim`, for a Spinner that stands still. */
export const stillFrame = (anim: unknown): string => spinAt(0, anim).frame || BRAILLE[0]!

/** Whether `anim` shows frames in place of the text. */
export const spins = (anim: unknown): boolean => resolve(anim)?.kind === "spin"

/** `frame` as wide as `text`, which it stands in for, so that the line does not move. */
export function fitFrame(frame: string, text: string): string {
  const room = width(text)
  if (room === 0) return frame
  let out = ""
  for (const c of frame) {
    if (width(out + c) > room) break
    out += c
  }
  return out + " ".repeat(Math.max(0, room - width(out)))
}

export interface Moves {
  /** The class that moves it: one of this file's, never the plugin's own words. */
  class: string
  /** What the class reads. */
  style: Style
}

/** How a text of colour `color` (CSS; none: that of what is around it) and `text` moves by `anim`; `undefined` when it does not, or spins. */
export function movesBy(anim: unknown, text: string, color = OWN): Moves | undefined {
  const a = resolve(anim)
  if (!a || a.kind === "spin") return undefined
  const peak = `color-mix(in srgb, ${a.to} ${Math.round(a.strength * 100)}%, ${color})`
  const count = a.loop ? "infinite" : "1"
  switch (a.kind) {
    case "pulse":
      return { class: "anim-pulse", style: { "--anim-ms": `${within(a.ms, MIN_BEAT, MAX_MS)}ms`, "--anim-ease": a.ease, "--anim-count": count, "--anim-to": peak } }
    case "sweep": {
      // The light is twice its width and starts before the text; it goes on past the end for as long as it rests.
      const ms = within(a.ms, MIN_BEAT, MAX_MS)
      const end = ((width(text) + 2 * a.width) * (ms + a.delay)) / ms - 2 * a.width
      return {
        class: "anim-sweep",
        style: { "--anim-ms": `${ms + a.delay}ms`, "--anim-count": count, "--anim-to": peak, "--anim-width": `${2 * a.width}ch`, "--anim-end": `${Math.round(end * 100) / 100}ch` },
      }
    }
    default: {
      // As in the TUI: from the background to its own colour, or from that to `to`.
      const from = a.from ?? (a.to || a.kind === "tween" ? undefined : colorVar("bg"))
      if (!from && !a.to) return undefined
      const style: Style = { "--anim-ms": `${within(a.ms, 1, MAX_MS)}ms`, "--anim-delay": `${a.delay}ms`, "--anim-ease": a.ease }
      if (from) style["--anim-from"] = from
      if (a.to) style["--anim-to"] = a.to
      // Where only one end is said, the other is the text as it is.
      return { class: from && a.to ? "anim-fade" : from ? "anim-fade-in" : "anim-fade-out", style }
    }
  }
}
