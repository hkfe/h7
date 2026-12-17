// The multi-line input at the bottom.

import { width } from "../view/text"

/** A paste of more lines than this shows as one `[Pasted N lines]`. */
const PASTE_LINES = 10
/** A paste of more characters than this shows as one placeholder too. */
const PASTE_CHARS = 1000

const normalize = (text: string) => text.replace(/\r\n/g, "\n").replace(/\r/g, "\n")
const lineCount = (text: string) => (text.length === 0 ? 0 : text.replace(/\n$/, "").split("\n").length)

export class Composer {
  private _text = ""
  /** Offset of the cursor in `text` (UTF-16 units, on a code point boundary). */
  private cursor = 0
  /** Messages sent, oldest first, for Up/Down recall. */
  private sent: string[] = []
  /** Position in `sent` while recalling. */
  private recall: number | undefined
  /** Large pastes: the placeholder in `text` and what it stands for. */
  private pastes: { label: string; text: string }[] = []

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

  set(text: string) {
    this._text = text
    this.cursor = text.length
    this.recall = undefined
    this.pastes = []
  }

  clear() {
    this.set("")
  }

  /** Takes the text out (to send it), with pastes put back, and remembers it for recall. */
  take(): string {
    let text = this._text
    for (const { label, text: pasted } of this.pastes) text = text.replace(label, () => pasted)
    this._text = ""
    this.cursor = 0
    this.recall = undefined
    this.pastes = []
    if (text.trim().length > 0) this.sent.push(text)
    return text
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
    this.insert(label)
    this.pastes.push({ label, text })
  }

  insert(raw: string) {
    const text = normalize(raw)
    this.recall = undefined
    this._text = this._text.slice(0, this.cursor) + text + this._text.slice(this.cursor)
    this.cursor += text.length
  }

  backspace() {
    this.recall = undefined
    const before = this._text.slice(0, this.cursor)
    const i = this.pastes.findIndex((p) => before.endsWith(p.label))
    if (i !== -1) {
      const { label } = this.pastes.splice(i, 1)[0]!
      this.removeRange(this.cursor - label.length, this.cursor)
      this.cursor -= label.length
      return
    }
    const prev = this.prevBoundary()
    if (prev !== undefined) {
      this.removeRange(prev, this.cursor)
      this.cursor = prev
    }
  }

  delete() {
    this.recall = undefined
    const after = this._text.slice(this.cursor)
    const i = this.pastes.findIndex((p) => after.startsWith(p.label))
    if (i !== -1) {
      const { label } = this.pastes.splice(i, 1)[0]!
      return this.removeRange(this.cursor, this.cursor + label.length)
    }
    const next = this.nextBoundary()
    if (next !== undefined) this.removeRange(this.cursor, next)
  }

  left() {
    this.cursor = this.prevBoundary() ?? this.cursor
  }

  right() {
    this.cursor = this.nextBoundary() ?? this.cursor
  }

  home() {
    this.cursor = this.lineStart()
  }

  end() {
    const nl = this._text.indexOf("\n", this.cursor)
    this.cursor = nl === -1 ? this._text.length : nl
  }

  /** Up: the line above, or the previous sent message on the first line. */
  up() {
    const start = this.lineStart()
    if (start === 0) return this.recallStep(-1)
    const column = [...this._text.slice(start, this.cursor)].length
    const above = start < 2 ? 0 : this._text.lastIndexOf("\n", start - 2) + 1
    this.cursor = columnOffset(this._text, above, column)
  }

  /** Down: the line below, or the next sent message on the last line. */
  down() {
    const nl = this._text.indexOf("\n", this.cursor)
    if (nl === -1) return this.recallStep(1)
    const column = [...this._text.slice(this.lineStart(), this.cursor)].length
    this.cursor = columnOffset(this._text, nl + 1, column)
  }

  private recallStep(step: number) {
    if (this.sent.length === 0 || (this.recall === undefined && (step > 0 || this._text.length > 0))) return
    const last = this.sent.length - 1
    let next: number | undefined
    if (this.recall === undefined) next = last
    else if (step < 0) next = Math.max(0, this.recall - 1)
    else next = this.recall < last ? this.recall + 1 : undefined
    this.recall = next
    this._text = next === undefined ? "" : this.sent[next]!
    this.cursor = this._text.length
  }

  /** The text wrapped to `columns`, and the cursor's [row, column]. */
  layout(columns: number): { rows: string[]; cursor: [number, number] } {
    columns = Math.max(1, columns)
    const rows = [""]
    let used = 0
    let cursor: [number, number] = [0, 0]
    let offset = 0
    const chars = [...this._text]
    for (let i = 0; i <= chars.length; i++) {
      if (offset === this.cursor) {
        if (used >= columns) {
          rows.push("")
          used = 0
        }
        cursor = [rows.length - 1, used]
      }
      if (i === chars.length) break
      const c = chars[i]!
      offset += c.length
      if (c === "\n") {
        rows.push("")
        used = 0
        continue
      }
      const w = width(c)
      if (used + w > columns) {
        rows.push("")
        used = 0
      }
      rows[rows.length - 1] += c
      used += w
    }
    return { rows, cursor }
  }

  private removeRange(from: number, to: number) {
    this._text = this._text.slice(0, from) + this._text.slice(to)
  }

  private lineStart(): number {
    return this.cursor === 0 ? 0 : this._text.lastIndexOf("\n", this.cursor - 1) + 1
  }

  private prevBoundary(): number | undefined {
    if (this.cursor === 0) return undefined
    const code = this._text.charCodeAt(this.cursor - 1)
    const low = code >= 0xdc00 && code <= 0xdfff
    return this.cursor - (low && this.cursor >= 2 ? 2 : 1)
  }

  private nextBoundary(): number | undefined {
    if (this.cursor >= this._text.length) return undefined
    const cp = this._text.codePointAt(this.cursor)!
    return this.cursor + (cp > 0xffff ? 2 : 1)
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
