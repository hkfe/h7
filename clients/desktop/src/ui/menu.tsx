// A button with a menu: the arrows, Home, End and a row's first letter move
// in it, Enter or Space chooses, Esc and Tab close it and give the focus
// back to the button; a press outside, or the focus going elsewhere, closes
// it too. It stays inside the main part of the window, over the button or
// under it. ./answer.tsx leaves the keys alone while one is open.

import { createEffect, createSignal, Index, type JSX, onCleanup, Show } from "solid-js"

import type { Watch } from "../state/watch"
import { menuStep, placed } from "./menus"

export interface MenuItem {
  id: string
  label: string
  /** What it means, under it. */
  note?: string
  /** The one that holds now. */
  current?: boolean
}

export interface MenuButtonProps {
  class?: string
  /** What the button and its menu are, for a screen reader. */
  label: string
  /** For a button that shows an icon alone. */
  title?: string
  items: readonly MenuItem[]
  /** Dim, and it does not open. It keeps the focus. */
  off?: boolean
  opened?: () => void
  /** Opens it too. */
  asked?: Watch
  choose: (id: string) => void
  /** What the button shows. */
  children: JSX.Element
}

export function MenuButton(props: MenuButtonProps) {
  const [open, setOpen] = createSignal(false)
  let root!: HTMLSpanElement
  let button!: HTMLButtonElement
  let menu: HTMLDivElement | undefined
  const rows = () => [...(menu?.querySelectorAll<HTMLElement>(".menu-item") ?? [])]
  const close = (back: boolean) => {
    if (!open()) return
    // First: a row that goes with the focus on it would lose it.
    if (back) button.focus({ preventScroll: true })
    setOpen(false)
  }
  const place = () => {
    if (!open() || !menu) return
    menu.style.maxHeight = ""
    const room = root.closest("main")?.getBoundingClientRect() ?? new DOMRect(0, 0, innerWidth, innerHeight)
    const { left, side, height } = placed(button.getBoundingClientRect(), { width: menu.offsetWidth, height: menu.offsetHeight }, room)
    menu.style.left = `${left}px`
    menu.style.maxHeight = `${height}px`
    menu.dataset.side = side
  }
  const show = () => {
    if (props.off || open()) return
    props.opened?.()
    setOpen(true)
    place()
    const all = rows()
    ;(all[props.items.findIndex((item) => item.current)] ?? all[0])?.focus()
  }
  createEffect(() => {
    if (props.off) close(root.contains(document.activeElement))
  })

  const deaf = props.asked?.on(show)
  if (deaf) onCleanup(deaf)

  const keydown = (e: KeyboardEvent) => {
    if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return
    // Held down, these would open it and choose at once.
    if (e.repeat && (e.key === "Enter" || e.key === " ")) return e.preventDefault()
    if (!open()) {
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return
      show()
      return e.preventDefault()
    }
    // The browser moves on from the button.
    if (e.key === "Tab") return close(true)
    const all = rows()
    const to = menuStep(e.key, all.indexOf(document.activeElement as HTMLElement), props.items.map((item) => item.label))
    if (e.key === "Escape") close(true)
    else if (to !== undefined) all[to]?.focus()
    else return
    e.preventDefault()
  }
  const outside = (e: PointerEvent) => !root.contains(e.target as Node) && close(false)
  // To nowhere, as when another app comes to the front, it may come back.
  const left = (e: FocusEvent) => e.relatedTarget instanceof Node && !root.contains(e.relatedTarget) && close(false)
  // Before whatever is pressed can stop it.
  window.addEventListener("pointerdown", outside, { capture: true })
  window.addEventListener("resize", place)
  onCleanup(() => {
    window.removeEventListener("pointerdown", outside, { capture: true })
    window.removeEventListener("resize", place)
  })

  return (
    <span class="menu-root" ref={root} onKeyDown={keydown} onFocusOut={left}>
      <button type="button" ref={button} class={props.class} aria-label={props.label} title={props.title} aria-haspopup="menu" aria-expanded={open()} aria-disabled={props.off ?? false} onClick={() => (open() ? close(true) : show())}>
        {props.children}
      </button>
      <Show when={open()}>
        {/* It can have the focus: WebKit gives a pressed button none, and the keys would be lost. */}
        <div class="menu" role="menu" aria-label={props.label} tabindex={-1} ref={menu}>
          {/* By place: a row that changes while the menu is open keeps the focus. */}
          <Index each={props.items}>
            {(item) => (
              <button
                type="button"
                class="menu-item"
                role="menuitemradio"
                aria-checked={item().current ?? false}
                tabindex={-1}
                // One highlight, for the pointer and the keys.
                onPointerMove={(e) => e.currentTarget.focus({ preventScroll: true })}
                onClick={() => {
                  close(true)
                  props.choose(item().id)
                }}
              >
                <span class="menu-label">{item().label}</span>
                <Show when={item().note}>
                  <span class="menu-note">{item().note}</span>
                </Show>
              </button>
            )}
          </Index>
        </div>
      </Show>
    </span>
  )
}
