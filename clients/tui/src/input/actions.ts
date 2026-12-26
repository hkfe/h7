// The TUI's own keys, each bound to a shared action id from the server's
// registry (`@h7/client`, generated from the schema). The keys stay local to
// the TUI; the ids, the labels and the help come from the server. A key means
// one thing per mode: `y` approves on an approval card and is text in the
// composer. The registry check (unknown ids, a key bound twice) is the
// client package's `bindKeys`; the TUI adds no lookup of its own.

import { type ActionId, availableActions, bindKeys, type CapabilitySet, type KeyBindings } from "@h7/client"

/** Where the keys go: the composer (no card waits), or an approval card. */
export type KeyMode = "composer" | "card"

/** The image paste key the shortcuts box shows: Windows terminals keep ctrl+v for their own paste. */
const PASTE_IMAGE = process.platform === "win32" ? ["alt+v", "ctrl+v"] : ["ctrl+v", "alt+v"]

/** Keys that do the same in every mode. An action's first key is the one the shortcuts box shows. */
const GLOBAL: Partial<Record<ActionId, string[]>> = {
  "ui.recent_chats": ["ctrl+r"],
  "ui.next_waiting_thread": ["ctrl+n"],
  "ui.paste_image": PASTE_IMAGE,
  "ui.scroll_up": ["pageup", "ctrl+up"],
  "ui.scroll_down": ["pagedown", "ctrl+down"],
  "ui.scroll_bottom": ["ctrl+end"],
  "ui.tool_detail": ["ctrl+o"],
  "ui.expand_tools": ["alt+o"],
  "ui.quit": ["ctrl+d"],
}

/**
 * The TUI's default keys per mode, in help order. Plain characters (`/`, `@`,
 * `?`, `y`) are actions only where the mode says so; see `actionFor`.
 * ctrl+enter steers in both modes: it is never a card's answer.
 */
export const DEFAULT_KEYS: Record<KeyMode, Partial<Record<ActionId, string[]>>> = {
  composer: {
    "ui.send": ["enter"],
    "ui.steer": ["ctrl+enter"],
    "ui.newline": ["shift+enter", "alt+enter", "ctrl+j"],
    "ui.history_prev": ["up"],
    "ui.history_next": ["down"],
    "ui.stop": ["esc"],
    "ui.commands": ["/"],
    "ui.attach_file": ["@"],
    "ui.shortcuts": ["?"],
    ...GLOBAL,
  },
  card: {
    "ui.approve": ["y"],
    "ui.approve_edit": ["e"],
    "ui.deny": ["n", "esc"],
    "ui.steer": ["ctrl+enter"],
    ...GLOBAL,
  },
}

/** Each mode's key map, checked against the registry by `bindKeys`. */
export const BINDINGS: Record<KeyMode, KeyBindings<string>> = {
  composer: bindKeys(DEFAULT_KEYS.composer),
  card: bindKeys(DEFAULT_KEYS.card),
}

/** Problems `bindKeys` found in the default maps: ids the registry does not know and keys bound twice in one mode. */
export function keyProblems(): string[] {
  return (Object.keys(BINDINGS) as KeyMode[]).flatMap((mode) => [
    ...BINDINGS[mode].unknown.map((id) => `${mode}: unknown action ${id}`),
    ...BINDINGS[mode].conflicts.map((c) => `${mode}: ${c.key} is bound to ${c.kept} and ${c.dropped}`),
  ])
}

/** What the composer holds when a key comes: a plain character is an action only on an empty input. */
export interface KeyContext {
  /** The capabilities the server listed in its hello reply. */
  caps: CapabilitySet
  /** True when the composer is empty. */
  empty: boolean
}

/** A single character, with no ctrl or alt: text in the composer. */
const plain = (key: string) => [...key].length === 1

/**
 * The action `key` runs in `mode`, if any. An action the server did not list
 * is never run. In the composer a plain character is text unless the input
 * is empty, so `/` opens the commands only at the start of a message.
 */
export function actionFor(mode: KeyMode, key: string, ctx: KeyContext): ActionId | undefined {
  if (mode === "composer" && plain(key) && !ctx.empty) return undefined
  const action = BINDINGS[mode].byKey.get(key)
  if (action === undefined) return undefined
  return availableActions(ctx.caps).includes(action) ? action : undefined
}

/** Each action the server listed, once, in registry order, with its keys in every mode (each key once). */
export function boundActions(caps: CapabilitySet): [ActionId, string[]][] {
  const keys = new Map<ActionId, string[]>()
  for (const mode of Object.keys(BINDINGS) as KeyMode[]) {
    for (const [key, action] of BINDINGS[mode].byKey) {
      const list = keys.get(action) ?? []
      if (!list.includes(key)) list.push(key)
      keys.set(action, list)
    }
  }
  return availableActions(caps).flatMap((action) => {
    const list = keys.get(action)
    return list ? [[action, list] as [ActionId, string[]]] : []
  })
}

/**
 * Keys the TUI handles that the registry has no action id for yet (asked of
 * the schema track): ctrl+c copies, stops or quits; ctrl+home scrolls to the
 * top; ctrl+w closes a split.
 */
export const UNBOUND_KEYS = ["ctrl+c", "ctrl+home", "ctrl+w"]

/** Keys the cards, the lists and the composer move and edit with. Each list or card reads them itself. */
export const LIST_KEYS = ["enter", "esc", "tab", "shift+tab", "up", "down", "left", "right", "home", "end", "pageup", "pagedown", "backspace", "delete"]
