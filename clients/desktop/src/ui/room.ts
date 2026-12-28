// The room over the thread where the floats and screens of plugins are: it
// ends above the foot, where a card waits.

import { onCleanup } from "solid-js"

import type { FloatView } from "../view/store"

/** Under this many pixels a float's title, view and foot do not fit under each other. */
const LOW = 110

/** Keeps the bottom of `room` at the top of the foot beside it, whose height is its card's and the composer's, and says with `data-low` that little is left (plugins.css). Called once it is in the page. */
export function aboveFoot(room: HTMLElement) {
  const foot = room.parentElement?.querySelector(".foot")
  if (!foot) return
  const above = () => {
    room.style.bottom = `${foot.getBoundingClientRect().height}px`
    room.toggleAttribute("data-low", room.clientHeight < LOW)
  }
  above()
  const watching = new ResizeObserver(above)
  watching.observe(foot)
  // The window may be made lower too.
  watching.observe(room)
  onCleanup(() => watching.disconnect())
}

/** How wide a float is, in cells; the window may have less room. */
export const floatWidth = ({ surface }: FloatView): string => `${Math.min(200, Math.max(24, surface.width ?? 64))}ch`
