// When what draws hears of a change that may come many times a frame: a
// word that streams in, a subagent's count. The state has it at once; only
// `Watch.changed()` waits, so that a frame draws once however much came.

/** Runs `run` now or soon; one given again while it waits runs once. */
export type Pace = (run: () => void) => void

export const atOnce: Pace = (run) => run()

/** A window that is out of sight gets no frame: then after this many ms. */
const HIDDEN_MS = 250

/** Before the next paint. */
export function eachFrame(
  frame: (run: () => void) => void = (run) => void requestAnimationFrame(run),
  later: (run: () => void) => void = (run) => void setTimeout(run, HIDDEN_MS),
): Pace {
  let waiting = new Set<() => void>()
  return (run) => {
    const asked = waiting.size > 0
    waiting.add(run)
    if (asked) return
    const mine = waiting
    const all = () => {
      // The other of the two came first.
      if (waiting !== mine) return
      waiting = new Set()
      for (const one of mine) one()
    }
    frame(all)
    later(all)
  }
}
