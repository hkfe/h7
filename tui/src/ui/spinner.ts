// The working line under the chat while a turn runs:
//
//   ⠋ Thinking… 4s · esc to interrupt
//   ⠙ Running cargo test… 12s · esc to interrupt
//   ◆ Waiting for you
//
// It shows the moment a message is sent, so the screen never sits still
// without saying something is happening.

import { duration } from "../state/picker"
import { type Line, span } from "../view/text"

const FRAMES = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"

/** How long one spinner frame shows. */
export const SPINNER_STEP_MS = 80

/** The spinner's frame `elapsedMs` into a turn. */
export function spinnerFrame(elapsedMs: number): string {
  return FRAMES[Math.floor(Math.max(0, elapsedMs) / SPINNER_STEP_MS) % FRAMES.length]!
}

/** What the turn is doing: a phase for the working line, or waiting for the user. */
export type Phase = { kind: "working"; text: string } | { kind: "waiting" }

export function workingLine(phase: Phase, elapsedMs: number): Line {
  if (phase.kind === "waiting") {
    return [span("◆ ", { fg: "yellow" }), span("Waiting for you", { fg: "yellow", bold: true })]
  }
  return [
    span(`${spinnerFrame(elapsedMs)} `, { fg: "magenta" }),
    span(`${phase.text}…`, { fg: "fg" }),
    span(` ${duration(elapsedMs)}`, { fg: "muted" }),
    span(" · esc to interrupt", { fg: "dim" }),
  ]
}
