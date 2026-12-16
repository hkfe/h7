// The braille spinner of the working line and of running tools. Cascadia
// Mono, Windows Terminal's font, has the braille patterns.

/** The spinner's frames. */
const FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]

/** How long one spinner frame shows. */
export const SPINNER_STEP_MS = 80

/** The spinner's frame `elapsedMs` into a turn. */
export function spinnerFrame(elapsedMs: number): string {
  return FRAMES[Math.floor(Math.max(0, elapsedMs) / SPINNER_STEP_MS) % FRAMES.length]!
}
