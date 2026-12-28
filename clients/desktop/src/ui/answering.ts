// Which keys answer a card, and what they do to an approval: apart from the
// drawing (./answer.tsx, ./ask.tsx) so that tests can read it.

import type { Answering } from "../state/asks"
import type { Option } from "../state/cards"
import type { Pressed } from "./keys"

/**
 * What has the focus. `card`: the card, or something in it; `text`: what is
 * asked, which scrolls; `button`: a button or a link of the card; `field`:
 * a field of the card; `writing`: a field elsewhere; `beside`: a button
 * elsewhere, as the mode's once its menu closed; `none`: nothing.
 */
export type Focus = "card" | "text" | "button" | "field" | "writing" | "transcript" | "beside" | "none" | "elsewhere"

export type CardPress = Pressed & Pick<KeyboardEvent, "repeat" | "keyCode">

/** The characters that answer an approval; they do so while the transcript or a button elsewhere has the focus too, which have other keys of their own. */
export const APPROVAL_KEYS = /^[1-9yne]$/

/** While a character is composed; WebKit says so of the key that ends it only by this code. */
const COMPOSED = 229
export const composes = (e: Pick<KeyboardEvent, "isComposing" | "keyCode">) => e.isComposing || e.keyCode === COMPOSED

/** A key that writes. */
export const writes = (key: string) => [...key].length === 1 || key === "Backspace" || key === "Delete"

/**
 * What a key does, before the card says what it means. `take`: it is the
 * card's; `typed`: the user is typing, so the card waits again; `drop`:
 * nobody's, and the webview must not have it either; `leave`: not ours.
 * `answers`: the characters that answer the card. One of those pressed
 * while it is `guarded` is lost, but does not make the user wait longer, as
 * in the TUI; the arrows only move, so they need not wait.
 */
export function judge(e: CardPress, focus: Focus, guarded: boolean, answers: RegExp): "take" | "typed" | "drop" | "leave" {
  const { key } = e
  if (focus === "writing") return composes(e) || (writes(key) && !e.ctrlKey && !e.metaKey) ? "typed" : "leave"
  if (composes(e) || e.ctrlKey || e.metaKey || e.altKey) return "leave"
  // A field of the card hands on only the key that leaves it.
  if (focus === "field") return key === "Escape" && !e.repeat ? "take" : "leave"
  if (focus === "elsewhere" || ((focus === "transcript" || focus === "beside") && !APPROVAL_KEYS.test(key))) return "leave"
  const arrow = key.startsWith("Arrow")
  if (focus === "text" && (key === "ArrowUp" || key === "ArrowDown" || key === " ")) return "leave"
  // One held down since before the card came is no answer, on a button of it either.
  if (e.repeat && !arrow) return "drop"
  // The button that has the focus is pressed by these.
  if (focus === "button" && (key === "Enter" || key === " ")) return "leave"
  if (!guarded || arrow) return "take"
  return writes(key) && !answers.test(key) ? "typed" : "leave"
}

/** What a key does to an approval: moves the highlight to an option, chooses one, opens the input, leaves a box, or nothing though it is the card's. */
export type Act = { do: "move" | "choose"; at: number } | { do: "edit" | "back" | "nothing" }

/** None: it is not the card's. `editable`: its input may be edited. */
export function approvalKey(key: string, { shows, choice }: Pick<Answering, "shows" | "choice">, options: readonly Option[], editable: boolean): Act | undefined {
  if (shows !== "options") return key === "Escape" ? { do: "back" } : undefined
  const last = options.length - 1
  if (/^[1-9]$/.test(key)) return Number(key) <= options.length ? { do: "choose", at: Number(key) - 1 } : { do: "nothing" }
  switch (key) {
    case "ArrowUp":
      return { do: "move", at: Math.max(0, choice - 1) }
    case "ArrowDown":
      return { do: "move", at: Math.min(last, choice + 1) }
    case "Enter":
      return { do: "choose", at: Math.min(last, choice) }
    case "y":
      return { do: "choose", at: 0 }
    case "n":
    case "Escape":
      return { do: "choose", at: last }
    case "e":
      return { do: editable ? "edit" : "nothing" }
  }
  return undefined
}

/** What Enter does in a box of the card: `send` it, a new `line` that the box writes itself, or nothing. `long`: a line is what it mostly takes, so ctrl or cmd sends. */
export function boxEnter(e: CardPress, long: boolean): "send" | "line" | "nothing" | undefined {
  if (e.key !== "Enter" || composes(e)) return undefined
  const strong = e.ctrlKey || e.metaKey
  if (e.altKey || (!strong && (long || e.shiftKey))) return "line"
  // Held down since it opened the box, it would send it empty.
  return e.repeat ? "nothing" : "send"
}
