// `• Working (12s • esc to interrupt)`, with a shimmer over the label.

import { duration } from "../state/picker"
import { type Line, type Span, span } from "../view/text"

/** How long one step of the shimmer takes. */
export const SHIMMER_STEP_MS = 80

export function workingLine(label: string, elapsedMs: number): Line {
  return [span("• ", { dim: true }), ...shimmer(label, elapsedMs), span(` (${duration(elapsedMs)} • esc to interrupt)`, { dim: true })]
}

/**
 * A bright band sweeping over `text`: bold at its centre, normal near it,
 * faint elsewhere. Modifiers only, so it works in every colour scheme.
 */
export function shimmer(text: string, elapsedMs: number): Span[] {
  const chars = [...text]
  const period = chars.length + 8
  const step = Math.floor(elapsedMs / SHIMMER_STEP_MS)
  const band = (step % period) - 4
  return chars.map((c, i) => {
    const distance = Math.abs(i - band)
    return distance === 0 ? span(c, { bold: true }) : distance <= 2 ? span(c) : span(c, { dim: true })
  })
}
