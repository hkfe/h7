// OpenTUI's key events as the app's keys.

import type { KeyEvent } from "@opentui/core"

import { type Key, type KeyName, char } from "./key"

const NAMES: Record<string, KeyName> = {
  return: "enter",
  enter: "enter",
  escape: "escape",
  backspace: "backspace",
  delete: "delete",
  tab: "tab",
  left: "left",
  right: "right",
  up: "up",
  down: "down",
  home: "home",
  end: "end",
  pageup: "pageup",
  pagedown: "pagedown",
}

export function fromTerminal(event: KeyEvent): Key {
  const mods = { ctrl: event.ctrl, shift: event.shift, alt: event.meta }
  if (event.name === "linefeed") return char("\n")
  const name = NAMES[event.name]
  if (name) return { name, ...mods }
  if (/^f([1-9]|1[0-2])$/.test(event.name)) return { name: event.name as KeyName, ...mods }
  if (event.name === "space") return char(" ", mods)
  if (!event.ctrl && !event.meta && [...event.sequence].length === 1 && !/\p{Cc}/u.test(event.sequence)) {
    return char(event.sequence, mods)
  }
  if ([...event.name].length === 1) return char(event.name, mods)
  return { name: "other", ...mods }
}
