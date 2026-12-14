// The spinner line over the input while a turn runs, after Claude Code's:
//
//   * Pondering… (12s · esc to interrupt)
//
// The glyph twinkles in the accent colour and the verb is picked per turn.
// It shows the moment a message is sent, so the screen never sits still
// without saying something is happening. Cascadia Mono, Windows
// Terminal's font, has none of Claude Code's stars (✢ ✳ ✶ ✻ ✽), so the
// twinkle uses glyphs it has.

import { duration } from "../state/picker"
import { type Line, span } from "../view/text"

/** The twinkle, out and back. */
const FRAMES = ["·", "+", "×", "*", "×", "+"]

/** The welcome box's and thinking's mark: Claude Code's ✻, in a glyph Cascadia Mono has. */
export const MARK = "*"

/** How long one spinner frame shows. */
export const SPINNER_STEP_MS = 120

/** The spinner's frame `elapsedMs` into a turn. */
export function spinnerFrame(elapsedMs: number): string {
  return FRAMES[Math.floor(Math.max(0, elapsedMs) / SPINNER_STEP_MS) % FRAMES.length]!
}

const VERBS = (
  "Thinking Pondering Noodling Cogitating Musing Mulling Brewing Percolating Simmering Ruminating Deliberating " +
  "Computing Crunching Conjuring Crafting Forging Hatching Ideating Inferring Marinating Puttering Synthesizing " +
  "Tinkering Whirring Working"
).split(" ")

/** The turn's verb, the same for the whole turn: picked by when it started. */
export function verb(startedAt: number): string {
  const n = Math.abs(Math.floor(startedAt)) % 7919
  return VERBS[n % VERBS.length]!
}

/** `* Pondering… (12s · esc to interrupt)` */
export function workingLine(word: string, elapsedMs: number): Line {
  return [
    span(`${spinnerFrame(elapsedMs)} `, { fg: "accent" }),
    span(`${word}…`, { fg: "accent" }),
    span(` (${duration(elapsedMs)} · esc to interrupt)`, { fg: "dim" }),
  ]
}
