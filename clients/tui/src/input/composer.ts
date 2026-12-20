// The multi-line input at the bottom. A large paste and an image are
// chips: one placeholder (`[Pasted 12 lines]`, `[Image #1]`) that the
// cursor never stops inside, and that Backspace and Delete remove whole,
// kept when a sent message is recalled with Up.

import { width } from "../view/text"
import type { Image } from "./attach"

/** A placeholder in the text and what it stands for: pasted text or an image. */
type Chip = { label: string; text?: string; image?: Image }

/**
 * A message kept for recall; `picked`: the `/` menu pick it was sent with;
 * `draft`: what it was taken or kept from; `kept`: a draft that was not
 * sent (see `keep`), never trimmed away; `was`: once its images are
 * dropped (and `draft` with them), which draft and line it came from, so
 * that the message is still known if its send fails (see `forget`).
 */
type Sent = { text: string; chips: Chip[]; picked?: string; draft?: Draft; kept?: boolean; was?: { self: object; line?: object } }

/** What the composer holds, to put back later: its text, cursor and chips. */
export interface Draft {
  text: string
  cursor: number
  pastes: Chip[]
}

/**
 * True if `a` and `b` hold the same message: the same text, pasted text
 * and images. An image is the same only if it is the same attachment: two
 * screenshots that both show as `[Image #1]` are two messages.
 */
export function sameDraft(a: Draft, b: Draft): boolean {
  if (a === b) return true
  if (a.text !== b.text) return false
  const present = (d: Draft) => d.pastes.filter((p) => d.text.includes(p.label))
  const [x, y] = [present(a), present(b)]
  return x.length === y.length && x.every((c, i) => c === y[i] || (!c.image && !y[i]!.image && c.label === y[i]!.label && c.text === y[i]!.text))
}

/** A draft's text with its pasted text put back (an image's `[Image #N]` stays). */
export function draftText(draft: Draft): string {
  return expand(draft.text, draft.pastes)
}

/**
 * `text` with each chip's pasted text in place of its placeholder, all in
 * one pass over `text`: a placeholder's label inside text pasted earlier
 * is that text, not the chip.
 */
