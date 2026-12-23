// Keys: how scripts name them. Which ones H7 keeps for itself, and what
// `/help` lists, are the key map's (`input/keymap`).

import type { Key } from "../input/key"

/** A key as scripts name it: `ctrl+b`, `shift+tab`, `esc`, `up`, `s`. */
export function keyName(key: Key): string {
  const mods = `${key.ctrl ? "ctrl+" : ""}${key.alt ? "alt+" : ""}`
  // ctrl+space, the default leader: a space with a modifier has a name.
  if (key.name === "char") return `${mods}${key.char === " " && mods ? "space" : (key.char ?? "")}`
  const name = key.name === "escape" ? "esc" : key.name
  return `${mods}${key.shift ? "shift+" : ""}${name}`
}
