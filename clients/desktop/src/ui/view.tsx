// A plugin view on the page: what `view/node` draws, as elements. Text
// goes in as text and styles through the DOM, never as HTML, so nothing a
// plugin sends is read as markup and the page's CSP holds.

import { Index, createEffect, createMemo, createSignal, onCleanup } from "solid-js"
import { Dynamic } from "solid-js/web"

import { type Drawn, draw } from "../view/node"
import type { View as PluginView } from "../view/store"

/** The longest a browser's timer waits: a longer one would fire at once. */
const MAX_WAIT = 2 ** 31 - 1

/** One view. A segment is one row high, as its bar is; the others are as high as they need. */
export function View(props: { view: PluginView }) {
  // Bumped when a Time in the view reads differently, to draw it again.
  const [tick, setTick] = createSignal(0)
  const drawn = createMemo(() => {
    tick()
    return draw(props.view.tree, { rows: props.view.surface.kind === "segment" ? 1 : undefined })
  })
  createEffect(() => {
    const next = drawn().next
    if (next === undefined) return
    const timer = setTimeout(() => setTick((n) => n + 1), Math.min(MAX_WAIT, Math.max(1, next - Date.now())))
    onCleanup(() => clearTimeout(timer))
  })
  return <Element drawn={drawn()} />
}

// By index, not by item: every draw makes new objects, and the elements
// that are the same stay.
function Element(props: { drawn: Drawn }) {
  return (
    <Dynamic component={props.drawn.tag} class={props.drawn.class} style={props.drawn.style}>
      {props.drawn.text}
      <Index each={props.drawn.children}>{(child) => <Element drawn={child()} />}</Index>
    </Dynamic>
  )
}
