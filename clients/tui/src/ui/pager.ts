// The pager: one full-window view for everything that is too long to
// show where it is, an approval's input, a tool's whole input and
// output, a diff. Every line is numbered and wrapped, never cut at the
// edge, and a long line's every screen row can be scrolled to. `/`
// searches, `n` and `N` go to the next and previous hit, `c` copies it
// all, `q` or esc closes it. Opened on a tool with ctrl+o, left and right
// go to the tools before and after it.
//
// Where text was cut before it came here, the row says by whom: `[h7 cut]`
// where H7 cut it to fit, `[cut upstream]` where the CLI did. Only rows H7
// makes, and the server's own note at the end of a string it cut, are
// marked `[h7 cut]`: text a tool was given or printed cannot pose as one.
//
//  Run seq 420                                        lines 411-420 of 420
//  411  line 411
//  ...
//  420  line 420
//  ↑↓ pgup pgdn home end · / search · n next · c copy · q close

import type { Key } from "../input/key"
import type { ToolView } from "../protocol"
import type { Card } from "../state/app"
import { type Line, type Style, UNSEEN, append, cutTo, fill, graphemes, span, width, wrapKeep } from "../view/text"
import { CUT_NOTE, type Mark, type Tool, absolute, knownStart, markOf, running, serverCut, stripAnsi, toolView } from "../view/tools"

export { type Mark, markOf, serverCut }

type Approval = Extract<Card, { kind: "approval" }>
type Input = Record<string, unknown>

const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const ACC: Style = { fg: "accent" }
const ACCB: Style = { fg: "accent", bold: true }
const LNUM: Style = { fg: "lnum" }
const HIT: Style = { fg: "accent", bg: "sel_bg", bold: true }
const HEAD: Style = { fg: "t3", bold: true }

const MARK_LABEL: Record<Mark, string> = { h7: "[h7 cut] ", upstream: "[cut upstream] " }
const MARK_STYLE: Record<Mark, Style> = { h7: ACCB, upstream: { fg: "t2", bold: true } }

/**
 * One row of a page: its text, how it is drawn, and a mark when it says
 * text was cut. A row with no `mark` key is marked `[cut upstream]` when
 * `markOf` says the CLI cut it; only a row made with `mark: "h7"` is H7's.
 */
export interface PageRow {
  text: string
  style?: Style
  mark?: Mark
  /** How many characters H7 put before the text (a diff's sign and its space): never drawn as escapes. */
  lead?: number
}

const lines = (value: unknown): string[] =>
  typeof value === "string" && value.length > 0 ? value.replace(/\r/g, "").replace(/\n$/, "").split("\n") : []

/** An approval's lines: a CR that ends a line is its CRLF (a note says so); any other stays, to be shown. */
const linesKeepCr = (value: unknown): string[] =>
  typeof value === "string" && value.length > 0 ? value.replace(/\r\n/g, "\n").replace(/\n$/, "").split("\n") : []

/** How an approval's page draws an unseen character: `\t`, `\r`, `<U+202E>`. */
const escapeOf = (c: string) =>
  c === "\t" ? "\\t" : c === "\r" ? "\\r" : `<U+${c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}>`

const ESCAPE: Style = { fg: "t3" }

/**
 * What an approval's page draws as an escape: what draws as nothing, or
 * as something else, and each space that ends a row (`<U+0020>`), which
 * would look like no space at all.
 */
function revealed(text: string, lead = 0): Escaped[] {
  const out: Escaped[] = [...text.matchAll(UNSEEN)]
  // The spaces that end it, found from the end: a regex looks through the rest of a long run of spaces for each space.
  let end = text.length
  while (end > lead && text[end - 1] === " ") end--
  for (let at = end; at < text.length; at++) out.push({ index: at, 0: " " })
  return out
}

/** A character `revealed` found, and where. */
interface Escaped {
  index: number
  0: string
}


/** `text` without the server's note when it cut it: what is left of the text itself. */
const uncut = (text: string) => (serverCut(text) ? text.slice(0, text.search(CUT_NOTE)) : text)

/** Its rows, none marked but, when `marks` and the server cut it, its last: the server's note. */
const rowsOf = (text: string, style: Style = T2, marks = false): PageRow[] => {
  const rows: PageRow[] = linesKeepCr(text).map((t) => ({ text: t, style, mark: undefined }))
  if (marks && serverCut(text) && rows.length > 0) rows[rows.length - 1]!.mark = "h7"
  return rows
}

/** Every string in `value` the server cut. */
function cutStrings(value: unknown, out: string[] = []): string[] {
  if (serverCut(value)) out.push(value as string)
  else if (Array.isArray(value)) value.forEach((v) => cutStrings(v, out))
  else if (isObject(value)) Object.values(value).forEach((v) => cutStrings(v, out))
  return out
}

