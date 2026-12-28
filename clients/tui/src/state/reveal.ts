// Streamed answers shown at an even pace. Deltas come in bursts; the
// screen shows each answer's text up to a point that moves towards its
// end every frame, quickly when far behind, so it never lags more than
// about 150 ms, and at a steady minimum speed otherwise.

/** The time constant of the catch-up: most of a burst shows within ~3x this. */
const CATCH_UP_MS = 50
/** The slowest the text comes out, in characters a second. */
const MIN_CHARS_PER_SECOND = 240

interface Progress {
  shown: number
  at: number
}

export class Reveal {
  private progress = new WeakMap<object, Progress>()

  /**
   * Starts revealing `item`'s text from what is already shown: `from`
   * characters (nothing for a new answer). Answers never started are
   * shown whole.
   */
  start(item: object, now: number, from = 0) {
    if (!this.progress.has(item)) this.progress.set(item, { shown: from, at: now })
  }

  /** How much of `text` shows at `now`: all of it, or a prefix while catching up. */
  shown(item: object, text: string, now: number): string {
    const p = this.progress.get(item)
    if (!p || p.shown >= text.length) return text
    const dt = Math.max(0, now - p.at)
    const behind = text.length - p.shown
    const step = Math.max((dt * MIN_CHARS_PER_SECOND) / 1000, behind * (1 - Math.exp(-dt / CATCH_UP_MS)))
    p.shown = Math.min(text.length, p.shown + step)
    p.at = now
    if (text.length - p.shown < 1) {
      p.shown = text.length
      return text
    }
    let end = Math.floor(p.shown)
    // Never between the halves of a surrogate pair.
    const code = text.charCodeAt(end)
    if (code >= 0xdc00 && code <= 0xdfff) end++
    return text.slice(0, end)
  }

  /** True while `item` shows less than `text`. */
  behind(item: object, text: string): boolean {
    const p = this.progress.get(item)
    return p !== undefined && p.shown < text.length
  }
}
