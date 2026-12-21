// Pastes that arrive as keys. Where the terminal does not send a
// bracketed paste (Windows consoles), pasted text comes as a fast run of
// key presses, and its newlines as Enter: they must not send the message
// line by line. Characters are held for a few milliseconds; a run that
// comes faster than anyone types becomes one paste, Enter in it included.
// The console hands a long paste over in chunks, so once a run is a
// paste, it goes on until no key came for a little longer.
// Held keys and pastes say when they came (`at`), so a guard judges them
// by that, not by when they were handed on.

import { type Key, char } from "./key"

/** Keys closer together than this may be a paste, not typing. */
export const GAP_MS = 12
/** Once a run is a paste, keys this close still belong to it. */
export const WINDOW_MS = 80
/** Characters in a fast run that make it a paste. */
const RUN = 3

/**
 * A key or paste held back here says when it (its first key) came: `at`.
 * `rest`: the rest of a paste the window moved to another thread during (see `cut`).
 */
export type Input = { key: Key; at?: number } | { paste: string; at?: number; rest?: true }

export class Burst {
  private held = ""
  private first: Key | undefined
  /** When the first held key came. */
  private firstAt: number | undefined
  private last: number | undefined
  private paste = false
  /** The held keys came right after a paste was handed on: they may be its next chunk. */
  private next = false
  /**
   * When `tick` last handed on a paste. The next chunk of a long console
   * paste can come after that (the timer runs first when the loop was
   * busy): an Enter that starts it is the paste going on, not a send.
   */
  private pastedAt: number | undefined
  /** When the first key of the paste `tick` last handed on came. */
  private pastedFrom: number | undefined
  /**
   * When a paste was cut short by a thread switch, or a chunk of its rest
   * that came at paste speed was last handed on: keys this close are more
   * of its rest (see `cut`).
   */
  private restAt: number | undefined
  /** The held characters are a paste's rest. */
  private rest = false
  /**
   * When the last key of a run that began at a cut came, each key within
   * `WINDOW_MS` of the one before: an Enter or Tab in it may be the rest of
   * the paste cut short, come one key at a time (see `cut`).
   */
  private chainAt: number | undefined
  /** Keys in a row held so far, each within `GAP_MS` of the one before. */
  private streak = 0
  /** `RUN` of the held keys came in a row at paste speed. */
  private fast = false

  /** Takes a key pressed at `now` (ms); returns what to hand on now. */
  key(key: Key, now: number): Input[] {
    // Held keys already due: handed on as the timer would have, had it run
    // on time before this key, so a paste or its rest goes on just the same.
    const due = this.deadline()
    const late = due !== undefined && now > due ? this.tick(due) : []
    const since = this.last === undefined ? undefined : now - this.last
    const close = since !== undefined && since <= GAP_MS
    // A paste's rest goes on past a pause only once it came at paste speed:
    // keys typed one by one after a switch are not more of it.
    const pasting = this.paste && (!this.rest || this.fast)
    const joins = this.held.length > 0 && (close || (pasting && since !== undefined && since <= WINDOW_MS))
    const goesOn = this.held.length === 0 && this.pastedAt !== undefined && now - this.pastedAt <= WINDOW_MS
    const chained = this.chainAt !== undefined && now - this.chainAt <= WINDOW_MS
    this.chainAt = chained ? now : undefined
    const restKey = this.held.length === 0 && this.restAt !== undefined && now - this.restAt <= WINDOW_MS
    const plain = !key.ctrl && !key.alt
    const bare = plain && !key.shift
    // Characters typed one by one after a switch are typing, but an Enter
    // or Tab at the end of an unbroken run is not sent: it may end the
    // paste, and would send the next thread's input.
    const rest = restKey || (chained && this.held.length === 0 && bare && (key.name === "enter" || key.name === "tab"))
    let c: string
    if (key.name === "char" && plain && key.char) c = key.char
    else if (key.name === "enter" && bare && (joins || goesOn || rest)) c = "\r"
    else if (key.name === "tab" && bare && (joins || rest)) c = "\t"
    else {
      // Another key (an arrow, Ctrl+something) is the user: no paste goes on past it.
      this.restAt = undefined
      this.pastedAt = this.pastedFrom = undefined
      this.chainAt = undefined
      return [...late, ...this.flush(), { key }]
    }
    const out = [...late, ...(joins ? [] : this.flush())]
    if (this.held.length === 0) {
      this.first = key
      this.firstAt = now
      this.next = goesOn
      // The rest of a paste cut short is a paste, however few its keys.
      this.rest = rest
      this.paste = rest
    }
    this.streak = joins && close ? this.streak + 1 : 1
    // A paste's rest is a paste already: two keys at paste speed show more of it may come.
    if (this.streak >= (this.rest ? 2 : RUN)) this.fast = true
    this.held += c
    this.last = now
    // Before it is a paste, at most RUN characters are held, so counting them stays cheap.
    // A paste's next chunk comes as fast as the paste: a second key close to the first will do.
    if (!this.paste && ([...this.held].length >= RUN || c === "\r" || c === "\t" || (this.next && joins))) this.paste = true
    return out
  }

