// The spinner line over the input while a turn runs:
//
//          ⠋ thinking · 12s · esc to stop
//
// The braille spinner turns in the accent, and the word says what the
// turn does now: thinking, running a tool, or writing the answer. It
// shows the moment a message is sent, so the screen never sits still
// without saying something is happening. Cascadia Mono, Windows
// Terminal's font, has the braille patterns.

import { duration } from "../state/picker"
import { type Line, span } from "../view/text"

/** The spinner's frames. */
const FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]

/** How long one spinner frame shows. */
export const SPINNER_STEP_MS = 80

/** The spinner's frame `elapsedMs` into a turn. */
export function spinnerFrame(elapsedMs: number): string {
  return FRAMES[Math.floor(Math.max(0, elapsedMs) / SPINNER_STEP_MS) % FRAMES.length]!
}

/** What a turn does, in a word. */
export type Doing = "thinking" | "running" | "writing"

/** `⠋ thinking · 12s · esc to stop`, from column `indent`. */
export function workingLine(doing: Doing, elapsedMs: number, indent = 0): Line {
  return [
    span(" ".repeat(indent)),
    span(`${spinnerFrame(elapsedMs)} `, { fg: "accent" }),
    span(doing, { fg: "accent" }),
    span(` · ${duration(elapsedMs)} · esc to stop`, { fg: "dim" }),
  ]
}
