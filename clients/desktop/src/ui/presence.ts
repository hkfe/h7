// Whether someone looks at the window, for src/state/presence.ts.

import type { Presence } from "../state/presence"

/** What the user does with the window; a move of the mouse alone is none, as in the TUI. */
const INPUT = ["keydown", "pointerdown", "wheel", "input", "paste"] as const

/** Tells the presence `of` the app shown what `page` says from now on. The function returned tells a new app how it is now. */
export function watchPresence(of: () => Presence | undefined, page: Window = window): (presence: Presence) => void {
  const { document } = page
  // A window that is minimised, hidden or wholly covered is not looked at, whatever has the focus.
  const visible = () => document.visibilityState === "visible"
  const looked = () => visible() && document.hasFocus()
  page.addEventListener("focus", () => {
    const presence = of()
    presence?.focus(visible())
    // Who comes back by the app switcher has pressed a key, only not here.
    if (visible()) presence?.input()
  })
  // Not `looked`: the focus may still count as the page's while it says that it goes.
  page.addEventListener("blur", () => of()?.focus(false))
  document.addEventListener("visibilitychange", () => of()?.focus(looked()))
  for (const type of INPUT) page.addEventListener(type, () => of()?.input(), { capture: true, passive: true })
  return (presence) => presence.focus(looked())
}