function expand(text: string, chips: Chip[]): string {
  const pasted = new Map<string, string>()
  for (const chip of chips) if (chip.text !== undefined && !pasted.has(chip.label)) pasted.set(chip.label, chip.text)
  if (pasted.size === 0) return text
  const labels = [...pasted.keys()].sort((a, b) => b.length - a.length).map((l) => l.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
  return text.replace(new RegExp(labels.join("|"), "g"), (label) => {
    const full = pasted.get(label)
    if (full === undefined) return label
    // Only its first, as the chip stands at one place: a later copy is text.
    pasted.delete(label)
    return full
  })
}

/**
 * Each draft's line: drafts saved from one put back (see
 * `Composer.restore`) share it with that one, and are the same message if
 * `sameDraft`. A token, not the draft before: a draft parked and put back
 * many times must not hold on to each earlier one, and the images removed
 * from them.
 */
const lines = new WeakMap<Draft, object>()

/** A token for each draft whose entry dropped it (see `Sent.was`). */
const selves = new WeakMap<Draft, object>()

/** `draft`'s line, a new one if it has none. */
function lineOf(draft: Draft): object {
  let line = lines.get(draft)
  if (!line) lines.set(draft, (line = {}))
  return line
}

/**
 * The message recalled when each draft was saved, and its `/` menu pick:
 * `restore` puts them back. `unedited`: it showed that message as it was.
 */
const recalls = new WeakMap<Draft, { entry?: Sent; pick?: string; unedited?: boolean }>()

/** A recalled message as a draft, to compare. */
const asDraft = (entry: Sent): Draft => ({ text: entry.text, cursor: 0, pastes: entry.chips })

/**
 * The kept draft (see `Composer.keep`) that `draft` was saved from while
 * recalled, if it is that message still.
 */
export function keptOf(draft: Draft): Draft | undefined {
  const entry = recalls.get(draft)?.entry
  return entry?.kept && sameDraft(asDraft(entry), draft) ? entry.draft : undefined
}

/** `draft` was saved while it showed a sent message recalled and not edited: it is history, not a draft. */
export function unedited(draft: Draft): boolean {
  return recalls.get(draft)?.unedited === true
}

/** Sent messages kept for recall, at most. */
const SENT_MAX = 100
/** The newest sent messages that keep their images for recall; older ones keep their text. */
const SENT_IMAGES = 5

/** A paste of more lines than this shows as one `[Pasted N lines]`. */
const PASTE_LINES = 10
/** A paste of more characters than this shows as one placeholder too. */
const PASTE_CHARS = 1000

/** Splits text into what the user sees as one character: an emoji with its modifiers, a letter with its accents. */
const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" })

/**
 * Line ends as `\n`; no control character but `\n` and a tab, so nothing
 * typed or pasted (ESC, BEL, backspace) reaches the terminal as a command.
 */
const normalize = (text: string) =>
  text
    .replace(/\r\n/g, "\n")
    .replace(/\r/g, "\n")
    .replace(/\p{Cc}/gu, (c) => (c === "\n" || c === "\t" ? c : ""))

/** Columns a tab takes: it is drawn as that many spaces. */
const TAB = 4
/** Columns `text` takes as drawn, a tab as `TAB` spaces. */
const columnsOf = (text: string) => width(text.replace(/\t/g, " ".repeat(TAB)))
const lineCount = (text: string) => (text.length === 0 ? 0 : text.replace(/\n$/, "").split("\n").length)

/** A character of a line, where it is, and whether a row may end after it. */
type Unit = { at: number; c: string; w: number; breaks: boolean }

/** A row as shown: from `start` to `end` in the text; `soft` when the line goes on in the next row. */
type Row = { start: number; end: number; text: string; width: number; soft: boolean; columns: number }

/** Units `from` to `to` as a row; a space hanging past the edge is not drawn. */
function row(units: Unit[], from: number, to: number, end: number, soft: boolean, columns: number): Row {
  let text = ""
  let used = 0
  for (const u of units.slice(from, to)) {
    if (used + u.w > columns) break
    text += u.c === "\t" ? " ".repeat(TAB) : u.c
    used += u.w
  }
  return { start: units[from]?.at ?? end, end, text, width: used, soft, columns }
}

export class Composer {
  private _text = ""
  /** Offset of the cursor in `text` (UTF-16 units, on a code point boundary). */
  private cursor = 0
  /** Messages sent, oldest first, for Up/Down recall, with their chips and `/` menu pick (see `recalledPick`). */
  private sent: Sent[] = []
  /** Position in `sent` while recalling. */
  private recall: number | undefined
  /** The message last recalled, while the input holds it, edited or not (see `recalledKept`). */
  private recalled: Sent | undefined
  /** Its `/` menu pick, kept while its command is (see `recalledPick`). */
  private recallPick: string | undefined
  /** Large pastes and images: the placeholder in `text` and what it stands for. */
  private pastes: Chip[] = []
  /** The line of the draft `restore` put back, while the input comes from it. */
  private origin: object | undefined
  /** The width the composer was last laid out at, for Up and Down. */
  private columns: number | undefined

  text(): string {
    return this._text
  }

  isEmpty(): boolean {
    return this._text.length === 0
  }

  /** The text is a sent message recalled with Up or Down, not yet edited. */
  recalling(): boolean {
    return this.recall !== undefined
  }

  /**
   * Replaces the text. The same text again (a `/` menu pick of the command
   * it holds) is still the draft it was: a failed send put back and sent
   * so again is one message in recall, and a kept draft recalled and sent
   * so is sent (see `recalledKept`).
   */
  set(text: string) {
    const same = text.length > 0 && text === this._text
    const entry = this.recall === undefined ? this.recalled : this.sent[this.recall]
    this._text = text
    this.cursor = text.length
    this.recall = undefined
    this.recalled = same ? entry : undefined
    this.recallPick = undefined
    this.pastes = []
    if (!same) this.origin = undefined
  }

  clear() {
    this.set("")
  }

  /** What it holds now, chips and all, for `restore`. */
  save(): Draft {
    const draft = { text: this._text, cursor: this.cursor, pastes: [...this.pastes] }
    if (this.origin) lines.set(draft, this.origin)
    const entry = this.recall === undefined ? this.recalled : this.sent[this.recall]
    const pick = this.recalledPick()
    if (entry || pick !== undefined) recalls.set(draft, { entry, pick, ...(this.recall !== undefined ? { unedited: true } : {}) })
    return draft
  }

  /**
   * What it holds, as a draft to keep for later: none when it is empty or
   * shows a sent message recalled and not edited (that one is kept already).
   */
  draft(): Draft | undefined {
    if (this.isEmpty() || this.recalling()) return undefined
    return this.save()
  }

  /**
   * Puts back what `save` took: the message it was recalled from too, if
   * still kept for recall, and its pick. `asWas`: a sent message it showed
   * unedited is shown so again, still history and not a draft.
   */
  restore(draft: Draft, asWas = false) {
    const was = recalls.get(draft)
    this._text = draft.text
    this.cursor = Math.min(draft.cursor, draft.text.length)
    this.recall = undefined
    this.recalled = was?.entry && this.sent.includes(was.entry) ? was.entry : undefined
    this.recallPick = was?.pick
    this.pastes = [...draft.pastes]
    this.origin = lineOf(draft)
    const at = asWas && was?.unedited && this.recalled ? this.sent.indexOf(this.recalled) : -1
    if (at >= 0) {
      // As Up showed it (see `recallStep`).
      this.recall = at
      this.origin = undefined
    }
  }

  /** Takes the text out (to send it), with pastes put back, and remembers it for recall. */
  take(): string {
    return this.takeMessage().text
  }

  /**
   * Takes the message out: its text with pastes put back (an image's
   * `[Image #N]` stays, for Claude to refer to), and its images in the
   * order they appear. It is remembered, chips and all, for recall, with
   * `picked`, the `/` menu pick it goes with; `draft`: what `save` took
   * of it, the one to `keep` if the message is not sent after all.
   */
  takeMessage(picked?: string, draft = this.save()): { text: string; images: Image[] } {
    const { text, images } = this.message()
    const present = this.pastes.filter((p) => this._text.includes(p.label))
    // A kept draft sent (recalled with Up): it is a sent message now, not
    // kept twice. Only that one: another the same is another thread's.
    const kept = this.recalledEntry()
    if (kept) this.sent = this.sent.filter((e) => e !== kept)
    // A failed send put back and sent again is one message.
    this.forget(draft, true)
    // Its entry keeps `draft`, on a line of its own: a draft put back from
    // it is that message, not the ones before it.
    lines.set(draft, {})
    recalls.delete(draft)
    if (text.trim().length > 0) this.remember({ text: this._text, chips: present, picked, draft })
    this._text = ""
    this.cursor = 0
    this.recall = undefined
    this.recalled = undefined
    this.recallPick = undefined
    this.pastes = []
    this.origin = undefined
    return { text, images }
  }

  /**
   * Keeps `draft`, a message not sent, for recall as the newest (once: the
   * entry `takeMessage` made of this very draft goes; another the same,
   * from another thread, stays as it is). Up in an empty input
   * brings it back, images too, however many are sent after it. A message
   * being recalled stays in the input, still recalled.
   */
  keep(draft: Draft, picked?: string) {
    if (draft.text.trim().length === 0) return
    const chips = draft.pastes.filter((p) => draft.text.includes(p.label))
    const recalled = this.recall === undefined ? undefined : this.sent[this.recall]
    this.forget(draft)
    this.remember({ text: draft.text, chips, picked, draft, kept: true })
    // The one last recalled was this draft's entry: it is the new one now.
    if (this.recalled && !this.sent.includes(this.recalled)) this.recalled = this.sent[this.sent.length - 1]
    if (!recalled) return
    const at = this.sent.indexOf(recalled)
    if (at >= 0) this.recall = at
    else {
      // The one recalled is this message: kept now, images and all.
      this.recall = this.sent.length - 1
      this.pastes = [...chips]
    }
  }

  /**
   * The kept draft `was` grew into `next` (the rest of a paste came for
   * it): its entry holds `next` now, where it was. False if none holds `was`.
   */
  grow(was: Draft, next: Draft): boolean {
    const entry = this.sent.find((e) => e.kept && e.draft === was)
    if (!entry) return false
    entry.text = next.text
    entry.chips = next.pastes.filter((p) => next.text.includes(p.label))
    entry.draft = next
    return true
  }

  /**
   * Drops the entries of `draft`, and of each draft of its line (see
   * `restore`) that is still the same message; `older`: those only.
   */
  private forget(draft: Draft, older = false) {
    const line = lines.get(draft)
    const same = (d: Draft) => (d === draft ? !older : line !== undefined && lines.get(d) === line && sameDraft(d, draft))
    // An entry whose images were dropped: the same draft, or one of its
    // line with the same text (its images are gone to compare).
    const was = (w: NonNullable<Sent["was"]>, text: string) =>
      w.self === selves.get(draft) ? !older : line !== undefined && w.line === line && text === draft.text
    this.sent = this.sent.filter((e) => (e.draft ? !same(e.draft) : !e.was || !was(e.was, e.text)))
  }

  /**
   * The `/` menu pick of the sent message recalled, if any: kept while it
   * is edited (arguments typed after the command), as long as it still
   * starts with the command picked.
   */
  recalledPick(): string | undefined {
    if (this.recall !== undefined) return this.sent[this.recall]?.picked
    return this.recallPick
  }

  /** The recalled message's pick no longer holds: the user moved the `/` menu's highlight. */
  dropPick() {
    this.recallPick = undefined
  }

  /** The draft kept (see `keep`) that the input holds, recalled with its text as it was, if any. */
  recalledKept(): Draft | undefined {
    return this.recalledEntry()?.draft
  }

  private recalledEntry(): Sent | undefined {
    const entry = this.recall === undefined ? this.recalled : this.sent[this.recall]
    // The same text with another image in place of its own is another message.
    return entry?.kept && sameDraft(asDraft(entry), { text: this._text, cursor: this.cursor, pastes: this.pastes }) ? entry : undefined
  }

  /** An edit: the text is no longer the recalled message's; its pick goes once its command does. */
  private edited() {
    this.recall = undefined
    if (this.recallPick !== undefined && this.command() !== this.recallPick) this.recallPick = undefined
  }

  /** The `/command` the message starts with, pasted text put back, if it does. */
  command(): string | undefined {
    return /^\/(\S+)/.exec(this.message().text)?.[1]
  }

  /**
   * Keeps a sent message for recall: the newest SENT_MAX, only the newest
   * SENT_IMAGES with their images. A draft `keep` kept is the only copy of
   * its message: it stays whole.
   */
  private remember(entry: Sent) {
    this.sent.push(entry)
    const sent = this.sent.filter((e) => !e.kept)
    if (sent.length > SENT_MAX) {
      const cut = new Set(sent.slice(0, sent.length - SENT_MAX))
      this.sent = this.sent.filter((e) => !cut.has(e))
    }
    for (const e of sent.slice(0, -SENT_IMAGES)) {
      if (!e.chips.some((c) => c.image)) continue
      e.chips = e.chips.filter((c) => !c.image)
      // Its draft would hold the images too: a token for it stays.
      if (e.draft) {
        let self = selves.get(e.draft)
        if (!self) selves.set(e.draft, (self = {}))
        e.was = { self, line: lines.get(e.draft) }
      }
      e.draft = undefined
    }
  }

  /** How many sent messages are kept for recall, and how many of them still hold images. */
  recallSize(): { messages: number; withImages: number } {
    return { messages: this.sent.length, withImages: this.sent.filter((e) => e.chips.some((c) => c.image)).length }
  }

  /** The message `takeMessage` would take, left in place. */
  message(): { text: string; images: Image[] } {
    const present = this.pastes.filter((p) => this._text.includes(p.label))
    const text = expand(this._text, present)
    const images = present
      .filter((p) => p.image)
      .sort((a, b) => this._text.indexOf(a.label) - this._text.indexOf(b.label))
      .map((p) => p.image!)
    return { text, images }
  }

  /** Inserts an image as `[Image #N]`, numbered after the message's others; returns that label. */
  attach(image: Image): string {
    let n = 1
    while (this._text.includes(`[Image #${n}]`) || this.pastes.some((p) => p.label === `[Image #${n}]`)) n++
    const label = `[Image #${n}]`
    this.pastes.push({ label, image })
    this.insert(label)
    return label
  }

  /** The images in the text now. */
  images(): Image[] {
    return this.pastes.filter((p) => p.image && this._text.includes(p.label)).map((p) => p.image!)
  }

  /** The text before the cursor. */
  beforeCursor(): string {
    return this._text.slice(0, this.cursor)
  }

  /** Replaces the `count` characters before the cursor with `text`. */
  replaceBefore(count: number, text: string) {
    const from = Math.max(0, this.cursor - count)
    this._text = this._text.slice(0, from) + text + this._text.slice(this.cursor)
    this.cursor = from + text.length
    this.edited()
  }

  /** Inserts pasted text; a large paste goes in as one placeholder, sent as the text it stands for. */
  paste(raw: string) {
    const text = normalize(raw)
    const lines = lineCount(text)
    const chars = [...text].length
    if (lines <= PASTE_LINES && chars <= PASTE_CHARS) return this.insert(text)
    const base = lines > 1 ? `Pasted ${lines} lines` : `Pasted ${chars} chars`
    let label = `[${base}]`
    for (let n = 2; this._text.includes(label) || this.pastes.some((p) => p.label === label); n++) {
      label = `[${base} #${n}]`
    }
    // The chip first: the edit sees the message with its pasted text.
    this.pastes.push({ label, text })
    this.insert(label)
  }

  /** Takes `raw` back out if it is the text right before the cursor (a paste whose rest came later). */
  unpaste(raw: string): boolean {
    const text = normalize(raw)
    if (!text || !this._text.slice(0, this.cursor).endsWith(text)) return false
    this._text = this._text.slice(0, this.cursor - text.length) + this._text.slice(this.cursor)
    this.cursor -= text.length
    this.edited()
    return true
  }

  insert(raw: string) {
    const text = normalize(raw)
    // Never into a chip: that would break its label, and lose what it stands for.
    this.settle()
    this._text = this._text.slice(0, this.cursor) + text + this._text.slice(this.cursor)
    this.cursor += text.length
    this.edited()
  }

  backspace() {
    this.eraseBack()
    this.edited()
  }

  private eraseBack() {
    // A chip the cursor ends, or is inside, goes whole.
    const chip = this.chipAt((a, b) => this.cursor > a && this.cursor <= b)
    if (chip) {
      this.pastes.splice(chip.index, 1)
      this.removeRange(chip.from, chip.to)
      this.cursor = chip.from
      return
    }
    const prev = this.prevBoundary()
    if (prev !== undefined) {
      this.removeRange(prev, this.cursor)
      this.cursor = prev
    }
  }

  delete() {
    this.eraseForward()
    this.edited()
  }

  private eraseForward() {
    // A chip the cursor starts, or is inside, goes whole.
    const chip = this.chipAt((a, b) => this.cursor >= a && this.cursor < b)
    if (chip) {
      this.pastes.splice(chip.index, 1)
      this.removeRange(chip.from, chip.to)
      this.cursor = chip.from
      return
    }
    const next = this.nextBoundary()
    if (next !== undefined) this.removeRange(this.cursor, next)
  }

  left() {
    this.cursor = this.prevBoundary() ?? this.cursor
    this.settle("start")
  }

  right() {
    this.cursor = this.nextBoundary() ?? this.cursor
    this.settle("end")
  }

  home() {
    this.cursor = this.lineStart()
    this.settle("start")
  }

  end() {
    const nl = this._text.indexOf("\n", this.cursor)
    this.cursor = nl === -1 ? this._text.length : nl
    this.settle("end")
  }

  /** Up: the row above (wrapped rows count once the composer was laid
   * out), or the previous sent message on the first row. */
  up() {
    if (this.columns !== undefined) {
      const rows = this.rows(this.columns)
      const [row, column] = this.place(rows)
      if (row === 0) return this.recallStep(-1)
      this.cursor = this.atColumn(rows[row - 1]!, column)
      return this.settle()
    }
    const start = this.lineStart()
    if (start === 0) return this.recallStep(-1)
    const column = [...this._text.slice(start, this.cursor)].length
    const above = start < 2 ? 0 : this._text.lastIndexOf("\n", start - 2) + 1
    this.cursor = columnOffset(this._text, above, column)
    this.settle()
  }

  /** Down: the row below, or the next sent message on the last row. */
  down() {
    if (this.columns !== undefined) {
      const rows = this.rows(this.columns)
      const [row, column] = this.place(rows)
      if (row === rows.length - 1) return this.recallStep(1)
      this.cursor = this.atColumn(rows[row + 1]!, column)
      return this.settle()
    }
    const nl = this._text.indexOf("\n", this.cursor)
    if (nl === -1) return this.recallStep(1)
    const column = [...this._text.slice(this.lineStart(), this.cursor)].length
    this.cursor = columnOffset(this._text, nl + 1, column)
    this.settle()
  }

  private recallStep(step: number) {
    if (this.sent.length === 0 || (this.recall === undefined && (step > 0 || this._text.length > 0))) return
    const last = this.sent.length - 1
    let next: number | undefined
    if (this.recall === undefined) next = last
    else if (step < 0) next = Math.max(0, this.recall - 1)
    else next = this.recall < last ? this.recall + 1 : undefined
    this.recall = next
    const entry = next === undefined ? undefined : this.sent[next]!
    this.recalled = entry
    this.recallPick = entry?.picked
    // A kept draft recalled: one saved from it is that draft, the same message
    // still, so keeping that one again drops this entry (see `forget`).
    this.origin = entry?.kept && entry.draft ? lineOf(entry.draft) : undefined
    this._text = entry?.text ?? ""
    this.pastes = entry ? [...entry.chips] : []
    this.cursor = this._text.length
  }

  /** The text wrapped to `columns` by word, and the cursor's [row, column].
   * A word breaks only when it is longer than a row; a paste's
   * placeholder never breaks at its spaces. */
  layout(columns: number): { rows: string[]; cursor: [number, number] } {
    columns = Math.max(1, columns)
    this.columns = columns
    const rows = this.rows(columns)
    const cursor = this.place(rows)
    const shown = rows.map((r) => r.text)
    // The cursor after a full last row starts the next one.
    if (cursor[0] >= shown.length) shown.push("")
    return { rows: shown, cursor }
  }

  /** The rows `columns` wide: where each starts and ends in `text`, and what shows. */
  private rows(columns: number): Row[] {
    const rows: Row[] = []
    const keep = this.unbreakable()
    let start = 0
    for (const line of this._text.split("\n")) {
      const units: Unit[] = []
      let offset = start
      for (const { segment: c } of graphemes.segment(line)) {
        units.push({ at: offset, c, w: columnsOf(c), breaks: c === " " && !keep(offset) })
        offset += c.length
      }
      const end = offset
      let from = 0
      while (true) {
        let used = 0
        let i = from
        let cut = -1
        for (; i < units.length; i++) {
          const u = units[i]!
          if (used + u.w > columns && i > from) {
            // A space may hang past the edge; the row ends after it.
            if (u.c === " " && !keep(u.at)) cut = i + 1
            break
          }
          used += u.w
          if (u.breaks) cut = i + 1
        }
        if (i >= units.length) {
          rows.push(row(units, from, units.length, end, false, columns))
          break
        }
        const next = cut > from ? cut : i
        rows.push(row(units, from, next, units[next]?.at ?? end, true, columns))
        from = next
      }
      start = end + 1
    }
    return rows
  }

  /** The cursor's [row, column] in `rows`. */
  private place(rows: Row[]): [number, number] {
    for (let r = 0; r < rows.length; r++) {
      const row = rows[r]!
      if (this.cursor < row.start || this.cursor > row.end) continue
      // At the end of a row that wrapped, or of one that is full: the next row.
      if (this.cursor === row.end && (row.soft || row.width >= row.columns)) {
        if (row.soft) continue
        return [r + 1, 0]
      }
      return [r, columnsOf(this._text.slice(row.start, this.cursor))]
    }
    return [rows.length - 1, rows[rows.length - 1]?.width ?? 0]
  }

  /** The offset `column` columns into `row`, or its last place. */
  private atColumn(row: Row, column: number): number {
    let offset = row.start
    let used = 0
    let last = 0
    for (const { segment: c } of graphemes.segment(this._text.slice(row.start, row.end))) {
      if (used + columnsOf(c) > column) return offset
      used += columnsOf(c)
      offset += c.length
      last = c.length
    }
    // The end of a wrapped row is the next row's start: stay on this one.
    return row.soft ? Math.max(row.start, offset - last) : offset
  }

  /** Where each chip's placeholder is in the text: from, to, and its index in `pastes`. */
  private chips(): { from: number; to: number; index: number }[] {
    const spans: { from: number; to: number; index: number }[] = []
    this.pastes.forEach(({ label }, index) => {
      const at = this._text.indexOf(label)
      if (at !== -1) spans.push({ from: at, to: at + label.length, index })
    })
    return spans
  }

  /** The chip whose span `[from, to)` passes `test`. */
  private chipAt(test: (from: number, to: number) => boolean) {
    return this.chips().find((c) => test(c.from, c.to))
  }

  /** A cursor inside a chip moves to its `start` or `end` (by default the nearer). */
  private settle(to?: "start" | "end") {
    const chip = this.chipAt((a, b) => this.cursor > a && this.cursor < b)
    if (!chip) return
    const side = to ?? (this.cursor - chip.from < chip.to - this.cursor ? "start" : "end")
    this.cursor = side === "start" ? chip.from : chip.to
  }

  /** True for an offset inside a paste's placeholder. */
  private unbreakable(): (offset: number) => boolean {
    const spans = this.chips()
    return (offset) => spans.some(({ from, to }) => offset >= from && offset < to)
  }

  private removeRange(from: number, to: number) {
    this._text = this._text.slice(0, from) + this._text.slice(to)
  }

  private lineStart(): number {
    return this.cursor === 0 ? 0 : this._text.lastIndexOf("\n", this.cursor - 1) + 1
  }

  /** Where the character before the cursor starts: a whole grapheme, never half an emoji. */
  private prevBoundary(): number | undefined {
    if (this.cursor === 0) return undefined
    const start = this.lineStart()
    if (start === this.cursor) return this.cursor - 1
    let prev = start
    for (const { index } of graphemes.segment(this._text.slice(start, this.cursor))) prev = start + index
    return prev
  }

  /** Where the character after the cursor ends. */
  private nextBoundary(): number | undefined {
    if (this.cursor >= this._text.length) return undefined
    if (this._text[this.cursor] === "\n") return this.cursor + 1
    const nl = this._text.indexOf("\n", this.cursor)
    const line = this._text.slice(this.cursor, nl === -1 ? this._text.length : nl)
    const first = graphemes.segment(line)[Symbol.iterator]().next().value
    return this.cursor + (first?.segment.length ?? 1)
  }
}

/** The offset `column` characters into the line starting at `start`, or the line's end. */
function columnOffset(text: string, start: number, column: number): number {
  const nl = text.indexOf("\n", start)
  const end = nl === -1 ? text.length : nl
  let offset = start
  let n = 0
  for (const c of text.slice(start, end)) {
    if (n === column) return offset
    offset += c.length
    n++
  }
  return end
}
