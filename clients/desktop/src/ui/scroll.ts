// What a scroll of the transcript means, apart from the page so that
// tests can play one.

import type { Scroll } from "./reach"

/** What a key scrolls by: three lines, or a page, less than a screen so that some of it stays to go on from. */
const LINES = 3 * 24
const PAGE = 0.9

/** How far down `how` goes in a box `height` high; without end for its start and its end. */
export function stepOf(how: Scroll, height: number): number {
  const by = how === "start" || how === "end" ? Number.POSITIVE_INFINITY : how.startsWith("page") ? height * PAGE : LINES
  return how === "start" || how.endsWith("up") ? -by : by
}

/** Scrolls a box that has no transcript in it. */
export function scrollBox(box: Pick<HTMLElement, "scrollTop" | "scrollHeight" | "clientHeight">, how: Scroll) {
  box.scrollTop = Math.min(box.scrollHeight, Math.max(0, box.scrollTop + stepOf(how, box.clientHeight)))
}

/** This near the end is at the end: browsers round what they scroll. */
export const NEAR = 2

/**
 * `left`: pixels to the end now. `up`: the user went up since the end was
 * last put in place. `none`: nothing to do, and what was last seen stays
 * so: a slow drag of a pixel at a time adds up until it leaves the end.
 * `end` and `place`: that is where the reader is now. `follow`: the end is
 * still to be followed.
 */
export function scrollMeans(now: { left: number; up: boolean; following: boolean; selected: boolean }): "none" | "end" | "place" | "follow" {
  const atEnd = now.left <= NEAR && !now.selected
  if (atEnd) return now.following ? "none" : "end"
  return now.up || !now.following ? "place" : "follow"
}
