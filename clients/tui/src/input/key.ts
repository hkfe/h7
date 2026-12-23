// Keys as the app sees them, whatever the terminal sent.

export type KeyName =
  | "char"
  | "enter"
  | "escape"
  | "backspace"
  | "delete"
  | "tab"
  | "left"
  | "right"
  | "up"
  | "down"
  | "home"
  | "end"
  | "pageup"
  | "pagedown"
  /** `f1` to `f12`. */
  | `f${number}`
  | "other"

export interface Key {
  name: KeyName
  /** The character, for `char`. */
  char?: string
  ctrl?: boolean
  shift?: boolean
  alt?: boolean
}

export const key = (name: KeyName, mods: Omit<Key, "name" | "char"> = {}): Key => ({ name, ...mods })
export const char = (c: string, mods: Omit<Key, "name" | "char"> = {}): Key => ({ name: "char", char: c, ...mods })
export const ctrl = (c: string): Key => char(c, { ctrl: true })
