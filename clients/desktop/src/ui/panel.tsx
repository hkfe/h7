// A dialog over the thread: the tasks, the list of keys. The keys go in when
// it opens, Tab stays in, Esc or a press beside it closes it, and then the
// keys go back where they were.

import { type JSX, onCleanup, onMount } from "solid-js"

import type { Pressed } from "./keys"
import { transcriptReach } from "./reach"

/** What a button that opens a panel names in `aria-controls`. */
export const PANEL = "panel"

/** Whether something has the keys: with nothing focused they go to the page as a whole. */
const taken = () => document.activeElement !== null && document.activeElement !== document.body

/** Gives the keys back to `to`, or to the chat when that is gone. */
export function giveBack(to: Element | null) {
  if (to instanceof HTMLElement && to !== document.body && to.isConnected) to.focus({ preventScroll: true })
  // Gone, or hidden meanwhile.
  if (document.activeElement !== to || !taken()) transcriptReach()?.focus()
}

export interface PanelProps {
  title: string
  /** At the right of the title: a count. */
  note?: string
  /** Under what it shows: what its keys do. */
  foot?: JSX.Element
  /** Whether a key closes it: Esc, and the one that opened it. */
  closes: (event: Pressed) => boolean
  close: () => void
  /** Its own keys, before Tab and those that close it. */
  onKey?: (event: KeyboardEvent) => void
  /** What has the keys first; the panel itself without one. */
  first?: () => HTMLElement | undefined
  children: JSX.Element
}

export function Panel(props: PanelProps) {
  let panel!: HTMLDivElement
  const before = document.activeElement
  const inside = () => panel.contains(document.activeElement)

  const outside = (event: PointerEvent) => {
    const at = event.target as Element
    // The button that opened it closes it itself, and the menu copies from it.
    if (!panel.contains(at) && !at.closest(`[aria-controls="${PANEL}"], .context-menu`)) props.close()
  }
  onMount(() => {
    const first = props.first?.()
    if (first) first.focus()
    else panel.focus({ preventScroll: true })
    document.addEventListener("pointerdown", outside)
  })
  onCleanup(() => {
    document.removeEventListener("pointerdown", outside)
    // Unless something else took them meanwhile.
    if (inside() || !taken()) giveBack(before)
  })

  /** Round at the ends. */
  const tab = (event: KeyboardEvent) => {
    const stops = [...panel.querySelectorAll<HTMLElement>("button, a[href], input, textarea, select, [tabindex]")].filter((stop) => stop.tabIndex >= 0 && !stop.matches(":disabled"))
    event.preventDefault()
    const at = stops.indexOf(document.activeElement as HTMLElement)
    const next = event.shiftKey ? (at <= 0 ? stops.at(-1) : stops[at - 1]) : stops[at + 1] ?? stops[0]
    ;(next ?? panel).focus()
  }

  const onKey = (event: KeyboardEvent) => {
    props.onKey?.(event)
    if (event.defaultPrevented || event.isComposing) return
    if (event.key === "Tab" && !event.ctrlKey && !event.altKey && !event.metaKey) tab(event)
    else if (props.closes(event)) {
      event.preventDefault()
      // One Esc closes one thing.
      event.stopPropagation()
      props.close()
    }
  }

  return (
    <div class="panel" id={PANEL} ref={panel} role="dialog" aria-modal="true" aria-labelledby="panel-title" tabindex="-1" onKeyDown={onKey}>
      <header class="panel-head">
        <h2 id="panel-title">{props.title}</h2>
        <span>{props.note}</span>
      </header>
      {props.children}
      <footer class="panel-foot">{props.foot}</footer>
    </div>
  )
}
