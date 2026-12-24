// An answer's Markdown as data, never as HTML: raw HTML stays text and an
// image is a link to it. `Markdown` takes an answer as it streams in and
// reads each finished line once, however long the answer is; only the line
// being written, and the paragraph it is in, are read again.
//
// Written here, not taken from a library: those read the whole text, or at
// best the whole last block (one long list), again for every new word.
//
// CommonMark and GitHub's tables and tasks, but as in the TUI a line end
// stays one, and `---` is a rule under a paragraph too, not a heading: that
// would turn text already read into a heading. Not read, and shown as
// written: `[label]: address` references and footnotes.

import { type Inline, inline } from "./inline"
import { straight } from "./unseen"

export type { Inline }

export type Align = "left" | "center" | "right"

export interface ListItem {
  /** A task's box: ticked or not; none for a plain item. */
  task?: boolean
  blocks: MdBlock[]
}

export type MdBlock =
  | { kind: "paragraph"; inline: Inline[] }
  | { kind: "heading"; level: 1 | 2 | 3 | 4 | 5 | 6; inline: Inline[] }
  /** `text` without its last newline. An open fence is one still being written. */
  | { kind: "code"; lang: string; text: string }
  | { kind: "list"; ordered: boolean; start: number; items: ListItem[] }
  | { kind: "quote"; blocks: MdBlock[] }
  /** Every row has as many cells as `head`. */
  | { kind: "table"; align: Align[]; head: Inline[][]; rows: Inline[][][] }
  | { kind: "rule" }

/** Quotes and lists in each other past this are text: drawing goes down one call a level. */
const MAX_DEPTH = 16
/** A longer paragraph is read in pieces of at most this, each once. */
const PIECE = 4096
/** A row of `|` fills up to the head's cells; past these a table ends, or a few KB would make millions. */
const MAX_COLUMNS = 100
const MAX_FILLED = 10_000

interface List {
  ordered: boolean
  start: number
  /** Its marker's last character: another one starts another list. */
  mark: string
  /** The finished items. */
  items: ListItem[]
}

/** Something open that holds blocks: the answer itself, a quote, or an item with its list. */
interface Holder {
  /** The finished blocks. */
  out: MdBlock[]
  /** For an item. */
  list?: List
  task?: boolean
  /** Columns a line must be indented by to be in the item. */
  indent: number
  /** An item with nothing after its marker yet: a blank line ends it. */
  bare: boolean
}

/** The open block that holds text; it is in the last holder. */
type Leaf =
  | { kind: "paragraph"; text: string }
  | { kind: "fence"; ch: string; size: number; indent: number; lang: string; text: string | undefined }
  /** Code by its four spaces. `blanks` are blank lines that count only if more code comes. */
  | { kind: "indented"; text: string; blanks: string }
  | { kind: "table"; align: Align[]; head: Inline[][]; rows: Inline[][][]; filled: number }

export class Markdown {
  /**
   * The answer so far. A new array after an `update` that changed it; what
   * is finished in it (a block, a list's item, a table's row) is the same
   * object as before.
   */
  blocks: readonly MdBlock[] = []

  private text = ""
  private open = false
  /** How much of `text` is read for good: up to a line end. */
  private at = 0
  private holders: Holder[] = [holder()]
  private leaf: Leaf | undefined
  /** Whether the line being read is the one being written. */
  private writing = false
  /** The pieces of the long paragraph read last. */
  private pieces: { text: string; inline: Inline[] }[] = []
  /** The paragraph finished last: the line after it may finish it many times while it is written. */
  private last: { text: string; block: MdBlock } | undefined

  /**
   * The whole text so far. Text that does not go on from the last is read
   * from the start. `open` while more will come: then what is only half
   * there (`**bo`, a list's `-`) is drawn as what it will be, or not yet.
   */
  update(text: string, open = false) {
    if (text === this.text && open === this.open) return
    if (!text.startsWith(this.text.slice(0, this.at))) this.reset()
    this.text = text
    this.open = open
    for (let end = text.indexOf("\n", this.at); end >= 0; end = text.indexOf("\n", this.at)) {
      this.line(text.slice(this.at, end))
      this.at = end + 1
    }
    const rest = text.slice(this.at)
    if (rest === "" || (open && this.early(rest))) {
      this.blocks = this.drawn()
      return
    }
    // Read as if it were whole, then taken back.
    const back = this.mark()
    this.writing = open
    this.line(rest)
    this.blocks = this.drawn()
    this.writing = false
    back()
  }

  private reset() {
    this.at = 0
    this.holders = [holder()]
    this.leaf = undefined
    this.pieces = []
    this.last = undefined
  }

