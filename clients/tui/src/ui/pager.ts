// The pager: one full-window view for everything that is too long to
// show where it is, an approval's input, a tool's whole input and
// output, a diff. Every line is numbered and wrapped, never cut at the
// edge, and a long line's every screen row can be scrolled to. `/`
// searches, `n` and `N` go to the next and previous hit, `c` copies it
// all, `q` or esc closes it. Opened on a tool with alt+o, left and right
// go to the tools before and after it.
//
// Where text was cut before it came here, the row says by whom: `[h7 cut]`
// where H7 cut it to fit, `[cut upstream]` where the CLI did.
//
//  Run seq 420                                        lines 411-420 of 420
//  411  line 411
//  ...
//  420  line 420
//  ↑↓ pgup pgdn home end · / search · n next · c copy · q close

import type { Key } from "../input/key"
import type { Card } from "../state/app"
import { type Line, type Style, fill, span, width, wrap } from "../view/text"
import { type Mark, type Tool, absolute, markOf, startLine, stripAnsi, taskResult, toolVerb } from "../view/tools"

export { type Mark, markOf }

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

/** One row of a page: its text, how it is drawn, and a mark when it says text was cut. */
export interface PageRow {
  text: string
  style?: Style
  mark?: Mark
}

const lines = (value: unknown): string[] =>
  typeof value === "string" && value.length > 0 ? value.replace(/\r/g, "").replace(/\n$/, "").split("\n") : []

const rowsOf = (text: string, style: Style = T2): PageRow[] => lines(text).map((t) => ({ text: t, style }))

/** The rows as the screen shows them at one width: each screen row, and the row it is part of. */
interface Layout {
  columns: number
  query: string
  lines: Line[]
  /** The page row each screen row is part of. */
  owner: number[]
  /** The first screen row of each page row. */
  first: number[]
}

export class Pager {
  /** The first screen row shown: a long row wraps to several, each reachable. */
  top = 0
  /** What is searched for, and the hit shown; `typing` while `/` is open. */
  query = ""
  typing: string | undefined
  /** An approval's page: the request it shows, so the app can say when it is gone. */
  card: string | undefined
  /** After the title, never cut off by it: `approval`, `no longer waiting`. */
  tag: string | undefined
  private hit = -1
  /** End was pressed: the last row stays at the bottom whatever the size. */
  private atEnd = false
  /** The size it was last drawn at: the keys page and stop by it. */
  private size = { columns: 80, rows: 24 }
  private layout: Layout | undefined

  readonly rows: PageRow[]

  /** `steps`: left and right go to the tool before and after. */
  constructor(
    public title: string,
    rows: PageRow[],
    readonly steps = false,
  ) {
    this.rows = rows.map((r) => ({ ...r, mark: r.mark ?? markOf(r.text) }))
  }

  /** All of it, as text: what `c` copies. */
  text(): string {
    return this.rows.map((r) => r.text).join("\n")
  }

  /** The rows that hold the query. */
  hits(): number[] {
    const q = this.query.toLowerCase()
    if (!q) return []
    return this.rows.flatMap((r, i) => (r.text.toLowerCase().includes(q) ? [i] : []))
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
      } else if (k.name === "backspace") this.typing = this.typing.slice(0, -1)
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

  /** Pasted text: into the search being typed, as one line; else nothing. */
  paste(text: string) {
    if (this.typing !== undefined) this.typing += text.replace(/\r\n?|\n/g, " ").replace(/\p{Cc}/gu, "")
  }

  /** To the next (or previous) hit, round the end. */
  private next(step: 1 | -1) {
    const hits = this.hits()
    if (hits.length === 0) return
    const layout = this.lay()
    if (this.hit < 0) {
      // The first hit from the row on top.
      const top = layout.owner[this.top] ?? 0
      const at = hits.findIndex((h) => h >= top)
      this.hit = step === 1 ? (at < 0 ? 0 : at) : (at <= 0 ? hits.length : at) - 1
    } else this.hit = (this.hit + step + hits.length) % hits.length
    // The screen row the hit is on, though a long row wraps it far down.
    const row = hits[this.hit]!
    const from = layout.first[row]!
    const to = layout.first[row + 1] ?? layout.lines.length
    let at = from
    for (let i = from; i < to; i++) {
      if (layout.lines[i]!.some((s) => s.style === HIT)) {
        at = i
        break
      }
    }
    this.scrollTo(Math.max(0, at - 2))
  }

  /** The text column's width, and the gutter's. */
  private widths(columns: number): { gutter: number; text: number } {
    const gutter = Math.max(3, String(this.rows.length).length)
    return { gutter, text: Math.max(4, columns - gutter - 2) }
  }