/** What may be marked `[h7 cut]` in input: the server's notes, and its `h7_cut` stub. */
interface Marks {
  notes: boolean
  stub: boolean
}

const NO_MARKS: Marks = { notes: false, stub: false }

/**
 * `value` as JSON rows. A row is marked only where it holds a string the
 * server cut, to its end, or is the server's whole `h7_cut` stub.
 */
function jsonRows(value: unknown, style: Style, marks: Marks): PageRow[] {
  const rows = rowsOf(JSON.stringify(value ?? null, null, 2), style)
  const cut = marks.notes ? cutStrings(value).map((s) => JSON.stringify(s)) : []
  const stub = marks.stub && isObject(value) && Object.keys(value).length === 1 && typeof value.h7_cut === "string"
  for (const row of rows) {
    const end = row.text.replace(/,$/, "")
    if (cut.some((s) => end.endsWith(s)) || (stub && /^\s*"h7_cut"\s*:/.test(row.text))) row.mark = "h7"
  }
  return rows
}

/** Text without control characters but tabs: what a clipboard takes whole. */
const clean = (text: string) => text.replace(/[^\P{Cc}\t]/gu, "")

/**
 * `text` lowercased one character at a time, and for each of its code
 * units where in `text` the character it came from starts and ends: a
 * character that lowercases to more (İ) keeps a hit's place right.
 */
function fold(text: string): { lower: string; start: number[]; end: number[] } {
  let lower = ""
  const start: number[] = []
  const end: number[] = []
  let at = 0
  for (const c of text) {
    // A final sigma is a sigma: `ος` finds `ΟΣ`.
    const l = c.toLowerCase().replace(/ς/g, "σ")
    lower += l
    for (let i = 0; i < l.length; i++) {
      start.push(at)
      end.push(at + c.length)
    }
    at += c.length
  }
  return { lower, start, end }
}

/**
 * Where `q` (folded) is in `text` as the page draws it (`reveal`: with
 * escapes, else a tab as four spaces), each as a range of `text`: a hit in
 * a drawn escape covers its character.
 */
function findShown(text: string, q: string, reveal: boolean, lead = 0): [number, number][] {
  // What draws other than itself, as `piece` finds it.
  const unseen: Escaped[] = reveal ? revealed(text, lead) : [...text.matchAll(/\t/g)]
  if (unseen.length === 0) return find(text, q)
  // The drawn text, and for each of its code units the part of `text` it draws.
  let drawn = ""
  const start: number[] = []
  const end: number[] = []
  const put = (d: string, from: number, to: number, each: boolean) => {
    drawn += d
    for (let i = 0; i < d.length; i++) {
      start.push(each ? from + i : from)
      end.push(each ? from + i + 1 : to)
    }
  }
  let from = 0
  for (const m of unseen) {
    put(text.slice(from, m.index), from, m.index, true)
    put(reveal ? escapeOf(m[0]) : "    ", m.index, m.index + m[0].length, false)
    from = m.index + m[0].length
  }
  put(text.slice(from), from, text.length, true)
  const out: [number, number][] = []
  for (const [a, b] of find(drawn, q)) {
    const range: [number, number] = [start[a]!, end[b - 1]!]
    const last = out[out.length - 1]
    if (last && range[0] < last[1]) last[1] = Math.max(last[1], range[1])
    else out.push(range)
  }
  return out
}

/** Where `q` (folded) is in `text`, each as a range of `text`, two apart. */
function find(text: string, q: string): [number, number][] {
  if (!q) return []
  const f = fold(text)
  const out: [number, number][] = []
  for (let at = f.lower.indexOf(q); at >= 0; at = f.lower.indexOf(q, at + q.length)) out.push([f.start[at]!, f.end[at + q.length - 1]!])
  return out
}

/** The rows as the screen shows them at one width: each screen row, and the row it is part of. */
interface Layout {
  columns: number
  query: string
  lines: Line[]
  /** The page row each screen row is part of. */
  owner: number[]
  /** The first screen row of each page row. */
  first: number[]
  /** Each hit's style, in the order of `hits`: the screen rows it is drawn on have it. */
  lit: Style[]
}

/** A hit: the row, and where in its text. */
export interface Hit {
  row: number
  at: number
}

export class Pager {
  /** The first screen row shown: a long row wraps to several, each reachable. */
  top = 0
  /** What is searched for, and the hit shown; `typing` while `/` is open. */
  query = ""
  typing: string | undefined
  /** An approval's page: the card it shows, so the app can say when it is gone or replaced. */
  card: Approval | undefined
  /** After the title, never cut off by it: `approval`, `no longer waiting`. */
  tag: string | undefined
  private hit = -1
  /** End was pressed: the last row stays at the bottom whatever the size. */
  private atEnd = false
  /** The size it was last drawn at: the keys page and stop by it. */
  private size = { columns: 80, rows: 24 }
  private layout: Layout | undefined
  /** The hits of the query, and each row's as ranges of its text: found once, drawn from. */
  private found: { query: string; hits: Hit[]; ranges: Map<number, [number, number][]> } | undefined
  /** An approval's page: what draws as nothing, or as something else, is drawn as an escape. */
  reveal = false

