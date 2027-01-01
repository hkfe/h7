// The room over the thread where a list opens: it ends above the foot,
// where a card waits.

import { onCleanup } from "solid-js"

/** Keeps the bottom of `room` at the top of the foot beside it, whose height is its card's and the composer's. Called once it is in the page. */
export function aboveFoot(room: HTMLElement) {
  const foot = room.parentElement?.querySelector(".foot")
  if (!foot) return
  const above = () => void (room.style.bottom = `${foot.getBoundingClientRect().height}px`)
  above()
  const watching = new ResizeObserver(above)
  watching.observe(foot)
  onCleanup(() => watching.disconnect())
}
