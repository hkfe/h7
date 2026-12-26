// What a scroll of the transcript means, apart from the page so that
// tests can play one.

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
