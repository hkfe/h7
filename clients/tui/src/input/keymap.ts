// The key map as the TUI reads it (spec §6.7). The server resolves it
// (`server/h7-lua/src/keymap.rs`): the user's `[keys]` overrides, the
// leader, conflicts. Each binding it sends is an action id and a key or
// a chord (`ctrl+space t`, keys split by a space). Here: H7's reserved
// keys, matching a chord key by key, which-key, and the help rows.

import type { KeyBinding } from "../protocol"

/** How long after a leader or a chord prefix which-key shows the next keys. */
export const WHICH_KEY_MS = 400

/** Keys H7 uses in every mode, which no binding takes (h7-manifest keys.rs `CORE_KEYS`; test/keymap_parity.test.ts keeps them equal). */
export const CORE_KEYS = new Set(["ctrl+c", "ctrl+d", "ctrl+r", "ctrl+n", "ctrl+j", "ctrl+o", "alt+o", "ctrl+v", "alt+v", "ctrl+w", "ctrl+up", "ctrl+down", "ctrl+home", "ctrl+end"])

/**
 * Keys the cards, the lists and the composer answer to, and any plain
 * character (h7-manifest keys.rs `INPUT_KEYS`): a binding for one would take it
 * from them, so it never fires.
 */
export const INPUT_KEYS = new Set([
  "enter", "shift+enter", "alt+enter", "ctrl+enter", "esc", "tab", "shift+tab", "up", "down", "left", "right",
  "home", "end", "pageup", "pagedown", "backspace", "delete",
])

/** True for a key H7 uses itself, which starts no binding. */
export const keyReserved = (name: string) => CORE_KEYS.has(name) || INPUT_KEYS.has(name) || [...name].length === 1

/** H7's own keys for `/help`: keys, what they do. */
export const H7_HELP: [string, string][] = [
  ["enter", "send (while Claude works: queue it)"],
  ["ctrl+enter", "steer: add it to the running turn, or send it first after it (never answers a card)"],
  ["shift+enter, ctrl+j", "new line"],
  ["up, down", "recall sent messages"],
  ["esc", "stop the turn"],
  ["esc (idle, empty input)", "transcript mode: j, k move a cursor over the rows; enter opens the row (a plugin's card); ? says who drew it; esc leaves"],
  ["ctrl+c", "copy the selection, stop the turn, clear the input, or quit (twice)"],
  ["ctrl+r", "open another chat"],
  ["/", "commands"],
  ["pgup, pgdn, ctrl+up, ctrl+down, wheel", "scroll the chat (ctrl+end: back to the bottom)"],
  ["ctrl+o", "the newest tool's whole input and output (an approval's, when one waits); left, right: the tools before and after"],
  ["alt+o, click", "unfold tools and thoughts"],
  ["drag", "select chat text and copy it (shift+drag: the terminal's own selection)"],
  ["up, down (empty chat)", "pick a recent chat; enter opens it"],
  ["? (empty input)", "show the shortcuts"],
  ["1, 2, 3 or y, e, n", "answer an approval: yes, edit the input first, no"],
]

/** H7's own keys for the `?` box: short, to fit in columns. */
export const H7_SHORTCUTS: [string, string][] = [
  ["enter", "send"],
  ["shift+enter", "new line"],
  ["/", "commands"],
  ["ctrl+r", "recent chats"],
  ["ctrl+n", "a thread that needs you"],
  ["↑ ↓", "history, queue"],
  ["alt+o", "expand tools"],
  ["@", "a file"],
  [process.platform === "win32" ? "alt+v" : "ctrl+v", "paste an image"],
  ["esc", "stop the turn"],
  ["pgup pgdn", "scroll"],
  ["ctrl+c", "copy, stop or quit"],
  ["drag", "select and copy"],
  ["shift+drag", "terminal select"],
  ["ctrl+d", "quit"],
]

/** The bindings a key can run: not an idle one, nor one that starts with a reserved key. */
const live = (bindings: KeyBinding[]) => bindings.filter((b) => b.after_ms === undefined && !keyReserved(b.key.split(" ")[0]!))

/** The keys bound to `action` now (`agents.threads`), for hints. */
export const keysFor = (bindings: KeyBinding[], action: string): string[] => live(bindings).filter((b) => b.action === action).map((b) => b.key)

/** The plugins' keys for help: the keys of each action, joined, and what it does. */
export function pluginRows(bindings: KeyBinding[]): [string, string][] {
  const rows = new Map<string, [string[], string]>()
  for (const b of live(bindings)) {
    const id = b.action ?? `${b.description}\n${b.key}`
    const row = rows.get(id)
    if (row) row[0].push(b.key)
    else rows.set(id, [[b.key], b.description])
  }
  return [...rows.values()].map(([keys, what]) => [keys.join(", "), what])
}

/** What a key does after the chord keys `pending` (none: a first key). */
export type Step =
  /** The binding whose whole key this ends: send it. */
  | { kind: "run"; key: string }
  /** The start of a longer chord: wait for the next key. */
  | { kind: "wait"; keys: string[] }
  /** No binding starts so. */
  | { kind: "none" }

export function step(bindings: KeyBinding[], pending: string[], name: string): Step {
  const keys = [...pending, name]
  const chord = keys.join(" ")
  const bound = live(bindings)
  if (bound.some((b) => b.key === chord)) return { kind: "run", key: chord }
  if (bound.some((b) => b.key.startsWith(`${chord} `))) return { kind: "wait", keys }
  return { kind: "none" }
}

/**
 * which-key: after the chord keys `pending`, each next key and what it
 * does, sorted by key. A key that starts longer chords reads `+N keys`.
 */
export function whichKey(bindings: KeyBinding[], pending: string[]): [string, string][] {
  const start = `${pending.join(" ")} `
  const next = new Map<string, { what?: string; more: number }>()
  for (const b of live(bindings)) {
    if (!b.key.startsWith(start)) continue
    const rest = b.key.slice(start.length).split(" ")
    const entry = next.get(rest[0]!) ?? { more: 0 }
    if (rest.length === 1) entry.what ??= b.description
    else entry.more += 1
    next.set(rest[0]!, entry)
  }
  return [...next.entries()]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([key, { what, more }]) => [key, what ?? (more === 1 ? "+1 key" : `+${more} keys`)])
}
