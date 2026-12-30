// The keys plugins bind (contract spec 5.7): which of them work here, and what
// a press does. The app's own keys and those a text box or a list answers to
// are never a plugin's, and of two plugins the first the server lists has a
// key. The rules are the TUI's (clients/tui/src/input/keymap.ts).

import { type Action, ActionMode, keymap } from "@h7/client"

import { label } from "../view/plugin_ui"
import type { PluginUi } from "./plugin_ui"
import type { Tells } from "./tells"

/** How long the next key of a chord is waited for: as long as the window says which there are. */
export const CHORD_MS = 4000

/** The most keys of a chord the window names. */
const MAX_NEXT = 8

/** Keys the server lets no plugin have (server/plugins/host/src/manifest/keys.rs), and those that edit text here. */
const KEPT =
  "ctrl+c ctrl+d ctrl+r ctrl+n ctrl+j ctrl+o alt+o ctrl+v alt+v alt+m alt+e alt+p alt+s alt+l ctrl+w ctrl+up ctrl+down ctrl+home ctrl+end enter shift+enter alt+enter ctrl+enter esc tab shift+tab up down left right home end pageup pagedown backspace delete " +
  "space shift+space f5 ctrl+= ctrl+x ctrl+y ctrl+z ctrl+left ctrl+right ctrl+backspace ctrl+delete alt+left alt+right alt+up alt+down alt+backspace alt+delete alt+f4"

const ALIASES: Record<string, string> = { escape: "esc", return: "enter", pgup: "pageup", pgdn: "pagedown", plus: "+", minus: "-" }
const NAMED = /^(esc|enter|space|tab|up|down|left|right|home|end|pageup|pagedown|insert|backspace|delete|f\d{1,2})$/
const LETTER = /^\p{L}$/u

/** `raw` (`Ctrl+G`, `S`) as a press is named: ctrl, alt and shift in that order; none for a key this app has not (`<leader>g`). */
export function keyOf(raw: string): string | undefined {
  const at = raw.length < 2 ? -1 : raw.lastIndexOf("+", raw.length - 2)
  const last = raw.slice(at + 1)
  const held = at < 0 ? [] : raw.slice(0, at).toLowerCase().split("+")
  if (held.some((one) => !["ctrl", "alt", "shift"].includes(one))) return undefined
  const small = last.toLowerCase()
  const name = ALIASES[small] ?? small
  if ([...name].length !== 1 && !NAMED.test(name)) return undefined
  // A sign is what its shift types already.
  const shift = held.includes("shift") ? LETTER.test(name) || [...name].length > 1 : held.length === 0 && LETTER.test(last) && last !== small
  return `${held.includes("ctrl") ? "ctrl+" : ""}${held.includes("alt") ? "alt+" : ""}${shift ? "shift+" : ""}${name}`
}

/** `raw`, a key or a chord, the same way. */
function chordOf(raw: string): string | undefined {
  const keys = raw.trim().split(/\s+/).map(keyOf)
  return keys.every((key) => key !== undefined) ? keys.join(" ") : undefined
}

/** One line of the list of keys. */
export interface PluginKeyRow {
  keys: readonly string[]
  what: string
  plugin: string
}

export class PluginKeys {
  private readonly own: ReadonlySet<string>
  /** What the rest was read from. */
  private from: readonly Action[] = []
  private bound: ReadonlyMap<string, Action> = new Map()
  /** The keys of a chord pressed so far. */
  private pending: string | undefined
  private timer: ReturnType<typeof setTimeout> | undefined

  /** `own`: the app's keys, as its list has them. */
  constructor(
    private readonly plugins: Pick<PluginUi, "actions" | "press">,
    private readonly tells: Pick<Tells, "tell" | "clear">,
    own: Iterable<string>,
  ) {
    this.own = new Set([...own, ...KEPT.split(" ")].flatMap((key) => keyOf(key) ?? []))
  }

  /** The keys that work, by action. */
  rows(): PluginKeyRow[] {
    const rows = new Map<Action, string[]>()
    for (const [key, action] of this.read()) rows.set(action, [...(rows.get(action) ?? []), key])
    return [...rows].map(([action, keys]) => ({ keys, what: whatOf(action), plugin: label(action.source.slice("plugin:".length)) }))
  }

  /** Whether a chord waits for its next key. */
  get waits(): boolean {
    return this.pending !== undefined
  }

  /** `key` was pressed; `box`: the message is what the keys write in. True when it is a plugin's, or ends a chord. */
  press(key: string, box: boolean): boolean {
    const before = this.pending
    this.stop()
    const bound = this.read()
    const chord = before === undefined ? key : `${before} ${key}`
    const works = (action: Action) => action.mode !== ActionMode.COMPOSER || box
    const action = bound.get(chord)
    if (action && works(action)) {
      void this.run(action)
      return true
    }
    const next = [...bound].filter(([one, its]) => one.startsWith(`${chord} `) && works(its))
    if (next.length > 0) {
      this.pending = chord
      this.timer = setTimeout(() => this.stop(), CHORD_MS)
      const names = next.slice(0, MAX_NEXT).map(([one, its]) => `${one.slice(chord.length + 1)} ${whatOf(its)}`)
      this.tells.tell(`${chord}, then: ${names.join(", ")}${next.length > MAX_NEXT ? ", ..." : ""}`)
      return true
    }
    // What the user meant as the rest of a chord is no text.
    return before !== undefined
  }

  /** The chord begun is over. */
  stop() {
    clearTimeout(this.timer)
    if (this.pending === undefined) return
    this.pending = undefined
    this.tells.clear()
  }

  private async run(action: Action) {
    try {
      await this.plugins.press(action)
    } catch (error) {
      this.tells.tell(label(error instanceof Error ? error.message : String(error)), "error")
    }
  }

  private read(): ReadonlyMap<string, Action> {
    const actions = this.plugins.actions()
    if (actions === this.from) return this.bound
    this.from = actions
    const ours = actions.flatMap((action) => {
      // Where a chat's rows or a plugin's own panel have the keys, the app has no keys for plugins yet.
      if (action.mode === ActionMode.TRANSCRIPT || action.mode === ActionMode.SURFACE) return []
      const keys = action.keys.flatMap((raw) => chordOf(raw) ?? []).filter((chord) => !this.taken(chord.split(" ")[0]!))
      return [{ action, bind: { ...action, keys } }]
    })
    const byId = new Map(ours.map(({ action }) => [action.id, action]))
    this.bound = new Map(keymap(ours.map(({ bind }) => bind)).actions.flatMap(({ action, keys }) => keys.map((key) => [key, byId.get(action.id)!] as const)))
    return this.bound
  }

  private taken(first: string): boolean {
    return [...first.replace(/^shift\+/, "")].length === 1 || this.own.has(first)
  }
}

const whatOf = (action: Action) => label(action.doc || action.label || action.id)
