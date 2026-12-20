// Pastes that arrive as keys. Where the terminal does not send a
// bracketed paste (Windows consoles), pasted text comes as a fast run of
// key presses, and its newlines as Enter: they must not send the message
// line by line. Characters are held for a few milliseconds; a run that
// comes faster than anyone types becomes one paste, Enter in it included.
// The console hands a long paste over in chunks, so once a run is a
// paste, it goes on until no key came for a little longer.

import { type Key, char } from "./key"

/** Keys closer together than this may be a paste, not typing. */
export const GAP_MS = 12
/** Once a run is a paste, keys this close still belong to it. */
export const WINDOW_MS = 80
/** Characters in a fast run that make it a paste. */
const RUN = 3

/** A paste held back here says when its first key came (`at`). */
export type Input = { key: Key } | { paste: string; at?: number }

export class Burst {
  private held = ""
  private first: Key | undefined
  /** When the first held key came. */
  private firstAt: number | undefined
  private last: number | undefined
  private paste = false
  /**
   * When `tick` last handed on a paste. The next chunk of a long console
   * paste can come after that (the timer runs first when the loop was
   * busy): an Enter that starts it is the paste going on, not a send.
   */
  private pastedAt: number | undefined
  /** When the first key of the paste `tick` last handed on came. */
  private pastedFrom: number | undefined

  /** Takes a key pressed at `now` (ms); returns what to hand on now. */
  key(key: Key, now: number): Input[] {
    const since = this.last === undefined ? undefined : now - this.last
    const close = since !== undefined && since <= GAP_MS
    const joins = this.held.length > 0 && (close || (this.paste && since !== undefined && since <= WINDOW_MS))
    const goesOn = this.held.length === 0 && this.pastedAt !== undefined && now - this.pastedAt <= WINDOW_MS
    const plain = !key.ctrl && !key.alt
    const bare = plain && !key.shift
    let c: string
    if (key.name === "char" && plain && key.char) c = key.char
    else if (key.name === "enter" && bare && (joins || goesOn)) c = "\r"
    else if (key.name === "tab" && bare && joins) c = "\t"
    else return [...this.flush(), { key }]
    const out = joins ? [] : this.flush()
    if (this.held.length === 0) {
      this.first = key
      // A chunk that goes on a paste came with it: it keeps the paste's start.
      this.firstAt = goesOn ? (this.pastedFrom ?? now) : now
      if (goesOn) this.paste = true
    }
    this.held += c
    this.last = now
    // Before it is a paste, at most RUN characters are held, so counting them stays cheap.
    if (!this.paste && ([...this.held].length >= RUN || c === "\r" || c === "\t")) this.paste = true
    return out
  }

  /** When held characters are due, if any. */
  deadline(): number | undefined {
    if (this.held.length === 0 || this.last === undefined) return undefined
    return this.last + (this.paste ? WINDOW_MS : GAP_MS)
  }

  /** Hands on held characters once no more came for a moment. */
  tick(now: number): Input[] {
    const due = this.deadline()
    if (due === undefined || now < due) return []
    const out = this.flush()
    const paste = out.find((input) => "paste" in input)
    if (paste && "paste" in paste) {
      this.pastedAt = now
      this.pastedFrom = paste.at
    }
    return out
  }

  /** Hands on held characters now: one or two typed keys stay keys; a paste is a paste. */
  flush(): Input[] {
    const held = [...this.held]
    const first = this.first
    const paste = this.paste
    const at = this.firstAt
    this.held = ""
    this.first = undefined
    this.firstAt = undefined
    this.paste = false
    if (held.length === 0) return []
    if (!paste && first && held.length <= 2) {
      return held.map((c, i) => ({ key: i === 0 ? first : char(c) }))
    }
    return [{ paste: held.join(""), ...(at === undefined ? {} : { at }) }]
  }
}