  readonly rows: PageRow[]

  /** `steps`: left and right go to the tool before and after. */
  constructor(
    public title: string,
    rows: PageRow[],
    readonly steps = false,
  ) {
    this.rows = rows.map((r) => ({ ...r, mark: "mark" in r ? r.mark : markOf(r.text) === "upstream" ? "upstream" : undefined }))
  }

  /** All of it, as text: what `c` copies, without control characters a clipboard would stop at. */
  text(): string {
    return this.rows.map((r) => clean(r.text)).join("\n")
  }

  /** Every place the query is, two in one row apart. */
  hits(): Hit[] {
    // Found once per query: the footer asks on every frame.
    return this.search().hits
  }

  /** The query's hits, found once per query: the footer asks on every frame, and each row is drawn from them. */
  private search(): NonNullable<Pager["found"]> {
    if (this.found?.query !== this.query) {
      // The query folded once, not once per row.
      const q = fold(this.query).lower
      const found: NonNullable<Pager["found"]> = { query: this.query, hits: [], ranges: new Map() }
      if (q) {
        this.rows.forEach((r, row) => {
          const ranges = findShown(r.text, q, this.reveal, r.lead)
          if (ranges.length === 0) return
          found.ranges.set(row, ranges)
          for (const [at] of ranges) found.hits.push({ row, at })
        })
      }
      this.found = found
    }
    return this.found
  }

  /** What `view` shows from here on, as `old` showed it: where it was and what it searched for. */
  follow(old: Pager) {
    this.top = old.top
    this.query = old.query
    this.typing = old.typing
    this.atEnd = old.atEnd
    this.size = old.size
    // The hit shown, where the new rows have it: the full output that
    // replaces a running tool's tail moves its rows down.
    this.hit = this.same(old)
    if (this.hit >= 0 && old.hitOnScreen()) this.showHit(this.lay())
  }

  /**
   * The hit of these rows that is `old`'s hit shown: in a row of the same
   * text (or one it grew into: a running tool's last line goes on), at the
   * same place, as far from the end; -1 when none.
   */
  private same(old: Pager): number {
    const was = old.hit >= 0 ? old.hits()[old.hit] : undefined
    if (!was) return -1
    const text = old.rows[was.row]!.text
    const fromEnd = old.rows.length - was.row
    let best = -1
    this.hits().forEach((h, i) => {
      if (h.at !== was.at || !this.rows[h.row]!.text.startsWith(text)) return
      const off = Math.abs(this.rows.length - h.row - fromEnd)
      if (best < 0 || off < Math.abs(this.rows.length - this.hits()[best]!.row - fromEnd)) best = i
    })
    return best
  }

  /**
   * A key, with `height` rows of text on screen. "close" and "copy" are
   * for the app, and "prev" and "next" to step to another tool; anything
   * else the pager does itself.
   */
  key(k: Key, height = this.size.rows - 2): "close" | "copy" | "prev" | "next" | undefined {
    const page = Math.max(1, height - 1)
    if (this.typing !== undefined) {
      if (k.name === "escape") this.typing = undefined
      else if (k.name === "enter") {
        this.query = this.typing
        this.typing = undefined
        this.hit = -1
        this.next(1)
      } else if (k.name === "backspace") this.typing = graphemes(this.typing).slice(0, -1).join("")
      else if (k.name === "char" && !k.ctrl && !k.alt && k.char) this.typing += k.char
      return undefined
    }
    const c = k.name === "char" && !k.ctrl && !k.alt ? k.char : undefined
    if (k.name === "escape" || c === "q") return "close"
    if (c === "c") return "copy"
    if (this.steps && (k.name === "left" || k.name === "right")) return k.name === "left" ? "prev" : "next"
    if (k.name === "up" || c === "k") this.scroll(-1)
    else if (k.name === "down" || c === "j") this.scroll(1)
    else if (k.name === "pageup") this.scroll(-page)
    else if (k.name === "pagedown" || c === " ") this.scroll(page)
    else if (k.name === "home" || c === "g") this.scrollTo(0)
    else if (k.name === "end" || c === "G") this.scrollTo(Number.MAX_SAFE_INTEGER)
    else if (c === "/") this.typing = ""
    else if (c === "n") this.next(1)
    else if (c === "N") this.next(-1)
    return undefined
  }

  /** Down (or up, `by` below 0) by `by` screen rows: the arrows and the wheel. */
  scroll(by: number) {
    this.scrollTo(this.top + by)
  }

