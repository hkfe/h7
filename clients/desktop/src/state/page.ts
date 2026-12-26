// One transcript on the screen, the thread's or a subagent's, with what the
// user did to it: which rows are open and where it is scrolled. A thread
// opened again gets a new Page (so `keyed` draws it anew), and
// `Page.after` gives it what the user did to the old one. That works by
// key: a replay gives the same items the same keys.

import { OPEN_ROWS } from "../view/tools"
import type { Transcript } from "../view/transcript"
import { Watch } from "./watch"

/**
 * Where a transcript is scrolled: at its end, following what comes, or
 * `offset` pixels below the top of block `key`. Not a distance from the
 * top: only blocks near the screen are drawn, so heights above are guesses.
 * `index`: which block it was, should it be gone from the chat.
 */
export type Place = { at: "end" } | { at: "block"; key: string; offset: number; index?: number }

/** Rows an open tool shows more of at each click: a whole long output at once would stop the window. */
export const MORE_ROWS = 1000

export class Page {
  /** Which rows are open, or how much of one shows, changed. */
  readonly watch = new Watch()
  /** Written by the drawing as the user scrolls, read when it is made; nothing watches it. */
  place: Place = { at: "end" }
  /** The keys of the open items and folded batches. */
  private open = new Set<string>()
  /** How many rows an open tool shows, by its key, once more were asked for. */
  private shown = new Map<string, number>()

  constructor(readonly transcript: Transcript) {}

  /** `transcript` in place of the one `old` showed, open and scrolled as that was. */
  static after(old: Page, transcript: Transcript): Page {
    const page = new Page(transcript)
    page.open = new Set(old.open)
    page.shown = new Map(old.shown)
    page.place = old.place
    return page
  }

  isOpen(key: string): boolean {
    return this.open.has(key)
  }

  toggle(key: string) {
    if (!this.open.delete(key)) this.open.add(key)
    this.watch.changed()
  }

  /** The most rows open tool `key` shows. */
  rowsShown(key: string): number {
    return this.shown.get(key) ?? OPEN_ROWS
  }

  /** The user asks for more of them. */
  showMore(key: string) {
    const shown = this.shown.get(key)
    this.shown.set(key, shown === undefined ? MORE_ROWS : shown + MORE_ROWS)
    this.watch.changed()
  }
}