  /** Whether a line being written may still become something else than it looks like. */
  private early(rest: string): boolean {
    const text = rest.replace(/^[\s>]+/, "").trimEnd()
    const leaf = this.leaf
    if (leaf?.kind === "fence") return text !== "" && text === leaf.ch.repeat(text.length)
    if (leaf?.kind === "indented") return false
    return /^(?:[-*_+|:~` ]+|#{1,6}|\d{1,9}[.)]?|`{3}[^`]*|~{3}.*)$/.test(text)
  }

  /** Remembers where the reading is; the function returned goes back there. The finished lists only grow, so their lengths do. */
  private mark(): () => void {
    const holders = this.holders.map((h) => ({
      holder: { ...h },
      list: h.list && { ...h.list },
      out: h.out.length,
      items: h.list?.items.length ?? 0,
    }))
    const leaf = this.leaf && { ...this.leaf }
    const rows = leaf?.kind === "table" ? leaf.rows.length : 0
    return () => {
      this.holders = holders.map((h) => {
        h.holder.out.length = h.out
        if (h.list) h.list.items.length = h.items
        return { ...h.holder, list: h.list }
      })
      if (leaf?.kind === "table") leaf.rows.length = rows
      this.leaf = leaf
    }
  }

  /** Everything read so far, the open blocks as they are now. */
  private drawn(): MdBlock[] {
    const { holders, leaf } = this
    let blocks = holders[holders.length - 1]!.out.slice()
    if (leaf) blocks.push(...this.leafBlocks(leaf, this.open))
    for (let k = holders.length - 1; k > 0; k--) {
      const h = holders[k]!
      const block: MdBlock = h.list ? listBlock(h.list, [...h.list.items, item(h, blocks)]) : { kind: "quote", blocks }
      blocks = [...holders[k - 1]!.out, block]
    }
    return blocks
  }

  // ---- lines

  private line(source: string) {
    // Nothing in it turns the order of what follows: it reads as it copies.
    const line = new Cursor(straight(source.replaceAll("\r", "")))
    const { holders } = this
    // Which of the open holders the line is still in.
    let inside = 1
    for (; inside < holders.length; inside++) {
      const h = holders[inside]!
      if (!h.list) {
        if (!line.quote()) break
      } else if (line.blank()) {
        if (h.bare) break
      } else if (line.indent() >= h.indent) {
        line.skip(h.indent)
        h.bare = false
      } else break
    }
    const all = inside === holders.length
    if (all && this.leaf && this.codeLine(this.leaf, line)) return

    /** Whether the line has opened something: then nothing before it goes on. */
    let fresh = false
    const start = () => {
      if (!fresh) this.closeTo(inside)
      fresh = true
    }
    while (!line.blank()) {
      const going = !fresh && this.leaf?.kind === "paragraph"
      const indent = line.indent()
      if (indent >= 4) {
        if (going) break
        start()
        line.skip(4)
        this.leaf = { kind: "indented", text: line.rest(), blanks: "" }
        return
      }
      const text = line.words()
      const fence = /^(`{3,}|~{3,})(.*)$/su.exec(text)
      if (fence && !(text[0] === "`" && fence[2]!.includes("`"))) {
        start()
        const lang = /^[^\s{,]*/.exec(fence[2]!.trim())![0].toLowerCase()
        this.leaf = { kind: "fence", ch: text[0]!, size: fence[1]!.length, indent, lang, text: undefined }
        return
      }
      const heading = /^(#{1,6})(?=\s|$)/.exec(text)
      if (heading) {
        start()
        const level = heading[1]!.length as 1
        const inline = this.inline(headingText(text.slice(level)), this.writing)
        this.top().out.push({ kind: "heading", level, inline })
        return
      }
      if (isRule(text)) {
        start()
        this.top().out.push({ kind: "rule" })
        return
      }
      const depth = fresh ? this.holders.length : inside
      if (depth > MAX_DEPTH) break
      if (text[0] === ">") {
        start()
        line.quote()
        this.holders.push(holder())
        continue
      }
      const marker = /^(?:[-*+]|(\d{1,9})[.)])(?=\s|$)/.exec(text)
      if (!marker) break
      const bare = text.length === marker[0].length || text.slice(marker[0].length).trim() === ""
      // "1986. A good year" in a paragraph is no list, nor is a lone dash.
      if (going && all && (bare || (marker[1] !== undefined && Number(marker[1]) !== 1))) break
      const mark = marker[0].at(-1)!
      const before = fresh ? undefined : this.holders[inside]?.list
      let list: List
      if (before && before.mark === mark) {
        this.closeTo(inside + 1)
        const done = this.holders.pop()!
        before.items.push(item(done, done.out.slice()))
        list = before
        fresh = true
      } else {
        start()
        list = { ordered: marker[1] !== undefined, start: Number(marker[1] ?? 1), mark, items: [] }
      }
      line.skip(indent)
      line.take(marker[0].length)
      // Five spaces and more are one, and code.
      const gap = bare || line.indent() > 4 ? 1 : line.indent()
      line.skip(gap)
      const task = /^\[([ xX])\]\s/.exec(line.rest())
      if (task) line.take(3)
      this.holders.push({
        ...holder(),
        list,
        indent: indent + marker[0].length + gap,
        bare,
        task: task ? task[1] !== " " : undefined,
      })
    }

    if (line.blank()) {
      if (!fresh) this.closeTo(inside)
      return
    }
    const text = line.words()
    const leaf = this.leaf
    if (!fresh && leaf?.kind === "paragraph") {
      // Also from outside the quote or item it is in: a paragraph goes on
      // until something ends it.
      if (!(all && this.table(leaf, text))) leaf.text += `\n${text}`
      return
    }
    if (!fresh && all && leaf?.kind === "table" && text.includes("|")) {
      const cells = cellsOf(text)
      leaf.filled += Math.max(0, leaf.head.length - cells.length)
      if (leaf.filled <= MAX_FILLED) {
        leaf.rows.push(this.row(cells, leaf.head.length))
        return
      }
    }
    start()
    this.leaf = { kind: "paragraph", text }
  }

  /** The line's part in an open code block; false where it is not in one. */
  private codeLine(leaf: Leaf, line: Cursor): boolean {
    if (leaf.kind === "fence") {
      const text = line.rest().trim()
      // It closes on a run of its own character at least as long, alone.
      if (line.indent() < 4 && text.length >= leaf.size && text === leaf.ch.repeat(text.length)) this.finish()
      else {
        line.skip(Math.min(line.indent(), leaf.indent))
        leaf.text = leaf.text === undefined ? line.rest() : `${leaf.text}\n${line.rest()}`
      }
      return true
    }
    if (leaf.kind !== "indented") return false
    if (line.blank()) {
      line.skip(Math.min(line.indent(), 4))
      leaf.blanks += `\n${line.rest()}`
      return true
    }
    if (line.indent() < 4) return false
    line.skip(4)
    leaf.text += `${leaf.blanks}\n${line.rest()}`
    leaf.blanks = ""
    return true
  }

  /** Turns the paragraph's last line into a table's head, if `text` is the `|---|` line for it. */
  private table(leaf: Leaf & { kind: "paragraph" }, text: string): boolean {
    if (!text.includes("|") || !text.includes("-")) return false
    const cut = leaf.text.lastIndexOf("\n")
    const first = leaf.text.slice(cut + 1)
    if (!first.includes("|")) return false
    const marks = cellsOf(text)
    if (marks.length > MAX_COLUMNS || !marks.every((c) => /^:?-+:?$/.test(c))) return false
    const head = cellsOf(first)
    if (head.length !== marks.length) return false
    if (cut >= 0) this.top().out.push(...this.leafBlocks({ kind: "paragraph", text: leaf.text.slice(0, cut) }, false))
    const align = marks.map((c): Align => (!c.endsWith(":") ? "left" : c.startsWith(":") ? "center" : "right"))
    this.leaf = { kind: "table", align, head: this.row(head, head.length, false), rows: [], filled: 0 }
    return true
  }

  /** `cells` as a row of `n`. What is too many goes in the last one: nothing the model wrote is lost. */
  private row(cells: string[], n: number, writing = this.writing): Inline[][] {
    if (cells.length > n) cells = [...cells.slice(0, n - 1), cells.slice(n - 1).join(" | ")]
    return Array.from({ length: n }, (_, k) => {
      const cell = cells[k]
      return cell ? this.inline(cell, writing && k === cells.length - 1) : []
    })
  }

  // ---- blocks

  private top(): Holder {
    return this.holders[this.holders.length - 1]!
  }

  /** Ends the open leaf, and the holders past the first `n`. */
  private closeTo(n: number) {
    this.finish()
    while (this.holders.length > n) {
      const h = this.holders.pop()!
      const blocks = h.out.slice()
      this.top().out.push(h.list ? listBlock(h.list, [...h.list.items, item(h, blocks)]) : { kind: "quote", blocks })
    }
  }

  private finish() {
    if (this.leaf) this.top().out.push(...this.leafBlocks(this.leaf, false))
    this.leaf = undefined
  }

  /** A leaf as it is drawn: one block, or none while it has nothing to show. */
  private leafBlocks(leaf: Leaf, open: boolean): MdBlock[] {
    switch (leaf.kind) {
      case "fence":
        return [{ kind: "code", lang: leaf.lang, text: leaf.text ?? "" }]
      case "indented":
        return [{ kind: "code", lang: "", text: leaf.text }]
      case "table":
        return [{ kind: "table", align: leaf.align, head: leaf.head, rows: leaf.rows.slice() }]
      case "paragraph": {
        if (!open && this.last?.text === leaf.text) return [this.last.block]
        const block: MdBlock = { kind: "paragraph", inline: this.inline(leaf.text, open) }
        if (block.inline.length === 0) return []
        if (!open) this.last = { text: leaf.text, block }
        return [block]
      }
    }
  }

  /** `text` in pieces; a long one is cut up, and only the cuts that changed are read. */
  private inline(text: string, open: boolean): Inline[] {
    if (text.length <= PIECE) return inline(text, open)
    const out: Inline[] = []
    for (let at = 0, k = 0; at < text.length; k++) {
      const end = cutAt(text, at)
      const part = text.slice(at, end)
      const whole = end < text.length
      let piece = this.pieces[k]
      if (!whole || piece?.text !== part) {
        piece = { text: part, inline: inline(part, open && !whole) }
        // A piece ends without its spaces, but the next one starts with a word.
        if (whole && /[ \t]$/.test(part)) piece.inline.push({ kind: "text", text: " " })
        if (whole) this.pieces[k] = piece
      }
      for (const one of piece.inline) out.push(one)
      at = end
    }
    return out
  }
}

/** Where the piece from `at` ends: after a line or a word if it can, and the same however much text follows. */
function cutAt(text: string, at: number): number {
  const most = at + PIECE
  if (text.length <= most) return text.length
  const part = text.slice(at, most)
  const cut = Math.max(part.lastIndexOf("\n"), part.lastIndexOf(" ")) + 1
  if (cut > PIECE / 2) return at + cut
  const code = text.charCodeAt(most - 1)
  return code >= 0xd800 && code <= 0xdbff ? most - 1 : most
}

const holder = (): Holder => ({ out: [], indent: 0, bare: false })

const item = (h: Holder, blocks: MdBlock[]): ListItem => (h.task === undefined ? { blocks } : { task: h.task, blocks })

const listBlock = (list: List, items: ListItem[]): MdBlock => ({
  kind: "list",
  ordered: list.ordered,
  start: list.start,
  items,
})

/** `---`, `* * *`: three or more of one mark. Not a regex: one that nearly fits goes back over all of it. */
function isRule(text: string): boolean {
  const mark = text[0]!
  if (!"-*_".includes(mark)) return false
  let marks = 0
  for (const c of text) {
    if (c === mark) marks++
    else if (!isSpace(c)) return false
  }
  return marks >= 3
}

/** A heading's text without the `##` that may close it. */
function headingText(text: string): string {
  text = text.trim()
  let end = text.length
  while (text[end - 1] === "#") end--
  return end === 0 || /\s/.test(text[end - 1]!) ? text.slice(0, end).trimEnd() : text
}

/** A table row's cells, without the outer pipes; `\|` is a pipe in a cell. */
function cellsOf(row: string): string[] {
  row = row.trim()
  const cells: string[] = []
  let cell = ""
  let from = row.startsWith("|") ? 1 : 0
  for (let at = from; at < row.length; at++) {
    if (row[at] === "\\" && row[at + 1] === "|") {
      cell += `${row.slice(from, at)}|`
      from = ++at + 1
    } else if (row[at] === "|") {
      cells.push((cell + row.slice(from, at)).trim())
      cell = ""
      from = at + 1
    } else if (row[at] === "\\") at++
  }
  cell = (cell + row.slice(from)).trim()
  // Nothing after the last pipe is no cell.
  if (cell || cells.length === 0) cells.push(cell)
  return cells
}

/** A line being read from its left, by columns: a tab goes on to the next fourth one. */
class Cursor {
  private at = 0
  private column = 0
  /** Columns of a tab already passed that are still to its right. */
  private spare = 0

  constructor(private readonly text: string) {}

  /** What is left; the rest of a tab cut in two is spaces. */
  rest(): string {
    return " ".repeat(this.spare) + this.text.slice(this.at)
  }

  /** What is left without the space before it. Only what `indent` counts: other blanks are text. */
  words(): string {
    return this.rest().replace(/^[ \t]+/, "")
  }

  blank(): boolean {
    for (let at = this.at; at < this.text.length; at++) if (!isSpace(this.text[at]!)) return false
    return true
  }

  /** Columns of space before the next character. */
  indent(): number {
    let column = this.column + this.spare
    for (let at = this.at; ; at++) {
      const c = this.text[at]
      if (c === "\t") column += 4 - (column % 4)
      else if (c === " ") column++
      else return column - this.column
    }
  }

  /** Passes `n` columns of space, or what there is of them. */
  skip(n: number) {
    while (n > 0) {
      if (this.spare === 0) {
        const c = this.text[this.at]
        if (c !== " " && c !== "\t") return
        this.spare = c === "\t" ? 4 - (this.column % 4) : 1
        this.at++
      }
      const take = Math.min(n, this.spare)
      this.spare -= take
      this.column += take
      n -= take
    }
  }

  /** Passes `n` characters that are not space. */
  take(n: number) {
    this.at += n
    this.column += n
  }

  /** Passes a quote's `>` and the space after it, if one is next. */
  quote(): boolean {
    const indent = this.indent()
    if (indent > 3) return false
    let at = this.at
    while (this.text[at] === " " || this.text[at] === "\t") at++
    if (this.text[at] !== ">") return false
    this.skip(indent)
    this.take(1)
    this.skip(1)
    return true
  }
}

const isSpace = (c: string) => c === " " || c === "\t" || /\s/u.test(c)

/** What a piece of code is, for its colour. "add", "del" and "hunk" are a diff's lines. */
export type CodeKind = "plain" | "keyword" | "string" | "number" | "comment" | "call" | "type" | "punct" | "add" | "del" | "hunk"
export interface CodeBit {
  kind: CodeKind
  text: string
}

const KEYWORDS = new Set(
  (
    "and as async await break case catch class const continue def defer del do elif else enum except export extends " +
    "false fi finally fn for from func function go if impl import in interface is let local loop match mod mut new nil " +
    "None not null or package pass pub raise return self Self static struct super switch then this throw trait true " +
    "True False try type typeof use var void where while with yield"
  ).split(" "),
)
const HASH_COMMENTS = new Set(
  (
    "sh bash zsh shell console python py ruby rb yaml yml toml powershell ps1 pwsh r perl make makefile " +
    "dockerfile nix conf ini"
  ).split(" "),
)
const DASH_COMMENTS = new Set(["lua", "luau", "sql", "haskell", "hs"])
/** A longer line is data, not code to read: it stays one piece. */
const MAX_COLOURED = 2000

/** One line of code in pieces, coloured lightly as in the TUI; joined they are the line. */
export function codeLine(line: string, lang: string): CodeBit[] {
  if (line === "") return []
  if (lang === "diff" || lang === "patch") {
    const kind = line[0] === "+" ? "add" : line[0] === "-" ? "del" : line[0] === "@" ? "hunk" : "plain"
    return [{ kind, text: line }]
  }
  if (line.length > MAX_COLOURED) return [{ kind: "plain", text: line }]
  const bits: CodeBit[] = []
  const add = (kind: CodeKind, text: string) => {
    const last = bits[bits.length - 1]
    if (last?.kind === kind) last.text += text
    else bits.push({ kind, text })
  }
  const word = /[\p{L}\p{N}_]+/uy
  let i = 0
  while (i < line.length) {
    const c = line[i]!
    const next = line[i + 1]
    if (
      (c === "/" && next === "/") ||
      (HASH_COMMENTS.has(lang) && c === "#") ||
      (DASH_COMMENTS.has(lang) && c === "-" && next === "-")
    ) {
      add("comment", line.slice(i))
      break
    }
    if (c === '"' || (c === "'" && lang !== "rust" && lang !== "rs") || c === "`") {
      let end = i + 1
      while (end < line.length && line[end] !== c) end += line[end] === "\\" ? 2 : 1
      end = Math.min(line.length, end + 1)
      add("string", line.slice(i, end))
      i = end
      continue
    }
    word.lastIndex = i
    const m = word.exec(line)
    if (m) {
      i += m[0].length
      add(wordKind(m[0], line[i]), m[0])
      continue
    }
    add(c === " " || c === "\t" ? "plain" : "punct", c)
    i++
  }
  return bits
}

function wordKind(word: string, next: string | undefined): CodeKind {
  if (KEYWORDS.has(word)) return "keyword"
  if (/^\d[\d_.]*[a-z]*$/i.test(word) || /^0x[\da-f]+$/i.test(word)) return "number"
  if (next === "(" || next === "!") return "call"
  return /^[A-Z][a-z0-9]+[A-Za-z0-9]*$/.test(word) ? "type" : "plain"
}