  /** Pasted text: into the search being typed, as one line, a tab as the page draws it; else nothing. */
  paste(text: string) {
    if (this.typing === undefined) return
    this.typing += clean(text.replace(/\r\n?|\n/g, " ")).replace(/\t/g, this.reveal ? "\\t" : "    ")
  }

  /** To the next (or previous) hit, round the end. */
  private next(step: 1 | -1) {
    const hits = this.hits()
    if (hits.length === 0) return
    const layout = this.lay()
    if (this.hit < 0) {
      // The first hit from the row on top.
      const top = layout.owner[this.top] ?? 0
      const at = hits.findIndex((h) => h.row >= top)
      this.hit = step === 1 ? (at < 0 ? 0 : at) : (at <= 0 ? hits.length : at) - 1
    } else this.hit = (this.hit + step + hits.length) % hits.length
    this.showHit(layout)
  }

  /**
   * The screen row the hit shown is on, though a long row wraps it far
   * down, a second hit in the row further than the first; undefined when
   * none is shown.
   */
  private hitLine(layout: Layout): number | undefined {
    if (this.hit < 0 || layout.query !== this.query) return undefined
    const hit = this.hits()[this.hit]
    if (!hit) return undefined
    const lit = layout.lit[this.hit]
    const from = layout.first[hit.row]!
    const to = layout.first[hit.row + 1] ?? layout.lines.length
    for (let i = from; i < to; i++) if (layout.lines[i]!.some((s) => s.style === lit)) return i
    return from
  }

  /** Scrolls to the hit shown: a row or two above it, while that leaves it on screen. */
  private showHit(layout: Layout) {
    const at = this.hitLine(layout)
    if (at === undefined) return
    const height = Math.max(1, this.size.rows - 2)
    this.scrollTo(Math.max(0, at - Math.min(2, Math.floor((height - 1) / 2))))
  }

  /** True when the hit shown is on screen. */
  private hitOnScreen(): boolean {
    const at = this.layout ? this.hitLine(this.layout) : undefined
    return at !== undefined && at >= this.top && at < this.top + Math.max(1, this.size.rows - 2)
  }

  /** The text column's width, and the gutter's: together never wider than the window. */
  private widths(columns: number): { gutter: number; text: number } {
    const gutter = Math.max(3, String(this.rows.length).length)
    return { gutter, text: Math.max(1, columns - gutter - 2) }
  }

  /** Row `i` as screen rows: numbered, its mark first, wrapped; `found`, where its hits are. */
  private draw(i: number, columns: number, lit: Style[], found: [number, number][]): Line[] {
    const row = this.rows[i]!
    const { gutter, text } = this.widths(columns)
    const body: Line = [...(row.mark ? [span(MARK_LABEL[row.mark], MARK_STYLE[row.mark])] : []), ...this.highlight(row, lit, found)]
    // Every space kept where a row breaks: none of the text is lost.
    const wrapped = wrapKeep(body, text)
    return (wrapped.length > 0 ? wrapped : [[]]).map((r, n) => [span(n === 0 ? String(i + 1).padStart(gutter) : " ".repeat(gutter), LNUM), span("  "), ...r])
  }

  /**
   * Every row as screen rows at the width last drawn. When the width
   * changes, the row on top stays on top.
   */
  private lay(): Layout {
    const { columns } = this.size
    const old = this.layout
    if (old && old.columns === columns && old.query === this.query) return old
    const layout: Layout = { columns, query: this.query, lines: [], owner: [], first: [], lit: [] }
    for (let i = 0; i < this.rows.length; i++) {
      layout.first.push(layout.lines.length)
      for (const line of this.draw(i, columns, layout.lit, this.search().ranges.get(i) ?? [])) {
        layout.lines.push(line)
        layout.owner.push(i)
      }
    }
    if (old && old.columns !== columns) {
      const row = old.owner[this.top]
      this.top = row === undefined ? 0 : layout.first[row]!
    }
    this.layout = layout
    return layout
  }

  /** The row's text, with its hits (`found`) lit: each hit a style of its own, added to `lit`. */
  private highlight(row: PageRow, lit: Style[], found: [number, number][]): Line {
    const style = row.mark ? (row.mark === "h7" ? ACC : T2) : (row.style ?? T2)
    const out: Line = []
    // The escapes are found in the whole row: a joiner or selector next to a hit is still an emoji's.
    const unseen = this.reveal ? revealed(row.text, row.lead) : []
    // The pieces go left to right: the next escape is looked for from where the last one was.
    const next = { i: 0 }
    let from = 0
    for (const [at, to] of found) {
      if (at > from) this.piece(out, row.text, from, at, unseen, next, style)
      const hit = { ...HIT }
      lit.push(hit)
      this.piece(out, row.text, at, to, unseen, next, hit, hit)
      from = to
    }
    if (from < row.text.length) this.piece(out, row.text, from, row.text.length, unseen, next, style)
    return out
  }

