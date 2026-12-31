// The TUI's own keys, each bound to a shared action id from the server's
// registry (`@h7/client`, generated from the schema). The keys stay local to
// the TUI; the ids, the labels and the help come from the server. A key means
// one thing per mode: `y` approves on an approval card and is text in the
// composer. The registry check (unknown ids, a key bound twice) is the
// client package's `bindKeys`; the TUI adds no lookup of its own.

import { type ActionId, availableActions, bindKeys, Capabilities, type CapabilitySet, type KeyBindings } from "@h7/client"
import { CAPABILITIES } from "@h7/client/gen"

/** Where the keys go: the composer (no card waits), or an approval card. */
export type KeyMode = "composer" | "card"

/** The image paste key the shortcuts box shows: Windows terminals keep ctrl+v for their own paste. */
const PASTE_IMAGE = process.platform === "win32" ? ["alt+v", "ctrl+v"] : ["ctrl+v", "alt+v"]

/** Keys that do the same in every mode. An action's first key is the one the shortcuts box shows. */
// h7-lint: mirrors ACTIONS: the TUI's default keys name the action ids.
const GLOBAL: Partial<Record<ActionId, string[]>> = {
  "actions.recent_chats": ["ctrl+r"],
  "actions.next_waiting_thread": ["ctrl+n"],
  "actions.paste_image": PASTE_IMAGE,
  "actions.scroll_up": ["pageup", "ctrl+up"],
  "actions.scroll_down": ["pagedown", "ctrl+down"],
  "actions.scroll_bottom": ["ctrl+end"],
  "actions.tool_detail": ["ctrl+o"],
  "actions.expand_tools": ["alt+o"],
  "actions.quit": ["ctrl+d"],
}

/**
 * The TUI's default keys per mode, in help order. Plain characters (`/`, `@`,
 * `?`, `y`) are actions only where the mode says so; see `actionFor`.
 * ctrl+enter steers in both modes: it is never a card's answer.
 */
// h7-lint: mirrors ACTIONS: the TUI's default keys name the action ids.
export const DEFAULT_KEYS: Record<KeyMode, Partial<Record<ActionId, string[]>>> = {
  composer: {
    "actions.send": ["enter"],
    "actions.steer": ["ctrl+enter"],
    "actions.newline": ["shift+enter", "alt+enter", "ctrl+j"],
    "actions.history_prev": ["up"],
    "actions.history_next": ["down"],
    "actions.stop": ["esc"],
    "actions.commands": ["/"],
    "actions.attach_file": ["@"],
    "actions.shortcuts": ["?"],
    // The catalog's pickers and the settings form open over the composer, never over a card.
    "actions.pick_model": ["alt+m"],
    "actions.pick_effort": ["alt+e"],
    "actions.pick_mode": ["alt+p"],
    "actions.open_settings": ["alt+s"],
    "actions.open_panels": ["alt+l"],
    ...GLOBAL,
  },
  card: {
    "actions.approve": ["y"],
    "actions.approve_edit": ["e"],
    "actions.deny": ["n", "esc"],
    "actions.steer": ["ctrl+enter"],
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

/** Every capability: a link that gives no capability info gates nothing. */
const EVERY: CapabilitySet = { has: () => true }

/** The capability ids the schema can give (`<service>.v<major>`). */
const SCHEMA_CAPS: ReadonlySet<string> = new Set(CAPABILITIES)

/**
 * The capabilities H7's actions are gated on, from the list in the server's
 * hello reply. A server that lists none of the schema's capabilities (the 0.5
 * server, whose hello predates them) gives no capability info: every bound
 * action shows, as every one of them also runs there. Any listed schema
 * capability means the list is the 0.6 one, and only what it lists shows.
 * Plan 12 passes `Peer.offered` here once the TUI talks to the 0.6 server.
 */
export function linkCaps(listed: readonly string[]): CapabilitySet {
  return listed.some((cap) => SCHEMA_CAPS.has(cap)) ? Capabilities.from(listed) : EVERY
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
 * Keys with ctrl or alt that the TUI handles and the registry has no action
 * id for yet (asked of the schema track): ctrl+c copies, stops or quits;
 * ctrl+home scrolls to the top; ctrl+w closes a split. Also without an id,
 * and not listed here because the server's reserved lists do not hold them:
 * esc on an idle empty input (transcript mode), j and k in transcript mode,
 * digits 1-9 and enter on an approval card, alt+1-9 and up/down on the home
 * screen's recent chats, drag and shift+drag selection, the mouse wheel.
 */
export const UNBOUND_KEYS = ["ctrl+c", "ctrl+home", "ctrl+w"]

/** Keys the cards, the lists and the composer move and edit with. Each list or card reads them itself. */
export const LIST_KEYS = ["enter", "esc", "tab", "shift+tab", "up", "down", "left", "right", "home", "end", "pageup", "pagedown", "backspace", "delete"]
