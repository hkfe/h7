// Which rows of a long collection are drawn, from how far it is scrolled:
// those in sight and some around them, in steps, so that not each pixel
// draws it anew.

import type { Slice } from "../view/node"

/** Rows drawn above and below what shows: more than one turn of the wheel. */
const MORE = 40
const STEP = 20

/** The rows to draw of `total`, each `line` high, that begin `above` pixels over the top of a box `height` high. */
export function sliceOf(above: number, height: number, line: number, total: number): Slice {
  const first = Math.max(0, Math.floor((above / line - MORE) / STEP) * STEP)
  const end = Math.min(total, Math.ceil(((above + height) / line + MORE) / STEP) * STEP)
  // Scrolled past, above or below: none of them, but never an end before the start.
  return { first: Math.min(first, total), end: Math.max(Math.min(first, total), end) }
}
