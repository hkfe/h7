// How a button's menu moves and where it goes: apart from the drawing
// (./menu.tsx) so that tests can read it.

/** The row `key` goes to, from row `at` (-1: none) of those with `labels`; none when the key is not the menu's. A letter goes to the next row that begins with it. */
export function menuStep(key: string, at: number, labels: readonly string[]): number | undefined {
  const count = labels.length
  if (count === 0) return undefined
  switch (key) {
    case "ArrowDown":
      return (at + 1) % count
    case "ArrowUp":
      return at <= 0 ? count - 1 : at - 1
    case "Home":
      return 0
    case "End":
      return count - 1
  }
  if ([...key].length !== 1 || key === " ") return undefined
  for (let n = 1; n <= count; n++) {
    const row = (at + n) % count
    if (labels[row]!.toLowerCase().startsWith(key.toLowerCase())) return row
  }
  return undefined
}

/** The edges of a box, as `getBoundingClientRect` gives them. */
export type Box = Pick<DOMRect, "left" | "top" | "right" | "bottom">

export interface Place {
  /** From the button's left edge. */
  left: number
  side: "above" | "below"
  /** The room there is; a higher menu scrolls. */
  height: number
}

/** Between the menu and its button, and the least to each edge of the room. */
const GAP = 6
const EDGE = 8

/** Its padding and border: a row's words begin where the button's do. */
const INSET = 17

/** Where a menu of this size goes, inside `room`: over the button if it fits there, else on the side with more room. */
export function placed(button: Box, menu: { width: number; height: number }, room: Box): Place {
  const above = button.top - GAP - (room.top + EDGE)
  const below = room.bottom - EDGE - (button.bottom + GAP)
  const over = above >= menu.height || above >= below
  // Too wide for the room, it keeps its left edge: words begin there.
  const left = Math.max(room.left + EDGE, Math.min(button.left - INSET, room.right - EDGE - menu.width))
  return { left: left - button.left, side: over ? "above" : "below", height: Math.max(0, over ? above : below) }
}
