// `Working 12s · esc to interrupt`, with a shimmer over the label.

import { duration } from "../state/picker"
import { type Span, span } from "../view/text"

/** How long one step of the shimmer takes. */
export const SHIMMER_STEP_MS = 80

export function working(label: string, elapsedMs: number): Span[] {
  return [...shimmer(label, elapsedMs), span(` ${duration(elapsedMs)} · esc to interrupt`, { dim: true })]
}

/**
 * A bright band sweeping over `text`: bold accent at its centre, accent
 * near it, muted elsewhere.
 */
export function shimmer(text: string, elapsedMs: number): Span[] {
  const chars = [...text]
  const period = chars.length + 8
  const step = Math.floor(elapsedMs / SHIMMER_STEP_MS)
  const band = (step % period) - 4
  return chars.map((c, i) => {
    const distance = Math.abs(i - band)
    return distance === 0 ? span(c, { fg: "accent", bold: true }) : distance <= 2 ? span(c, { fg: "accent" }) : span(c, { dim: true })
  })
}
