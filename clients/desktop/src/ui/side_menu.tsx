// The sidebar's menus: of a section's icon, and of the user at the bottom.
// The keys are those of ./menu.tsx. The sections scroll, which would cut a
// menu inside them, so these are placed in the window (`position: fixed`),
// as wide as the sidebar lets them be.

import { createSignal, Index, type JSX, onCleanup, Show } from "solid-js"

import { menuStep, placed } from "./menus"

export interface SideItem {
  id: string
  label: string
  note?: string
  /** Whether it is the one that holds; left out: it does something, and holds nothing. */
  current?: boolean
}

export interface SideMenuProps {
  class?: string
  /** What the button does, for a button that shows an icon alone. */
  label?: string
  title: string
  /** What the menu is. */
  name: string
  items: readonly SideItem[]
  /** Over the items: words, nothing to press. */
  head?: JSX.Element
  choose: (id: string) => void
  /** Out of Tab's way: something else opens it by its key. */
  tabindex?: number
  /** Given a function that opens it. */
  reach?: (show: () => void) => void
  /** Takes the focus back in place of the button. */
  back?: () => void
  /** What the button shows. */
  children: JSX.Element
}

/** Between the menu and its button, as in ./menus.ts. */
const GAP = 6

export function SideMenu(props: SideMenuProps) {
  const [open, setOpen] = createSignal(false)
  let root!: HTMLDivElement
  let button!: HTMLButtonElement
  let menu: HTMLDivElement | undefined
  const rows = () => [...(menu?.querySelectorAll<HTMLElement>(".menu-item") ?? [])]
  const close = (back: boolean) => {
    if (!open()) return
    // First: a row that goes with the focus on it would lose it.
    if (back && props.back) props.back()
    else if (back) button.focus({ preventScroll: true })
    setOpen(false)
  }
  const place = () => {
    if (!open() || !menu) return
    menu.style.maxHeight = ""
    const at = button.getBoundingClientRect()
    const { left, right } = root.closest(".sidebar")!.getBoundingClientRect()
    const height = document.documentElement.clientHeight
    const to = placed(at, { width: menu.offsetWidth, height: menu.offsetHeight }, { left, right, top: 0, bottom: height })
    menu.style.left = `${at.left + to.left}px`
    menu.style.top = to.side === "below" ? `${at.bottom + GAP}px` : "auto"
    menu.style.bottom = to.side === "above" ? `${height - at.top + GAP}px` : "auto"
    menu.style.maxHeight = `${to.height}px`
  }
  const show = () => {
    if (open()) return
    setOpen(true)
    place()
    const all = rows()
    ;(all[props.items.findIndex((item) => item.current)] ?? all[0])?.focus()
  }

  props.reach?.(show)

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
  // Before whatever is pressed can stop it; and a scroll is heard only on its way down.
  window.addEventListener("pointerdown", outside, { capture: true })
  window.addEventListener("scroll", place, { capture: true })
  window.addEventListener("resize", place)
  onCleanup(() => {
    window.removeEventListener("pointerdown", outside, { capture: true })
    window.removeEventListener("scroll", place, { capture: true })
    window.removeEventListener("resize", place)
  })

  return (
    <div class="side-menu-root" ref={root} onKeyDown={keydown} onFocusOut={left}>
      <button type="button" ref={button} class={props.class} tabindex={props.tabindex} aria-label={props.label} title={props.title} aria-haspopup="menu" aria-expanded={open()} onClick={() => (open() ? close(true) : show())}>
        {props.children}
      </button>
      <Show when={open()}>
        {/* It can have the focus: WebKit gives a pressed button none, and the keys would be lost. */}
        <div class="menu side-menu" role="menu" aria-label={props.name} tabindex={-1} ref={menu}>
          {props.head}
          <Index each={props.items}>
            {(item) => (
              <button
                type="button"
                class="menu-item"
                role={item().current === undefined ? "menuitem" : "menuitemradio"}
                aria-checked={item().current}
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
    </div>
  )
}
