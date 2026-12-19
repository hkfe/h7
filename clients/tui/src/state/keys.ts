// Keys: how scripts name them, which ones H7 keeps for itself, and what
// `/help` lists.

import type { Key } from "../input/key"
import type { Command } from "../protocol"
import { type Line, span } from "../view/text"
import { GROUPS, origin, toClaude } from "./menu"

/** The keys `/help` lists. */
const HELP: [string, string][] = [
  ["enter", "send"],
  ["shift+enter, ctrl+j", "new line"],
  ["up, down", "recall sent messages"],
  ["esc", "stop the turn"],
  ["ctrl+c", "copy the selection, stop the turn, clear the input, or quit (twice)"],
  ["ctrl+r", "open another chat"],
  ["/", "commands"],
  ["pgup, pgdn, ctrl+up, ctrl+down, wheel", "scroll the chat (ctrl+end: back to the bottom)"],
  ["ctrl+o, click", "unfold tools and thoughts"],
  ["drag", "select chat text and copy it (shift+drag: the terminal's own selection)"],
  ["up, down (empty chat)", "pick a recent chat; enter opens it"],
  ["? (empty input)", "show the shortcuts"],
  ["1, 2, 3 or y, e, n", "answer an approval: yes, edit the input first, no"],
]

/** Keys H7 itself uses, which scripts cannot take. */
const CORE_KEYS = new Set(["ctrl+c", "ctrl+d", "ctrl+r", "ctrl+j", "ctrl+o", "ctrl+v", "alt+v", "ctrl+up", "ctrl+down", "ctrl+home", "ctrl+end"])

/**
 * Keys the cards, the lists and the composer answer to, and any plain
 * character: a script's binding for one would take it from them, so it
 * never fires.
 */
const TUI_KEYS = new Set([
  "enter", "shift+enter", "alt+enter", "esc", "tab", "shift+tab", "up", "down", "left", "right",
  "home", "end", "pageup", "pagedown", "backspace", "delete",
])

/** True for a key H7 uses itself, which goes to no script's binding. */
export const keyReserved = (name: string) => CORE_KEYS.has(name) || TUI_KEYS.has(name) || [...name].length === 1

/** A key as scripts name it: `ctrl+b`, `shift+tab`, `esc`, `up`, `s`. */
export function keyName(key: Key): string {
  const mods = `${key.ctrl ? "ctrl+" : ""}${key.alt ? "alt+" : ""}`
  if (key.name === "char") return `${mods}${key.char ?? ""}`
  const name = key.name === "escape" ? "esc" : key.name
  return `${mods}${key.shift ? "shift+" : ""}${name}`
}

/** `/help`'s lines: the keys, then `commands` grouped by where they come from. */
export function helpLines(commands: Command[]): Line[] {
  const lines: Line[] = [[span("Keys", { fg: "accent", bold: true })]]
  const keyWidth = Math.max(...HELP.map(([k]) => k.length))
  for (const [keys, what] of HELP) lines.push([span("  "), span(keys.padEnd(keyWidth + 2)), span(what, { dim: true })])
  for (const group of GROUPS) {
    const entries = commands.filter((c) => c.source === group)
    if (entries.length === 0) continue
    lines.push([], [span(group, group === "h7" ? { fg: "accent", bold: true } : { bold: true })])
    const pad = Math.max(...entries.map((e) => e.name.length + 1))
    for (const entry of entries) {
      let note = entry.description
      if (entry.detail && origin(entry) !== entry.source) note = `${note} (${entry.detail})`
      if (toClaude(entry, commands)) note = `${note} (pick it in the / menu to run it)`.trimStart()
      else if (!entry.runs) note = `${note} (shadowed)`.trimStart()
      lines.push([span("  "), span(`${`/${entry.name}`.padEnd(pad)}  `), span(note, { dim: true })])
    }
  }
  return lines
}
