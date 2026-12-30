// The window's own keys and the list of them. Most are the TUI's: ctrl+r
// the chat list, ctrl+b the threads, ctrl+n the one that waits, ctrl+t the
// tasks, and inside a subagent Esc back and [ ] to the one before and after.
//
// ctrl works on every system, as the plugins' bars name it (`ctrl+t`). Where
// a row of the list says so, cmd does the same: ctrl is hardly used on a Mac.

import type { Scroll } from "./reach"

export const MAC = /^Mac/.test(navigator.platform)

/** Makes the text larger, smaller, or as it was. */
type Resize = "larger" | "smaller" | "usual-size"

/** A thread by its place in the sidebar, from 1. */
type Place = `thread-${number}`

export type WindowKey =
  | "chats"
  | "threads"
  | "new-thread"
  | "waiting"
  | "next-thread"
  | "previous-thread"
  | Place
  | "tasks"
  | "panels"
  | "keys"
  | "settings"
  | Resize
  | "back"
  | "previous"
  | "next"
  | Scroll

/** The parts of a KeyboardEvent the keys are told from. */
export type Pressed = Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey" | "isComposing"> & Partial<Pick<KeyboardEvent, "code" | "repeat">>

/** What ctrl or cmd with a letter asks for. */
const LETTERS: Record<string, WindowKey> = { r: "chats", b: "threads", t: "tasks", l: "panels", ",": "settings" }

/** What a key alone scrolls to, unless a text box has the keys. */
const ALONE: Record<string, Scroll> = { Home: "start", End: "end" }

/** The same with ctrl. */
const WITH_CTRL: Record<string, Scroll> = { ArrowUp: "line-up", ArrowDown: "line-down", Home: "start", End: "end" }

/** With cmd, as everywhere on a Mac. */
const WITH_CMD: Record<string, Scroll> = { ArrowUp: "start", ArrowDown: "end" }

const SCROLLS: ReadonlySet<string> = new Set<Scroll>(["line-up", "line-down", "page-up", "page-down", "start", "end"])

export const isScroll = (key: WindowKey): key is Scroll => SCROLLS.has(key)

/** Which way `key` changes the size of the text; none when it does not. */
export const resizeOf = (key: WindowKey | undefined): 1 | -1 | 0 | undefined => (key === "larger" ? 1 : key === "smaller" ? -1 : key === "usual-size" ? 0 : undefined)

/** The place `thread-3` names; none for another key. */
export const placeOf = (key: WindowKey): number | undefined => (key.startsWith("thread-") ? Number(key.slice("thread-".length)) : undefined)

/**
 * The key's character, small. A layout with no Latin letters (Cyrillic,
 * Greek, Hebrew) is asked by the key's place on a US keyboard.
 */
function character(e: Pressed): string {
  if (e.key.length !== 1 || e.key.charCodeAt(0) < 128) return e.key.length === 1 ? e.key.toLowerCase() : e.key
  const letter = /^Key([A-Z])$/.exec(e.code ?? "")
  if (letter) return letter[1]!.toLowerCase()
  const signs: Record<string, string> = { BracketLeft: "[", BracketRight: "]", Slash: e.shiftKey ? "?" : "/" }
  return signs[e.code ?? ""] ?? e.key
}

