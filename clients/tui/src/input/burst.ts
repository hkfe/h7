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

export type Input = { key: Key } | { paste: string }

export class Burst {
  private held = ""
  private first: Key | undefined
  private last: number | undefined
  private paste = false
  /**
   * When `tick` last handed on a paste. The next chunk of a long console
   * paste can come after that (the timer runs first when the loop was
   * busy): an Enter that starts it is the paste going on, not a send.
   */
  private pastedAt: number | undefined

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
    if (this.held.length === 0) this.first = key
    this.held += c
    this.last = now
    // Before it is a paste, at most RUN characters are held, so counting them stays cheap.
    // A run that starts right after a paste was handed on or dropped is that paste going on.
    if (!this.paste && (goesOn || [...this.held].length >= RUN || c === "\r" || c === "\t")) this.paste = true
    return out
  }

  /** When the last held character came, if any is held. */
  heldAt(): number | undefined {
    return this.held.length === 0 ? undefined : this.last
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
    if (out.some((input) => "paste" in input)) this.pastedAt = now
    return out
  }

  /**
   * Throws held characters away at `now` (they would land nowhere). They
   * may be a console paste's first chunk: an Enter that starts the next
   * one still goes on with it, rather than sending.
   */
  drop(now: number) {
    if (this.held.length > 0) this.pastedAt = now
    this.flush()
  }

  /** Hands on held characters now: one or two typed keys stay keys; a paste is a paste. */
  flush(): Input[] {
    const held = [...this.held]
    const first = this.first
    const paste = this.paste
    this.held = ""
    this.first = undefined
    this.paste = false
    if (held.length === 0) return []
    if (!paste && first && held.length <= 2) {
      return held.map((c, i) => ({ key: i === 0 ? first : char(c) }))
    }
    return [{ paste: held.join("") }]
  }
}
