// The key map as the TUI reads it (spec §6.7). The TUI's own keys are its
// defaults in `actions.ts`, each bound to a shared action id; their wording
// comes from the server's action registry. Plugin bindings still come from the
// 0.5 server (each an action id and a key or a chord, `ctrl+space t`, keys
// split by a space) until the TUI reads them from the `@h7/client` replica.
// Here: matching a chord key by key, which-key, and the help rows. The keys
// H7 keeps are the schema's one `[reserved]` list, from `@h7/client`.

import { actionInfo, type CapabilitySet, keyReserved as reserved } from "@h7/client"

import type { KeyBinding } from "../model"
import { boundActions } from "./actions"

/** How long after a leader or a chord prefix which-key shows the next keys. */
export const WHICH_KEY_MS = 400

/** True for a key H7 keeps outside a plugin's own surface, which starts no binding: the generated `[reserved]` list and any plain character. */
export const keyReserved = (name: string) => reserved(name)

/** H7's own keys for `/help`, for the actions the server listed: the keys, then the server's help. */
export const h7Help = (caps: CapabilitySet): [string, string][] =>
  boundActions(caps).map(([action, keys]) => [keys.join(", "), actionInfo(action).help])

/** H7's own keys for the `?` box, for the actions the server listed: the first key and the server's label. */
export const h7Shortcuts = (caps: CapabilitySet): [string, string][] =>
  boundActions(caps).map(([action, keys]) => [keys[0] ?? "", actionInfo(action).label])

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
