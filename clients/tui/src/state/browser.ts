// The plugin UI list (`actions.open_panels`, alt+l), the whole window while
// open: the listed screens, the mounts in view that take keys, and the
// palettes and words, as the App lists them (`App.browserEntries`). Enter
// on one opens or picks it; a screen opened from here shows in place of
// the list (`shown`) until esc. The entries are the server's, read again
// at every key and every draw: this keeps only where the window is.

import type { Key } from "../input/key"

/** What a key in the list did. */
export type BrowserStep =
  | { kind: "none" }
  | { kind: "close" }
  /** Enter on an entry, by address: the App opens or picks it. */
  | { kind: "entry"; address: string }

export class UiBrowser {
  /** The screen shown, by address; undefined while the list shows. */
  shown: string | undefined
  /** An intent opened the screen (contract spec 5.1): esc on it closes the list too. */
  direct = false
  /** The list's highlighted row. */
  at = 0

  /** Takes the entries again: a screen shown that is gone shows the list. */
  adopt(entries: readonly string[]): void {
    this.at = Math.max(0, Math.min(this.at, entries.length - 1))
    if (this.shown !== undefined && !entries.includes(this.shown)) this.shown = undefined
  }

  key(key: Key, entries: readonly string[]): BrowserStep {
    this.adopt(entries)
    switch (key.name) {
      case "escape":
        return { kind: "close" }
      case "up":
        this.at = Math.max(0, this.at - 1)
        return { kind: "none" }
      case "down":
      case "tab":
        this.at = Math.min(Math.max(0, entries.length - 1), this.at + 1)
        return { kind: "none" }
      case "enter": {
        const address = entries[this.at]
        return address === undefined ? { kind: "none" } : { kind: "entry", address }
      }
      default:
        return { kind: "none" }
    }
  }
}
