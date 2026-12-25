// A plugin view on the page: what `view/node` draws, as elements. Text
// goes in as text and styles through the DOM, never as HTML, so nothing a
// plugin sends is read as markup and the page's CSP holds.

import { type Accessor, createEffect, createMemo, createSignal, createUniqueId, Index, on, onCleanup, onMount, Show } from "solid-js"
import { Dynamic } from "solid-js/web"

import { type KeyResult, nodeAt, selects } from "../view/collections"
import { edited } from "../view/forms"
import { type Drawn, draw, PLAIN, type Slice, slicePath } from "../view/node"
import type { View as PluginView } from "../view/store"
import { ContentView } from "./content"
import { FieldControl } from "./field"
import { viewMoves } from "./moves"
import { sliceOf } from "./slices"

/** The longest a browser's timer waits: a longer one would fire at once. */
const MAX_WAIT = 2 ** 31 - 1

/** What the elements of a view tell it. */
interface Hears {
  press: (path: number[], id: string, event: MouseEvent, twist: boolean) => void
  /** A button of a Form. */
  button: (did: KeyResult, event: MouseEvent) => void
  change: (drawn: Drawn, value: string | number | boolean) => void
  /** The longest text a field takes. */
  most: number | undefined
}

/** One row of the bar or of the transcript's line it stands in; the others are as high as they need. */
function rowsOf({ surface }: PluginView): number | undefined {
  return surface.kind === "segment" || (surface.kind === "decoration" && (surface.place === "label" || surface.place === "gutter")) ? 1 : undefined
}

/** The components drawn: all of them only in a view that has a place of its own. */
const drawnIn = ({ surface }: PluginView) => (surface.kind === "segment" || surface.kind === "decoration" ? PLAIN : undefined)

/** What a press on row, tab or (`twist`) arrow `id` of the collection at `path` does, in turn. */
export function pressedAt(view: PluginView, path: number[], id: string, twist: boolean): KeyResult[] {
  const node = nodeAt(view.tree, path)
  if (twist) {
    const was = (node?.p.open ?? {}) as Record<string, boolean>
    const open = { ...was, [id]: !(Object.hasOwn(was, id) && was[id] === true) }
    return [{ path, set: { open }, event: { event: "toggle", value: open } }]
  }
  return node?.t === "Tabs" ? [selects(path, id)] : [selects(path, id), { path, event: { event: "activate", value: id } }]
}

/** One view. Lists are told apart by ids of its own. */
export function View(props: {
  view: PluginView
  /** What a List is called, for a screen reader. */
  label?: string
  /** A click on row `id` of the List at `path`; it takes the place of `act`. */
  choose?: (path: number[], id: string, event: MouseEvent) => void
  /** What a press or an edit did. Without it, and without `choose`, the view only shows. */
  act?: (did: KeyResult) => void
  /** The longest text a field takes, in UTF-16 units. */
  most?: number
  /** The box the view scrolls in: the view is made to fit its width, and only the rows in sight are drawn. */
  box?: () => HTMLElement
}) {
  const ids = createUniqueId()
  const moves = viewMoves()
  // Bumped when a Time in the view reads differently, or something in it moves on, to draw it again.
  const [tick, setTick] = createSignal(0)
  const { box } = props
  const fit = box ? createFit(box) : undefined
  const drawn = createMemo(() => {
    tick()
    return draw(props.view.tree, { rows: rowsOf(props.view), components: drawnIn(props.view), ids, label: props.label, moves: moves(), width: fit?.width(), slices: fit?.slices() })
  })
  if (fit) createEffect(on(drawn, fit.look))
  createEffect(() => {
    const next = drawn().next
    if (next === undefined) return
    const timer = setTimeout(() => setTick((n) => n + 1), Math.min(MAX_WAIT, Math.max(1, next - Date.now())))
    onCleanup(() => clearTimeout(timer))
  })
  const hears: Hears = {
    press(path, id, event, twist) {
      if (props.choose) return props.choose(path, id, event)
      if (!props.act) return
      // Not for a List this one is in as well.
      event.stopPropagation()
      // A drag that selects text is no press, and the second click of two meets what came of the first.
      if (event.detail > 1 || getSelection()?.isCollapsed === false) return
      for (const did of pressedAt(props.view, path, id, twist)) props.act(did)
    },
    button(did, event) {
      event.stopPropagation()
      if (event.detail < 2) props.act?.(did)
    },
    change: ({ path, field }, value) => props.act?.(edited(path, field!, value)),
    most: props.most,
  }
  return <Element drawn={drawn()} hears={hears} />
}

