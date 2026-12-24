// A box that scrolls sideways when what is in it is too wide.

import { createEffect, on, onCleanup, onMount } from "solid-js"

/**
 * Makes `box` a stop for Tab, called `name`, while there is something to
 * scroll to: WebKit gives the keys to no box by itself, and a stop at each
 * short one would only be in the way. `text`: what changes as it is written.
 */
export function scrollsSideways(box: () => HTMLElement, name: string, text: () => unknown) {
  let frame = 0
  const look = () => {
    frame = 0
    const element = box()
    const wide = element.scrollWidth > element.clientWidth
    if (wide === element.hasAttribute("tabindex")) return
    const attributes = { tabindex: "0", role: "group", "aria-label": name }
    for (const [key, value] of Object.entries(attributes)) {
      if (wide) element.setAttribute(key, value)
      else element.removeAttribute(key)
    }
  }
  const soon = () => (frame ||= requestAnimationFrame(look))
  const sizes = new ResizeObserver(soon)
  onMount(() => sizes.observe(box()))
  // A line that grows does not make the box itself another size.
  createEffect(on(text, soon, { defer: true }))
  onCleanup(() => {
    sizes.disconnect()
    cancelAnimationFrame(frame)
  })
}
