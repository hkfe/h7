// The braille spinner of the working line and of running tools. Its
// frames and pace are the motion plugin's `spinner` preset. Cascadia Mono,
// Windows Terminal's font, has the braille patterns.

import { FALLBACK_MOTION, type Motion, spinAt } from "../view/motion"

/** The spinner's frame `elapsedMs` into a turn. */
export function spinnerFrame(elapsedMs: number, motion: Motion = FALLBACK_MOTION): string {
  return spinAt(motion, elapsedMs).frame
}