/** The cells `box` is wide, and the rows of its long collections that are in sight. */
function createFit(box: () => HTMLElement): { width: Accessor<number | undefined>; slices: Accessor<ReadonlyMap<string, Slice>>; look: () => void } {
  const [width, setWidth] = createSignal<number>()
  const [slices, setSlices] = createSignal<ReadonlyMap<string, Slice>>(new Map())
  const sized = () => {
    const at = box()
    // Not laid out: nothing is known, and nothing dropped.
    if (at.clientWidth === 0) return
    const probe = document.createElement("span")
    probe.textContent = "0".repeat(100)
    Object.assign(probe.style, { position: "absolute", visibility: "hidden", whiteSpace: "pre" })
    at.append(probe)
    const cell = probe.getBoundingClientRect().width / 100
    probe.remove()
    const { paddingLeft, paddingRight } = getComputedStyle(at)
    if (cell > 0) setWidth(Math.max(1, Math.floor((at.clientWidth - Number.parseFloat(paddingLeft) - Number.parseFloat(paddingRight)) / cell)))
    look()
  }
  const look = () => {
    const at = box()
    if (at.clientHeight === 0) return
    const top = at.getBoundingClientRect().top + at.clientTop
    const now = new Map<string, Slice>()
    for (const long of at.querySelectorAll<HTMLElement>("[data-total]")) {
      const line = Number.parseFloat(getComputedStyle(long).lineHeight)
      if (line > 0) now.set(long.dataset.path!, sliceOf(top - long.getBoundingClientRect().top, at.clientHeight, line, Number(long.dataset.total)))
    }
    const was = slices()
    const same = now.size === was.size && [...now].every(([path, { first, end }]) => was.get(path)?.first === first && was.get(path)?.end === end)
    if (!same) setSlices(now)
  }
  onMount(() => {
    const at = box()
    const watch = new ResizeObserver(sized)
    watch.observe(at)
    at.addEventListener("scroll", look, { passive: true })
    // Until its font is there a cell has another width.
    void document.fonts?.ready.then(() => at.isConnected && sized())
    onCleanup(() => {
      watch.disconnect()
      at.removeEventListener("scroll", look)
    })
  })
  return { width, slices, look }
}

// By index, not by item: every draw makes new objects, and the elements
// that are the same stay.
function Element(props: { drawn: Drawn; hears: Hears }) {
  const click = (event: MouseEvent) => {
    const { item, path, press, twist } = props.drawn
    if (press) props.hears.button(press, event)
    else if (item !== undefined) props.hears.press(path, item, event, twist === true)
  }
  /** What can have the focus says which node it is, for the keys (./surfaces.tsx). */
  const path = () => (props.drawn.attrs?.tabindex !== undefined || props.drawn.field || props.drawn.total !== undefined ? slicePath(props.drawn.path) : undefined)
  /** Another kind of control is another element. */
  const field = createMemo(() => props.drawn.field?.kind)
  return (
    <Dynamic component={props.drawn.tag} class={props.drawn.class} style={props.drawn.style} data-path={path()} data-total={props.drawn.total} {...props.drawn.attrs} onClick={click}>
      <Show
        when={field()}
        keyed
        fallback={
          <>
            {props.drawn.text}
            <Show when={props.drawn.content}>{(content) => <ContentView content={content()} />}</Show>
          </>
        }
      >
        {(_kind) => <FieldControl field={props.drawn.field!} most={props.hears.most} change={(value) => props.hears.change(props.drawn, value)} />}
      </Show>
      <Index each={props.drawn.children}>{(child) => <Element drawn={child()} hears={props.hears} />}</Index>
    </Dynamic>
  )
}