/** ctrl or cmd with `letter` alone, for what hears its own keys. */
export const withCommand = (e: Pressed, letter: string) => (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && character(e) === letter

/** What `e` asks of the window; none when it is not the window's. `inside`: a subagent's page is shown; `typing`: a text box has the keys. */
export function windowKey(e: Pressed, inside: boolean, typing = false): WindowKey | undefined {
  // An input method's own keys, Esc and Enter too.
  if (e.isComposing) return undefined
  const char = character(e)
  if (e.key === "F1" && !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey) return "keys"
  // One of the two, and no alt: ctrl and alt is AltGr, which types.
  if (e.ctrlKey !== e.metaKey && !e.altKey) {
    // Many layouts have it on another key, with shift.
    if (char === "/") return "keys"
    // By the key's place: a French keyboard types digits with shift.
    const digit = e.shiftKey ? undefined : /^Digit([1-9])$/.exec(e.code ?? "")?.[1]
    // A Czech keyboard has the plus on the 1, and other keys for it.
    if (char === "+" && !digit) return "larger"
    if (e.ctrlKey && e.key === "Tab") return e.shiftKey ? "previous-thread" : "next-thread"
    if (char === "n" && e.metaKey !== e.shiftKey) return "new-thread"
    if (e.shiftKey) return undefined
    // Before the digits: a French keyboard has its only minus on the 6.
    if (char === "-") return "smaller"
    if (digit) return `thread-${Number(digit)}`
    if (char === "0" || e.code === "Digit0") return "usual-size"
    // The plus of a US keyboard, without its shift.
    if (char === "=") return "larger"
    if (Object.hasOwn(LETTERS, char)) return LETTERS[char]
    if (e.metaKey) return typing ? undefined : WITH_CMD[e.key]
    if (char === "n") return "waiting"
    if (e.key === "PageDown") return "next-thread"
    if (e.key === "PageUp") return "previous-thread"
    // In a text box these move the caret.
    return typing ? undefined : WITH_CTRL[e.key]
  }
  if (e.metaKey) return undefined
  if (!e.altKey && !e.shiftKey) {
    if (e.key === "PageUp") return "page-up"
    if (e.key === "PageDown") return "page-down"
    if (!typing && Object.hasOwn(ALONE, e.key)) return ALONE[e.key]
  }
  // The rest is what a text box types, or its own Esc.
  if (typing) return undefined
  if (char === "?") return "keys"
  if (!inside) return undefined
  if (e.key === "Escape") return "back"
  // Many layouts type brackets with AltGr, which is alt, or on Windows ctrl and alt.
  if (char === "[") return "previous"
  if (char === "]") return "next"
  return undefined
}

/** Whether `e` closes what `key` opened. Not while it is held down: that press opened it. */
const closes = (e: Pressed, key: WindowKey) => !e.isComposing && !e.repeat && (e.key === "Escape" || windowKey(e, false) === key)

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

/** What a key does in the text box; none: what it does in any. ctrl+Enter and cmd+Enter both steer: a Mac may keep ctrl+Enter for its own menu. */
export function boxKey(e: Pressed): "send" | "steer" | "line" | "leave" | "up" | "down" | undefined {
  const plain = !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey
  switch (e.key) {
    case "Enter":
      // With shift the box makes the line itself.
      return e.shiftKey ? undefined : e.altKey ? "line" : e.ctrlKey || e.metaKey ? "steer" : "send"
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
export const closesPicker = (e: Pressed) => closes(e, "chats")

/** The same for the task list. */
export const closesTasks = (e: Pressed) => closes(e, "tasks")

/** The same for the settings. */
export const closesSettings = (e: Pressed) => closes(e, "settings")

/** The same for the list of keys. */
export const closesShortcuts = (e: Pressed) => closes(e, "keys")

// The keys other files hear: the rows of the list that name one in `by`.

/** Where a key goes in the list of threads, in rows (sidebar.tsx); Enter presses the row, which is a button. */
export const listStep = (e: Pressed): number | undefined =>
  e.altKey || e.ctrlKey || e.metaKey || e.shiftKey ? undefined : ({ ArrowDown: 1, ArrowUp: -1, Home: -Infinity, End: Infinity } as Record<string, number>)[e.key]

/** The key of a new thread, as it is written and for `aria-keyshortcuts`. ctrl+n stays the TUI's: to a thread that waits. */
export const NEW_THREAD = MAC ? { name: "cmd+n", aria: "Meta+N" } : { name: "ctrl+shift+n", aria: "Control+Shift+N" }

/** The keys that open recent chat 1 to `count` on the home screen, as they are written. On a Mac option and a digit type `#`, `@` and the like, and cmd and a digit is a thread. */
export const recentName = (count: number, mac = MAC) => `${mac ? "cmd+alt" : "alt"}+1${count > 1 ? `-${count}` : ""}`

/** The recent chat a key opens on the home screen, from 0 (home.tsx). By the key's place: with alt held, macOS types another character. */
export function recentAt(e: Pressed, mac = MAC): number | undefined {
  const digit = /^Digit([1-4])$/.exec(e.code ?? "")
  return !digit || !e.altKey || e.ctrlKey || e.metaKey !== mac || e.shiftKey ? undefined : Number(digit[1]) - 1
}

/** What a key does with what can be copied (context.tsx). */
export function copyKey(e: Pressed): "menu" | "all" | "copy" | undefined {
  if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) return "menu"
  return withCommand(e, "a") ? "all" : withCommand(e, "c") ? "copy" : undefined
}

/** Whether `target` is where the user types: a letter there is its own. */
export function typesIn(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  if (target instanceof HTMLInputElement) return !["button", "checkbox", "radio", "range", "reset", "submit"].includes(target.type)
  return target instanceof HTMLTextAreaElement || target.isContentEditable
}

const NAMES: Record<string, string> = { Escape: "esc", " ": "space", ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right" }

/** `e` as plugins name a key (`ctrl+g`, `alt+shift+k`, `f6`; ../state/plugin_keys.ts); none for one no plugin has. `altGraph`: AltGr is held, which types. */
export function pluginKey(e: Pressed, altGraph: boolean, mac = MAC): string | undefined {
  if (e.isComposing || e.metaKey || altGraph || ["Shift", "Control", "Alt", "CapsLock", "Unidentified"].includes(e.key)) return undefined
  // On a Mac option types another character, or a dead key: the key's place says which it is.
  const placed = mac && e.altKey ? /^(?:Key|Digit)([A-Z0-9])$/.exec(e.code ?? "")?.[1]?.toLowerCase() : undefined
  if (e.key === "Dead" && !placed) return undefined
  const name = placed ?? NAMES[e.key] ?? character(e).toLowerCase()
  const shift = e.shiftKey && (name.length > 1 || /^\p{L}$/u.test(name))
  return `${e.ctrlKey ? "ctrl+" : ""}${e.altKey ? "alt+" : ""}${shift ? "shift+" : ""}${name}`
}

/** What the list of keys says, in its order. */
export interface Shortcut {
  /** Each a key's name as the user reads it (`ctrl+1-9`: each of the nine); any one of them does it. */
  keys: readonly string[]
  what: string
  /** On a Mac, these in place of `keys`; with none, that list leaves the row out. */
  mac?: readonly string[]
  /** On a Mac, cmd in place of ctrl does it as well. */
  cmd?: true
  /** The file that hears it, when it is not `windowKey` above. */
  by?: string
}

export const SHORTCUTS: readonly Shortcut[] = [
  { keys: ["ctrl+r"], what: "open a chat", cmd: true },
  { keys: ["ctrl+shift+n"], what: "a new thread", mac: ["cmd+n"] },
  { keys: ["ctrl+n"], what: "the next thread that waits for you" },
  { keys: ["ctrl+b"], what: "to the threads and back; shows a hidden sidebar", cmd: true },
  { keys: ["up", "down", "enter"], what: "in the threads: move, open", by: "sidebar.tsx" },
  { keys: ["left", "right"], what: "in the agents: close, open a swarm", by: "swarm.tsx" },
  { keys: ["ctrl+1-9"], what: "a thread by its place in the sidebar", cmd: true },
  { keys: ["ctrl+tab", "ctrl+pgdn"], what: "the next thread" },
  { keys: ["ctrl+shift+tab", "ctrl+pgup"], what: "the previous thread" },
  { keys: ["alt+1-4"], what: "on the home screen, while nothing is written: a recent chat", mac: ["cmd+alt+1-4"], by: "home.tsx" },
  { keys: ["ctrl+t"], what: "this thread's tasks", cmd: true },
  { keys: ["ctrl+l"], what: "the plugins' panels, palettes and words", cmd: true },
  { keys: ["ctrl+,"], what: "the settings of H7 and its plugins", cmd: true },
  { keys: ["pgup", "pgdn"], what: "scroll the chat by a page" },
  { keys: ["ctrl+up", "ctrl+down"], what: "scroll it by three lines", mac: [] /* The system takes both, for its own windows. */ },
  { keys: ["home", "ctrl+home"], what: "the start of the chat", mac: ["home", "cmd+up"] },
  { keys: ["end", "ctrl+end"], what: "the end of the chat", mac: ["end", "cmd+down"] },
  { keys: ["[", "]"], what: "in a subagent: the one before, the one after" },
  { keys: ["esc"], what: "close; stop the turn; in a subagent: back" },
  { keys: ["enter"], what: "in the text box: send", by: "composer.tsx" },
  { keys: ["ctrl+enter"], what: "in the text box: send to the front of the queue; into the running turn once an agent can take it (never answers a card)", cmd: true, by: "composer.tsx" },
  { keys: ["shift+enter", "ctrl+j"], what: "in the text box: a new line", by: "composer.tsx" },
  { keys: ["up", "down"], what: "in the empty text box: the queue, then what was sent before", by: "composer.tsx" },
  { keys: ["ctrl+a"], what: "select the code or output you are in; again: the whole chat", cmd: true, by: "context.tsx" },
  { keys: ["ctrl+c"], what: "copy what is selected", cmd: true, by: "context.tsx" },
  { keys: ["shift+F10"], what: "the menu of what can be copied here", by: "context.tsx" },
  { keys: ["ctrl+plus", "ctrl+minus", "ctrl+0"], what: "larger text, smaller, the usual size", cmd: true },
  { keys: ["?", "F1", "ctrl+/"], what: "this list", cmd: true },
]

/** The app's own keys, on every system: no plugin has one of them. */
export const OWN_KEYS: readonly string[] = SHORTCUTS.flatMap(({ keys }) => keys).flatMap((key) => {
  const range = /^(.*\+)(\d)-(\d)$/.exec(key)
  return range ? Array.from({ length: Number(range[3]) - Number(range[2]) + 1 }, (_, i) => `${range[1]}${Number(range[2]) + i}`) : [key]
})

/** The names of `row`'s keys as this system has them; none when it has no such keys. */
export const keyNames = (row: Shortcut, mac: boolean): string[] => ((mac && row.mac) || row.keys).map((key) => (mac && row.cmd ? key.replace(/^ctrl\+/, "cmd+") : key))

/** True for the keys that reload a page in some webviews: the window would lose its thread. */
export const reloads = (e: Pressed) => e.key === "F5" || (character(e) === "r" && (e.ctrlKey || e.metaKey))

/** The entry `step` places from `current`'s; none past either end, as in the TUI. */
export function beside<T extends { id: string }>(list: readonly T[], current: string, step: 1 | -1): T | undefined {
  const at = list.findIndex((one) => one.id === current)
  return at < 0 ? undefined : list[at + step]
}

/** In the agents' sidebar: whether `e` opens a swarm (true) or closes it (false). */
export function foldKey(e: Pressed): boolean | undefined {
  if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return undefined
  return e.key === "ArrowRight" ? true : e.key === "ArrowLeft" ? false : undefined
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
