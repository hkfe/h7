// A quiet line the window says for a moment ("Copied", "effort high: from
// your next message"): the TUI's toast. One at a time, the newest. What the
// user must not miss is a notice in the chat or `session.problem` instead.

import type { Level } from "../protocol"
import { Watch } from "./watch"

/** How long one shows. A screen reader hears it once, however long. */
export const TELL_MS = 4000

export interface Tell {
  text: string
  level: Level
}

export class Tells {
  readonly watch = new Watch()
  /** None once its time is over. Another object each time, so the same words said again are said again. */
  now: Tell | undefined
  private timer: ReturnType<typeof setTimeout> | undefined

  tell(text: string, level: Level = "info") {
    clearTimeout(this.timer)
    this.now = { text, level }
    this.timer = setTimeout(() => this.clear(), TELL_MS)
    this.watch.changed()
  }

  clear() {
    clearTimeout(this.timer)
    if (!this.now) return
    this.now = undefined
    this.watch.changed()
  }
}