  /** When held characters are due, if any. */
  deadline(): number | undefined {
    if (this.held.length === 0 || this.last === undefined) return undefined
    return this.last + (this.paste && (!this.rest || this.fast) ? WINDOW_MS : GAP_MS)
  }

  /** Hands on held characters once no more came for a moment. */
  tick(now: number): Input[] {
    const due = this.deadline()
    if (due === undefined || now < due) return []
    const one = [...this.held].length === 1
    const next = this.next
    const rest = this.rest
    const fast = this.fast
    const out = this.flush()
    const paste = out.find((input) => "paste" in input)
    // A single key does not keep a paste going longer: typing one key at a
    // time just after a paste goes on it only within the window of the
    // last longer chunk. The console's next chunk (an Enter) still can.
    // A paste's rest keeps it going only once it came at paste speed.
    if (paste && "paste" in paste && !one && (!rest || fast)) {
      this.pastedAt = now
      this.pastedFrom = paste.at
    } else if (!(paste && next)) this.pastedAt = this.pastedFrom = undefined
    // A long paste's rest comes in more chunks: they are its rest too. Only
    // a chunk that came at paste speed says more may come; keys typed one
    // by one do not keep the rest going: an Enter typed later sends.
    if (!rest) this.restAt = undefined
    else if (fast) this.restAt = now
    return out
  }

  /**
   * Hands on held characters now, as `flush`, as the window moves to
   * another thread at `now`. A paste still coming goes on: what comes of
   * it from now on is handed on as its `rest`, never as typed keys whose
   * Enter would send the next thread's input. So do characters held that
   * are not a paste yet (a run may be starting), and the rest of a paste
   * cut short before (a second switch during it). Characters held are
   * handed on as a paste: one or two keys of a paste starting must not
   * answer a card in front of the thread left (a `y` would approve).
   */
  cut(now: number): Input[] {
    const going =
      this.paste ||
      this.held.length > 0 ||
      this.resting(now) ||
      (this.pastedAt !== undefined && now - this.pastedAt <= WINDOW_MS)
    this.paste = this.held.length > 0
    const out = this.flush()
    this.restAt = going ? now : undefined
    this.chainAt = this.restAt
    return out
  }

  /** The rest of a paste cut short is held, or may still come (see `cut`). */
  resting(now: number): boolean {
    return this.rest || (this.held.length === 0 && this.restAt !== undefined && now - this.restAt <= WINDOW_MS)
  }

  /**
   * Keys are held, or a paste may still be coming, for the input shown:
   * what it holds is not all there is. A paste's rest is not (see `resting`).
   */
  busy(now: number): boolean {
    if (this.resting(now)) return false
    return this.held.length > 0 || (this.pastedAt !== undefined && now - this.pastedAt <= WINDOW_MS)
  }

  /**
   * Hands on held characters now: one or two typed keys stay keys; a
   * paste is a paste. A chunk that goes on a paste came with it: it keeps
   * the paste's start.
   */
  flush(): Input[] {
    const held = [...this.held]
    const first = this.first
    const next = this.next
    const paste = this.paste || next
    const rest = this.rest
    const at = next ? (this.pastedFrom ?? this.firstAt) : this.firstAt
    const firstAt = this.firstAt
    this.held = ""
    this.first = undefined
    this.firstAt = undefined
    this.paste = false
    this.next = false
    this.rest = false
    this.streak = 0
    this.fast = false
    if (held.length === 0) return []
    if (!paste && first && held.length <= 2) {
      return held.map((c, i) => {
        const keyAt = i === 0 ? firstAt : this.last
        return { key: i === 0 ? first : char(c), ...(keyAt === undefined ? {} : { at: keyAt }) }
      })
    }
    const stamp = at === undefined ? {} : { at }
    return [rest ? { paste: held.join(""), rest: true, ...stamp } : { paste: held.join(""), ...stamp }]
  }
}
