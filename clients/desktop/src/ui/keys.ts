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

/** Whether this is a Mac, where cmd is used for ctrl. */
const MAC = typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent)

/** The key of a new thread, as it is written and for `aria-keyshortcuts`. ctrl+n stays free: in the TUI it goes to a thread that needs you. */
export const NEW_THREAD = MAC ? { name: "cmd+n", aria: "Meta+N" } : { name: "ctrl+shift+n", aria: "Control+Shift+N" }

/** True for the key of a new thread. */
export function startsThread(e: Pressed, mac = MAC): boolean {
  if (e.isComposing || e.altKey || e.key.toLowerCase() !== "n") return false
  return mac ? e.metaKey && !e.ctrlKey && !e.shiftKey : e.ctrlKey && e.shiftKey && !e.metaKey
}

/** The key that opens recent chat 1 to `count` on the home screen, as it is written. On a Mac option and a digit type `#`, `@` and the like. */
export const recentName = (count: number, mac = MAC) => `${mac ? "cmd" : "alt"}+1${count > 1 ? `-${count}` : ""}`

/** Which of the recent chats `e` opens, from 0; none once something is `written`, as in the TUI. */
export function recentAt(e: Omit<Pressed, "key"> & Pick<KeyboardEvent, "code">, written: boolean, mac = MAC): number | undefined {
  // By the key's place: some layouts type a digit only with shift.
  const digit = /^Digit([1-4])$/.exec(e.code)
  if (!digit || written || e.isComposing || e.ctrlKey || e.shiftKey || (mac ? !e.metaKey || e.altKey : !e.altKey || e.metaKey)) return undefined
  return Number(digit[1]) - 1
}

/** True for a key an IME has: the Enter that ends its word is 229 in WebKit, with `isComposing` off. */
export const composes = (e: Pick<KeyboardEvent, "isComposing" | "keyCode">) => e.isComposing || e.keyCode === 229

/** True for a key held down that must act once: Enter would send what comes back, and Esc go on to stop the turn. */
export const repeats = (e: Pressed & Pick<KeyboardEvent, "repeat">) => e.repeat && (e.key === "Escape" || (e.key === "Enter" && !e.shiftKey && !e.altKey))

/** What a key does in the open `/` or `@` menu of `count` rows: they come before the text box's own. ctrl+Enter and cmd+Enter are Enter here too. */
export function menuKey(e: Pressed, count: number): "up" | "down" | "close" | "complete" | "choose" | undefined {
  if (e.altKey || e.shiftKey) return undefined
  if (e.key === "Enter") return "choose"
  if (e.ctrlKey || e.metaKey) return undefined
  switch (e.key) {
    case "ArrowUp":
      return count > 0 ? "up" : undefined
    case "ArrowDown":
      return count > 0 ? "down" : undefined
    case "Escape":
      return "close"
    case "Tab":
      return "complete"
    default:
      return undefined
  }
}

/** What a key does in the text box; none: what it does in any. */
export function boxKey(e: Pressed): "send" | "line" | "leave" | "up" | "down" | undefined {
  const plain = !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey
  switch (e.key) {
    case "Enter":
      // With shift the box makes the line itself.
      return e.shiftKey ? undefined : e.altKey ? "line" : "send"
    case "j":
      return e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey ? "line" : undefined
    case "Escape":
      return plain ? "leave" : undefined
    case "ArrowUp":
      return plain ? "up" : undefined
    case "ArrowDown":
      return plain ? "down" : undefined
    default:
      return undefined
  }
}

/** What a key outside the text box is for it: Esc, or a character that goes in. `altGraph`: AltGr is held. */
export function outsideKey(e: Pressed, altGraph: boolean, mac = MAC): "leave" | "type" | undefined {
  if (e.key === "Escape") return boxKey(e) === "leave" ? "leave" : undefined
  // A space scrolls the thread.
  if (e.key !== "Dead" && (e.key.length !== 1 || e.key === " ")) return undefined
  // AltGr is ctrl and alt on Windows; on a Mac option types, and is no AltGr.
  return altGraph || (!e.ctrlKey && !e.metaKey && (mac || !e.altKey)) ? "type" : undefined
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

/** The row a key in the menu goes to, of `count` from `at` (-1: none), around the ends; none for another key. */
export function stepped(key: string, at: number, count: number): number | undefined {
  switch (key) {
    case "ArrowDown":
      return (at + 1) % count
    case "ArrowUp":
      return at <= 0 ? count - 1 : at - 1
    case "Home":
      return 0
    case "End":
      return count - 1
    default:
      return undefined
  }
}