  /**
   * `text` from `from` to `to` drawn in `style` onto `out`. On an approval's
   * page what draws as nothing, or as something else (`unseen`, found in
   * all of `text`, in order; `next` is the first not yet passed), is drawn
   * as an escape (in `escape`); on any other a tab is four spaces.
   */
  private piece(out: Line, text: string, from: number, to: number, unseen: Escaped[], next: { i: number }, style: Style, escape: Style = ESCAPE) {
    if (!this.reveal) return void out.push(span(text.slice(from, to).replace(/\t/g, "    "), style))
    let at = from
    while (next.i < unseen.length && unseen[next.i]!.index < from) next.i++
    for (; next.i < unseen.length && unseen[next.i]!.index < to; next.i++) {
      const m = unseen[next.i]!
      if (m.index > at) out.push(span(text.slice(at, m.index), style))
      out.push(span(escapeOf(m[0]), escape))
      at = m.index + m[0].length
    }
    if (at < to) out.push(span(text.slice(at, to), style))
  }

  /** The highest `top` that still fills the screen: the last screen row at the bottom. */
  private maxTop(): number {
    return Math.max(0, this.lay().lines.length - Math.max(1, this.size.rows - 2))
  }

  private scrollTo(top: number) {
    const max = this.maxTop()
    this.top = Math.max(0, Math.min(top, max))
    // At the end only when there is an end to be at, or End was pressed.
    this.atEnd = top >= max && (max > 0 || top === Number.MAX_SAFE_INTEGER)
  }

  /** The whole window, `columns` by `rows`: the title, the rows, the keys. */
  view(columns: number, rows: number): Line[] {
    // A hit on screen stays on screen when the window changes size, though its row wraps anew.
    const resized = columns !== this.size.columns || rows !== this.size.rows
    const keepHit = resized && this.hitOnScreen()
    this.size = { columns, rows }
    const layout = this.lay()
    const max = this.maxTop()
    this.top = this.atEnd ? max : Math.max(0, Math.min(this.top, max))
    // Checked where the top now is: at the end, the end moved with the size.
    if (keepHit && !this.hitOnScreen()) {
      this.atEnd = false
      this.showHit(layout)
    }
    const height = Math.max(1, rows - 2)
    const body = layout.lines.slice(this.top, this.top + height)
    const first = layout.owner[this.top] ?? 0
    const last = layout.owner[this.top + body.length - 1] ?? first
    while (body.length < height) body.push([])
    const total = this.rows.length
    const where = total === 0 ? "empty" : `lines ${first + 1}-${last + 1} of ${total}`
    const tag = this.tag ? ` · ${this.tag}` : ""
    const room = Math.max(1, columns - width(where) - width(tag) - 2)
    // Cut by what it takes on screen: a wide character takes two columns.
    const name = cutTo(this.title, room)
    const title = `${name}${tag}`
    const head = fill([span(title, ACCB), span(" ".repeat(Math.max(1, columns - width(title) - width(where))), T3), span(where, T3)], columns)
    return [head, ...body.map((l) => fill(l, columns)), fill(this.footer(), columns)]
  }

  /** The keys, or the search being typed. */
  private footer(): Line {
    if (this.typing !== undefined) return [span("/", ACCB), span(this.typed(), T1), span(this.typingKeys(), T3)]
    const keys: Line = [span("↑↓ pgup pgdn home end", T2), span(" · ", T3), span("/", T2), span(" search", T3)]
    const hits = this.hits()
    if (this.query) {
      const n = hits.length === 0 ? "no hits" : `${Math.max(0, this.hit) + 1}/${hits.length}`
      keys.push(span(" · ", T3), span("n N", T2), span(` next ${n}`, T3))
    }
    if (this.steps) keys.push(span(" · ", T3), span("←→", T2), span(" tools", T3))
    keys.push(span(" · ", T3), span("c", T2), span(" copy", T3), span(" · ", T3), span("q", T2), span(" close", T3))
    return keys
  }

  /** The keys after the search being typed, while they leave it room. */
  private typingKeys(): string {
    const keys = "   enter find · esc cancel"
    return this.size.columns - 2 - width(keys) >= 10 ? keys : ""
  }

  /** The search being typed, as much of its end as fits before the cursor and the keys. */
  private typed(): string {
    const room = Math.max(1, this.size.columns - 2 - width(this.typingKeys()))
    const typing = this.typing ?? ""
    if (width(typing) <= room) return typing
    let out = ""
    for (const c of graphemes(typing).reverse()) {
      if (width(c + out) > room) break
      out = c + out
    }
    return out
  }

  /** Where the cursor goes: after the search being typed, never past the edge. */
  cursor(rows: number): [number, number] | undefined {
    return this.typing === undefined ? undefined : [Math.min(this.size.columns - 1, 1 + width(this.typed())), rows - 1]
  }
}

