// The window's own keys, as in the TUI: ctrl+r the chat list, and inside a
// subagent Esc back and [ ] to the one before and after.

export type WindowKey = "chats" | "back" | "previous" | "next"

/** The parts of a KeyboardEvent the keys are told from. */
export type Pressed = Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey" | "isComposing">

/** What `e` asks of the window; none when it is not the window's. `inside`: a subagent's page is shown. */
export function windowKey(e: Pressed, inside: boolean): WindowKey | undefined {
  if (e.isComposing) return undefined
  // cmd+r too: ctrl is hardly used on a Mac.
  if (e.key.toLowerCase() === "r" && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey) return "chats"
  if (!inside || e.metaKey) return undefined
  // Many layouts type brackets with AltGr, which is alt, or on Windows ctrl and alt.
  if (e.ctrlKey && !e.altKey) return undefined
  if (e.key === "Escape") return "back"
  if (e.key === "[") return "previous"
  if (e.key === "]") return "next"
  return undefined
}

/** True for the keys that close the chat list, wherever the focus is: Esc, and the one that opened it. */
export const closesPicker = (e: Pressed) => !e.isComposing && (e.key === "Escape" || windowKey(e, false) === "chats")

/** True for the keys that reload a page in some webviews: the window would lose its thread. */
export const reloads = (e: Pressed) => e.key === "F5" || (e.key.toLowerCase() === "r" && (e.ctrlKey || e.metaKey))

/** The entry `step` places from `current`'s; none past either end, as in the TUI. */
export function beside<T extends { id: string }>(list: readonly T[], current: string, step: 1 | -1): T | undefined {
  const at = list.findIndex((one) => one.id === current)
  return at < 0 ? undefined : list[at + step]
}
