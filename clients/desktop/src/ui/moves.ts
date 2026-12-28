// Whether what moves in a plugin's view moves now: not while the window is
// out of sight, nor when the system asks for less motion. One answer for
// all views, listened to only while there is one.

import { type Accessor, createSignal, onCleanup, onMount } from "solid-js"

const [moves, setMoves] = createSignal(false)
let views = 0
let stop = () => {}

function listen(): () => void {
  const less = matchMedia("(prefers-reduced-motion: reduce)")
  const look = () => setMoves(!less.matches && document.visibilityState === "visible")
  less.addEventListener("change", look)
  document.addEventListener("visibilitychange", look)
  look()
  return () => {
    less.removeEventListener("change", look)
    document.removeEventListener("visibilitychange", look)
  }
}

/** For the component that calls it, as long as it lives. */
export function viewMoves(): Accessor<boolean> {
  onMount(() => {
    if (views++ === 0) stop = listen()
    onCleanup(() => {
      if (--views === 0) stop()
    })
  })
  return moves
}
