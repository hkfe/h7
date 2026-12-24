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
  | "waiting"
  | "next-thread"
  | "previous-thread"
  | Place
  | "tasks"
  | "keys"
  | Resize
  | "back"
  | "previous"
  | "next"
  | Scroll

/** The parts of a KeyboardEvent the keys are told from. */
export type Pressed = Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey" | "isComposing"> & Partial<Pick<KeyboardEvent, "code" | "repeat">>

/** What ctrl or cmd with a letter asks for. */
const LETTERS: Record<string, WindowKey> = { r: "chats", b: "threads", t: "tasks" }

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
    if (e.shiftKey) return undefined
    // Before the digits: a French keyboard has its only minus on the 6.
    if (char === "-") return "smaller"
    if (digit) return `thread-${Number(digit)}`
    if (char === "0" || e.code === "Digit0") return "usual-size"
    // The plus of a US keyboard, without its shift.
    if (char === "=") return "larger"
    if (Object.hasOwn(LETTERS, char)) return LETTERS[char]
    if (e.metaKey) return typing ? undefined : WITH_CMD[e.key]
    // cmd+n is left free: elsewhere it makes something new.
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

/** True for the keys that close the chat list, wherever the focus is: Esc, and the one that opened it. */
export const closesPicker = (e: Pressed) => closes(e, "chats")

/** The same for the task list. */
export const closesTasks = (e: Pressed) => closes(e, "tasks")

/** The same for the list of keys. */
export const closesShortcuts = (e: Pressed) => closes(e, "keys")

// The keys other files hear: the rows of the list that name one in `by`.

/** Where a key goes in the list of threads, in rows (sidebar.tsx); Enter presses the row, which is a button. */
export const listStep = (e: Pressed): number | undefined =>
  e.altKey || e.ctrlKey || e.metaKey || e.shiftKey ? undefined : ({ ArrowDown: 1, ArrowUp: -1, Home: -Infinity, End: Infinity } as Record<string, number>)[e.key]

/** The recent chat a key opens on the home screen, from 0 (home.tsx). By the key's place: with alt held, macOS types another character. */
export function recentAt(e: Pressed): number | undefined {
  const digit = /^Digit([1-4])$/.exec(e.code ?? "")
  return !digit || !e.altKey || e.ctrlKey || e.metaKey || e.shiftKey ? undefined : Number(digit[1]) - 1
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
  { keys: ["ctrl+n"], what: "the next thread that waits for you" },
  { keys: ["ctrl+b"], what: "to the threads and back", cmd: true },
  { keys: ["up", "down", "enter"], what: "in the threads: move, open", by: "sidebar.tsx" },
  { keys: ["ctrl+1-9"], what: "a thread by its place in the sidebar", cmd: true },
  { keys: ["ctrl+tab", "ctrl+pgdn"], what: "the next thread" },
  { keys: ["ctrl+shift+tab", "ctrl+pgup"], what: "the previous thread" },
  { keys: ["alt+1-4"], what: "on the home screen: a recent chat", by: "home.tsx" },
  { keys: ["ctrl+t"], what: "this thread's tasks", cmd: true },
  { keys: ["pgup", "pgdn"], what: "scroll the chat by a page" },
  { keys: ["ctrl+up", "ctrl+down"], what: "scroll it by three lines", mac: [] /* The system takes both, for its own windows. */ },
  { keys: ["home", "ctrl+home"], what: "the start of the chat", mac: ["home", "cmd+up"] },
  { keys: ["end", "ctrl+end"], what: "the end of the chat", mac: ["end", "cmd+down"] },
  { keys: ["[", "]"], what: "in a subagent: the one before, the one after" },
  { keys: ["esc"], what: "close; in a subagent: back" },
  { keys: ["ctrl+a"], what: "select the code or output you are in; again: the whole chat", cmd: true, by: "context.tsx" },
  { keys: ["ctrl+c"], what: "copy what is selected", cmd: true, by: "context.tsx" },
  { keys: ["shift+F10"], what: "the menu of what can be copied here", by: "context.tsx" },
  { keys: ["ctrl+plus", "ctrl+minus", "ctrl+0"], what: "larger text, smaller, the usual size", cmd: true },
  { keys: ["?", "F1", "ctrl+/"], what: "this list", cmd: true },
]

/** The names of `row`'s keys as this system has them; none when it has no such keys. */
export const keyNames = (row: Shortcut, mac: boolean): string[] => ((mac && row.mac) || row.keys).map((key) => (mac && row.cmd ? key.replace(/^ctrl\+/, "cmd+") : key))

/** True for the keys that reload a page in some webviews: the window would lose its thread. */
export const reloads = (e: Pressed) => e.key === "F5" || (character(e) === "r" && (e.ctrlKey || e.metaKey))

/** The entry `step` places from `current`'s; none past either end, as in the TUI. */
export function beside<T extends { id: string }>(list: readonly T[], current: string, step: 1 | -1): T | undefined {
  const at = list.findIndex((one) => one.id === current)
  return at < 0 ? undefined : list[at + step]
}