  /** Row `i` as screen rows: numbered, its mark first, wrapped. */
  private draw(i: number, columns: number): Line[] {
    const row = this.rows[i]!
    const { gutter, text } = this.widths(columns)
    const body: Line = [...(row.mark ? [span(MARK_LABEL[row.mark], MARK_STYLE[row.mark])] : []), ...this.highlight(row)]
    const wrapped = wrap(body, text)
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
    const layout: Layout = { columns, query: this.query, lines: [], owner: [], first: [] }
    for (let i = 0; i < this.rows.length; i++) {
      layout.first.push(layout.lines.length)
      for (const line of this.draw(i, columns)) {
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

  /** The row's text, with what is searched for lit. */
  private highlight(row: PageRow): Line {
    const style = row.mark ? (row.mark === "h7" ? ACC : T2) : (row.style ?? T2)
    const q = this.query.toLowerCase()
    if (!q || !row.text.toLowerCase().includes(q)) return [span(row.text.replace(/\t/g, "    "), style)]
    const out: Line = []
    const lower = row.text.toLowerCase()
    let from = 0
    for (let at = lower.indexOf(q); at >= 0; at = lower.indexOf(q, at + q.length)) {
      if (at > from) out.push(span(row.text.slice(from, at), style))
      out.push(span(row.text.slice(at, at + q.length), HIT))
      from = at + q.length
    }
    if (from < row.text.length) out.push(span(row.text.slice(from), style))
    return out
  }

  /** The highest `top` that still fills the screen: the last screen row at the bottom. */
  private maxTop(): number {
    return Math.max(0, this.lay().lines.length - Math.max(1, this.size.rows - 2))
  }

  private scrollTo(top: number) {
    const max = this.maxTop()
    this.top = Math.max(0, Math.min(top, max))
    this.atEnd = top >= max
  }

  /** The whole window, `columns` by `rows`: the title, the rows, the keys. */
  view(columns: number, rows: number): Line[] {
    this.size = { columns, rows }
    const layout = this.lay()
    const max = this.maxTop()
    this.top = this.atEnd ? max : Math.max(0, Math.min(this.top, max))
    const height = Math.max(1, rows - 2)
    const body = layout.lines.slice(this.top, this.top + height)
    const first = layout.owner[this.top] ?? 0
    const last = layout.owner[this.top + body.length - 1] ?? first
    while (body.length < height) body.push([])
    const total = this.rows.length
    const where = total === 0 ? "empty" : `lines ${first + 1}-${last + 1} of ${total}`
    const tag = this.tag ? ` · ${this.tag}` : ""
    const room = Math.max(0, columns - width(where) - width(tag) - 2)
    const name = width(this.title) > room ? `${[...this.title].slice(0, Math.max(0, room - 1)).join("")}…` : this.title
    const title = `${name}${tag}`
    const head = fill([span(title, ACCB), span(" ".repeat(Math.max(1, columns - width(title) - width(where))), T3), span(where, T3)], columns)
    return [head, ...body.map((l) => fill(l, columns)), fill(this.footer(), columns)]
  }

  /** The keys, or the search being typed. */
  private footer(): Line {
    if (this.typing !== undefined) return [span("/", ACCB), span(this.typing, T1), span("   enter find · esc cancel", T3)]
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

  /** Where the cursor goes: after the search being typed. */
  cursor(rows: number): [number, number] | undefined {
    return this.typing === undefined ? undefined : [1 + width(this.typing), rows - 1]
  }
}

const str = (input: unknown, key: string) => {
  const value = (input as Input | null)?.[key]
  return typeof value === "string" ? value : ""
}

/** What changes in an edit that its lines do not show: the line endings, the last newline. */
function endings(old: string, fresh: string): PageRow[] {
  if (!old || !fresh) return []
  const out: PageRow[] = []
  // The text's own line ending, else its final one's; none when it has no line break.
  const last = (t: string) => (t.endsWith("\r\n") ? "CRLF" : t.endsWith("\n") ? "LF" : undefined)
  const kind = (t: string) => {
    const body = t.replace(/\r?\n$/, "")
    return body.includes("\n") ? (body.includes("\r\n") ? "CRLF" : "LF") : last(t)
  }
  const [from, to] = [kind(old), kind(fresh)]
  if (from && to && from !== to) out.push({ text: `line endings change from ${from} to ${to}`, style: T3 })
  if (!last(old) !== !last(fresh)) out.push({ text: last(old) ? "the final newline is removed" : "a final newline is added", style: T3 })
  return out
}

/**
 * An edit's rows: each removed line, then each added one, signed. `starts`
 * are where a finished edit's parts start; before it runs, an edit starts
 * where its old text is in the file.
 */
function diff(edits: Input[], path: string, starts?: number[]): PageRow[] {
  const out: PageRow[] = []
  edits.forEach((edit, i) => {
    if (i > 0) out.push({ text: "" })
    const old = str(edit, "old_string")
    const fresh = str(edit, "new_string")
    const start = starts?.[i] ?? (path ? startLine(path, old) : 1)
    out.push({ text: `@@ line ${start}`, style: HEAD })
    out.push(...endings(old, fresh))
    for (const l of lines(old)) out.push({ text: `- ${l}`, style: { fg: "del_fg" } })
    for (const l of lines(fresh)) out.push({ text: `+ ${l}`, style: { fg: "add_fg" } })
  })
  return out
}

/** The input's keys a branch did not draw, as JSON: nothing the tool was given is left out. */
function others(input: Input, drawn: string[], before: PageRow[]): PageRow[] {
  const left = Object.entries(input).filter(([k]) => !drawn.includes(k))
  if (left.length === 0) return []
  return [...(before.length > 0 ? [{ text: "" }] : []), ...rowsOf(JSON.stringify(Object.fromEntries(left), null, 2), T1)]
}

/** What a tool was asked to do, whole: a command, a diff, a file, and the rest of its input as JSON. */
function inputRows(tool: string, input: unknown, cwd: string, starts?: number[]): PageRow[] {
  if (typeof input === "string") return rowsOf(input, T1)
  if (input === null || typeof input !== "object" || Array.isArray(input)) return rowsOf(JSON.stringify(input ?? {}, null, 2), T1)
  const given = input as Input
  let drawn: string[]
  let rows: PageRow[]
  switch (tool) {
    case "Bash":
    case "PowerShell": {
      const description = str(given, "description")
      drawn = ["command", "description"]
      rows = [...rowsOf(str(given, "command"), T1), ...(description ? [{ text: "" }, { text: description, style: T3 }] : [])]
      break
    }
    case "Edit":
    case "MultiEdit": {
      const edits = tool === "Edit" ? [given] : Array.isArray(given.edits) ? (given.edits as Input[]) : []
      const path = str(given, "file_path")
      const all = tool === "Edit" && given.replace_all === true
      drawn = tool === "Edit" ? ["file_path", "old_string", "new_string", "replace_all"] : ["file_path", "edits"]
      rows = [{ text: path + (all ? "   (replace all)" : ""), style: T1 }, { text: "" }, ...diff(edits, absolute(path, cwd), starts)]
      break
    }
    case "Write":
      drawn = ["file_path", "content"]
      rows = [{ text: str(given, "file_path"), style: T1 }, { text: "" }, ...rowsOf(str(given, "content"))]
      break
    case "NotebookEdit":
      drawn = ["notebook_path", "new_source"]
      rows = [{ text: str(given, "notebook_path"), style: T1 }, { text: "" }, ...rowsOf(str(given, "new_source"))]
      break
    case "ExitPlanMode":
      drawn = ["plan"]
      rows = rowsOf(str(given, "plan"), T1)
      break
    default:
      return rowsOf(JSON.stringify(given, null, 2), T1)
  }
  return [...rows, ...others(given, drawn, rows)]
}

/** The title a tool's page has: its verb and what it works on. */
function titleOf(tool: string, input: unknown, cwd: string): string {
  const t = toolVerb(tool, input, cwd)
  return t.target ? `${t.verb} ${t.target}` : t.verb
}

/** An approval's whole input, as the server sent it; first, when H7 cut it, a row that says so. */
export function approvalPage(card: Approval, cwd: string): Pager {
  const note: PageRow[] = card.cut
    ? [{ text: "[h7 cut] this input was too large to send whole: what follows is not all of it. Claude gets the whole input if you allow it.", mark: "h7" }, { text: "" }]
    : []
  const pager = new Pager(titleOf(card.tool, card.input, cwd), [...note, ...inputRows(card.tool, card.input, cwd)])
  pager.card = card.requestId
  pager.tag = "approval"
  return pager
}

/**
 * A tool's whole input and output: what an open tool shows, without H7's
 * cut. `steps`: left and right go to the tools before and after it.
 */
export function toolPage(tool: Tool, cwd: string, steps = false): Pager {
  const output = tool.result ? stripAnsi(tool.result.output).replace(/\r/g, "").trimEnd() : (tool.live ?? []).map(stripAnsi).join("\n")
  const said = tool.name === "Task" || tool.name === "Agent" ? taskResult(output).text : output
  // A finished edit starts where the card found it, else where the output's numbers say.
  const input = tool.input as Input | null
  const edits = tool.name === "Edit" ? [input] : tool.name === "MultiEdit" ? input?.edits : undefined
  const starts = tool.result && Array.isArray(edits) ? (tool.starts ?? edits.map((e) => startLine("", str(e, "new_string"), output))) : undefined
  const rows: PageRow[] = [
    { text: "input", style: HEAD },
    ...inputRows(tool.name, tool.input, cwd, starts),
    { text: "" },
    { text: tool.result?.isError ? "output (failed)" : tool.result ? "output" : "output so far", style: HEAD },
    ...rowsOf(said, tool.result?.isError ? { fg: "err" } : T2),
  ]
  return new Pager(titleOf(tool.name, tool.input, cwd), rows, steps)
}