const str = (input: unknown, key: string) => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

const isObject = (value: unknown): value is Input => value !== null && typeof value === "object" && !Array.isArray(value)

/** The kind of value a branch draws for a key: a key of another kind is not drawn, so it shows as JSON. */
type Kind = "string" | "boolean" | "array"

/** The keys of `input` a branch drew: those `kinds` names, with a value of that kind. */
function drawnKeys(input: Input, kinds: Record<string, Kind>): string[] {
  return Object.keys(kinds).filter((k) => k in input && (Array.isArray(input[k]) ? "array" : typeof input[k]) === kinds[k])
}

const MIXED = "mixed CRLF and LF"

/** How a text's lines end: CRLF, LF, mixed, or undefined with no line break. */
function endingOf(text: string): string | undefined {
  const crlf = text.match(/\r\n/g)?.length ?? 0
  const lf = (text.match(/\n/g)?.length ?? 0) - crlf
  if (crlf === 0 && lf === 0) return undefined
  return crlf === 0 ? "LF" : lf === 0 ? "CRLF" : MIXED
}

/** Each line break, CRLF or LF, in order. */
const breaks = (text: string): string => (text.match(/\r?\n/g) ?? []).map((b) => (b === "\n" ? "n" : "r")).join("")

/** The final line break: CRLF, LF, or undefined when there is none. */
const finalOf = (text: string) => (text.endsWith("\r\n") ? "CRLF" : text.endsWith("\n") ? "LF" : undefined)

/** A note row: what the lines drawn do not show. */
const note = (text: string): PageRow => ({ text, style: T3, mark: undefined })

/**
 * What changes in an edit that its lines do not show: the line endings,
 * the last newline. Text only removed or only added says its own.
 */
function endings(whole: string, wholeFresh: string): PageRow[] {
  if (!whole || !wholeFresh) return textNotes(whole || wholeFresh, whole ? "the removed text" : "the added text")
  // The server's note is not the text's: its line break, and its end, say nothing of the text.
  const [old, fresh] = [uncut(whole), uncut(wholeFresh)]
  const out: PageRow[] = []
  const [from, to] = [endingOf(old), endingOf(fresh)]
  // Mixed endings name the lines CRLF ends: the rows drawn do not show them.
  const which = (text: string, kind: string | undefined, whose: string) => (kind === MIXED ? `; CRLF ends ${whose} ${crlfLines(text)}` : "")
  const both = which(old, from, "the old text's") + which(fresh, to, "the new text's")
  if (from && to && from !== to) out.push(note(`line endings change from ${from} to ${to}${both}`))
  else if (from === MIXED && to === from && breaks(old) !== breaks(fresh)) out.push(note(`which lines end in CRLF changes${both}`))
  else if (!from !== !to && (from ?? to) !== "LF") out.push(note(`${from ? "the old text's" : "the new text's"} line endings: ${from ?? to}${both}`))
  // Endings both share: the rows drawn would be those of text with none.
  else if (from && from === to) out.push(note(`line endings: ${from}, unchanged${both}`))
  const [a, b] = [finalOf(old), finalOf(fresh)]
  if (old !== whole || fresh !== wholeFresh) return out
  if (!a !== !b) out.push(note(a ? "the final newline is removed" : "a final newline is added"))
  else if (a && b && a !== b && from === to) out.push(note(`the final newline changes from ${a} to ${b}`))
  // Endings that change say nothing of the final newline: say both keep one.
  else if (a && b) out.push(note("both end in a final newline"))
  return out
}

/** The lines of `text` that end in CRLF, counted from 1, all of them: runs as ranges, `lines 1-40, 42`. */
function crlfLines(text: string): string {
  const runs: [number, number][] = []
  let n = 0
  text.split("\n").forEach((line, i, all) => {
    if (i === all.length - 1 || !line.endsWith("\r")) return
    n++
    const last = runs[runs.length - 1]
    if (last && last[1] === i) last[1] = i + 1
    else runs.push([i + 1, i + 1])
  })
  return `${n === 1 ? "line" : "lines"} ${runs.map(([a, b]) => (a === b ? `${a}` : `${a}-${b}`)).join(", ")}`
}

/**
 * What a whole text's lines do not show: CRLF or mixed line endings
 * (which lines end in CRLF), and as `final` says, no newline at the
 * end ("absent") or one there ("present": a cell's source seldom has one).
 */
function textNotes(whole: string, what = "", final: "absent" | "present" | false = "absent"): PageRow[] {
  const out: PageRow[] = []
  const text = uncut(whole)
  const kind = endingOf(text)
  const of = what ? `${what}: ` : ""
  if (kind === MIXED) out.push(note(`${of}line endings: ${kind}; CRLF ends its ${crlfLines(text)}`))
  else if (kind && kind !== "LF") out.push(note(`${of}line endings: ${kind}`))
  // Where the server cut it, its end is not known.
  if (final === "absent" && text && text === whole && !text.endsWith("\n")) out.push(note(`${of}no newline at the end`))
  if (final === "present" && text === whole && text.endsWith("\n")) out.push(note(`${of}ends in a newline`))
  return out
}

/**
 * An edit's rows: each removed line, then each added one, signed, and
 * with `each` (a MultiEdit) the rest of the edit's keys. `starts` are
 * where a finished edit's parts start; "file" before it runs, when it
 * starts where its old text is in the file, and is not known where the
 * file does not hold it.
 */
function diff(edits: unknown[], path: string, starts: (number | undefined)[] | "file", each: boolean, marks: Marks): PageRow[] {
  const out: PageRow[] = []
  // The sign and its space are H7's, never the agent's space at a line's end; a blank line is its sign alone.
  const signed = (text: string, sign: string, style: Style) =>
    rowsOf(text, style, marks.notes).map((r) => (r.text ? { ...r, text: `${sign} ${r.text}`, lead: sign.length + 1 } : { ...r, text: sign }))
  edits.forEach((edit, i) => {
    if (i > 0) out.push({ text: "" })
    if (!isObject(edit)) {
      append(out, jsonRows(edit, T1, marks))
      return
    }
    const old = str(edit, "old_string")
    const fresh = str(edit, "new_string")
    // A deletion's new text is nowhere to find: where it was is not known.
    const start = starts === "file" ? knownStart(path, old) : fresh === "" ? undefined : starts[i]
    const all = each && edit.replace_all === true ? "   (replace all)" : ""
    out.push({ text: `@@ ${start === undefined ? "line not known" : `line ${start}`}${all}`, style: HEAD })
    append(out, endings(old, fresh))
    append(out, signed(old, "-", { fg: "del_fg" }))
    append(out, signed(fresh, "+", { fg: "add_fg" }))
    if (each) append(out, others(edit, drawnKeys(edit, { old_string: "string", new_string: "string", replace_all: "boolean" }), [], marks))
  })
  return out
}

/** The input's keys a branch did not draw, as JSON: nothing the tool was given is left out. */
function others(input: Input, drawn: string[], before: PageRow[], marks: Marks): PageRow[] {
  const left = Object.entries(input).filter(([k]) => !drawn.includes(k))
  if (left.length === 0) return []
  return [...(before.length > 0 ? [{ text: "" }] : []), ...jsonRows(Object.fromEntries(left), T1, { ...marks, stub: false })]
}

/**
 * What a tool was asked to do, whole: a command, a diff, a file, and the
 * rest of its input as JSON. The input is the agent's: no row is marked
 * but what `marks` allows.
 */
function inputRows(tool: string, input: unknown, cwd: string, starts: (number | undefined)[] | "file", marks: Marks): PageRow[] {
  if (typeof input === "string") return rowsOf(input, T1, marks.notes)
  if (!isObject(input)) return jsonRows(input ?? {}, T1, marks)
  // The server's stub for an input too large to send even cut: only its note.
  if (marks.stub && Object.keys(input).length === 1 && "h7_cut" in input) return jsonRows(input, T1, marks)
  const given = input
  const text = (key: string, style: Style = T2) => rowsOf(str(given, key), style, marks.notes)
  let kinds: Record<string, Kind>
  let rows: PageRow[]
  switch (tool) {
    case "Bash":
    case "PowerShell": {
      const description = str(given, "description")
      kinds = { command: "string", description: "string" }
      // A command has no final newline to note: only its line endings.
      const notes = textNotes(str(given, "command"), "the command", false)
      rows = [...notes, ...text("command", T1), ...(description ? [{ text: "" }, ...text("description", T3)] : [])]
      break
    }
    case "Edit": {
      const path = str(given, "file_path")
      kinds = { file_path: "string", old_string: "string", new_string: "string", replace_all: "boolean" }
      rows = [{ text: path + (given.replace_all === true ? "   (replace all)" : ""), style: T1 }, { text: "" }, ...diff([given], absolute(path, cwd), starts, false, marks)]
      break
    }
    case "MultiEdit": {
      const path = str(given, "file_path")
      kinds = { file_path: "string", edits: "array" }
      rows = [{ text: path, style: T1 }, { text: "" }, ...diff(Array.isArray(given.edits) ? given.edits : [], absolute(path, cwd), starts, true, marks)]
      break
    }
    case "Write": {
      const content = str(given, "content")
      kinds = { file_path: "string", content: "string" }
      rows = [{ text: str(given, "file_path"), style: T1 }, ...textNotes(content), { text: "" }, ...text("content")]
      break
    }
    case "NotebookEdit":
      kinds = { notebook_path: "string", new_source: "string" }
      rows = [{ text: str(given, "notebook_path"), style: T1 }, ...textNotes(str(given, "new_source"), "the new source", "present"), { text: "" }, ...text("new_source")]
      break
    case "ExitPlanMode":
      kinds = { plan: "string" }
      rows = text("plan", T1)
      break
    default:
      return jsonRows(given, T1, marks)
  }
  return [...rows, ...others(given, drawnKeys(given, kinds), rows, marks)]
}

/** The title a tool's page has: its verb and what it works on, as the server's view says. */
function titleOf(tool: string, view: ToolView | undefined): string {
  const t = toolView(tool, view)
  return t.target ? `${t.verb} ${t.target}` : t.verb
}

/**
 * An approval's whole input, as the server sent it; first, when H7 cut
 * it, a row that says so. The input is the agent's: only when the server
 * cut it are its cut notes marked.
 */
export function approvalPage(card: Approval, cwd: string): Pager {
  const head: PageRow[] = card.cut
    ? [{ text: "this input was too large to send whole: what follows is not all of it. The agent gets the whole input if you allow it.", mark: "h7" }, { text: "" }]
    : []
  const input = inputRows(card.tool, card.input, cwd, "file", card.cut ? { notes: true, stub: true } : NO_MARKS)
  // What draws as nothing, or as something else, is drawn as an escape: a row first says how many.
  let unseen = 0
  for (const row of input) unseen += revealed(row.text, row.lead).length
  const what =
    unseen === 1
      ? "1 character that does not show (a tab, a space at a line's end, control, bidi, zero-width or other invisible character) is"
      : `${unseen} characters that do not show (tabs, spaces at a line's end, controls, bidi, zero-width or other invisible characters) are`
  const told: PageRow[] = unseen > 0 ? [note(`${what} drawn as escapes like \\t, \\r, <U+202E>`), { text: "" }] : []
  const pager = new Pager(titleOf(card.tool, card.view), [...head, ...told, ...input])
  pager.reveal = true
  pager.card = card
  pager.tag = "approval"
  return pager
}

/**
 * A tool's whole input and output: what an open tool shows, without H7's
 * cut. `steps`: left and right go to the tools before and after it. While
 * it runs, the output is what is kept of it, and a row says what is not.
 */
export function toolPage(tool: Tool, cwd: string, steps = false): Pager {
  // All of the output, its blank lines and spaces at the end too.
  const output = tool.result ? stripAnsi(tool.result.output).replace(/\r/g, "") : ""
  // A finished edit starts where the card found it, else where the output's
  // numbers say. One that did not finish, nowhere known: the file now is
  // not the file it saw.
  const input = tool.input as Input | null
  const edits = tool.name === "Edit" ? [input] : tool.name === "MultiEdit" ? input?.edits : undefined
  // A failed edit changed nothing: where it would have started is not known.
  const starts = tool.result && !tool.result.isError && Array.isArray(edits) ? (tool.starts ?? edits.map((e) => knownStart("", str(e, "new_string"), output))) : []
  const dropped: PageRow[] = !tool.result && tool.liveCut
    ? [{ text: `${tool.liveCut} earlier lines are not kept while it runs${running(tool) ? ": all of it shows here when it ends" : ", and it ended without its output"}`, mark: "h7" }]
    : []
  const rows: PageRow[] = [
    { text: "input", style: HEAD },
    ...(tool.draft ? [{ text: "this may be an earlier draft: the input it was asked about was too large to send whole", mark: "h7" as const }] : []),
    // The input is the agent's: only the server's own note, at the end of a string it cut, is marked.
    ...inputRows(tool.name, tool.input, cwd, starts, { notes: true, stub: false }),
    { text: "" },
    { text: tool.result?.isError ? "output (failed)" : tool.result ? "output" : "output so far", style: HEAD },
    ...dropped,
    ...outputRows(tool.result ? lines(output) : (tool.live ?? []).map(stripAnsi), tool.result?.isError ? { fg: "err" } : T2, serverCut(tool.result?.output), tool.result ? undefined : tool.liveNotes),
  ]
  return new Pager(titleOf(tool.name, tool.view), rows, steps)
}

/** A row's own text, whole: what ctrl+o shows of a focused row that is not a tool, whatever a plugin drew over it. */
export function textPage(title: string, text: string): Pager {
  return new Pager(title, lines(text).map((t) => ({ text: t, style: T1 })))
}

/**
 * Output rows: the CLI's cut notes marked as its, and the server's as
 * H7's: the last when it cut the output, and while it runs each of `notes`.
 */
function outputRows(output: string[], style: Style, cut: boolean, notes?: boolean[]): PageRow[] {
  const rows: PageRow[] = output.map((text, i) => ({ text, style, mark: notes?.[i] ? "h7" : markOf(text) === "upstream" ? "upstream" : undefined }))
  if (cut && rows.length > 0) rows[rows.length - 1]!.mark = "h7"
  return rows
}
