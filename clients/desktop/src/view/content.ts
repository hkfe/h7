// Markdown, Code and Diff in a view: read from the props here, drawn by
// `ui/view` with what the transcript draws them with. A link in them is
// text: no address from a plugin is opened.

import { cells, num } from "./layout"
import { oneRow } from "./text"
import type { Body, Row } from "./tools"

export const CONTENT: readonly string[] = ["Markdown", "Code", "Diff"]

export type Content =
  | { kind: "markdown"; text: string }
  /** `start`: the number of the first line, when lines are numbered. */
  | { kind: "code"; text: string; language?: string; start?: number }
  /** A unified diff, of file `path`; `context`: the most unchanged lines around a change. */
  | { kind: "diff"; patch: string; path?: string; context?: number }

/** The most lines of a Code or Diff that are drawn; `Body.hidden` says how many are not. */
export const MAX_LINES = 1000

/** The unchanged lines kept around a change, when a Diff does not say. */
const CONTEXT = 3

type Props = Record<string, unknown>

const text = (v: unknown): string => (typeof v === "string" ? v : "")

/** What each props object was read as: the same object as long as nothing changed, so that nothing is drawn again. */
const read = new WeakMap<Props, Content>()

/** What component `t` with props `p` shows; `undefined` for another component. The same object for the same `p`. */
export function contentOf(t: string, p: Props): Content | undefined {
  if (!CONTENT.includes(t)) return undefined
  const known = read.get(p)
  const kind = t.toLowerCase() as Content["kind"]
  if (known?.kind === kind) return known
  const content = contentIn(kind, p)
  read.set(p, content)
  return content
}

function contentIn(kind: Content["kind"], p: Props): Content {
  switch (kind) {
    case "markdown":
      return { kind, text: text(p.text) }
    case "code": {
      const out: Content = { kind, text: text(p.text) }
      const language = text(p.language).toLowerCase()
      if (language) out.language = language
      if (p.line_numbers === true) out.start = Math.floor(num(p.start_line) ?? 1)
      return out
    }
    case "diff": {
      const out: Content = { kind, patch: text(p.patch) }
      const path = oneRow(text(p.path))
      if (path) out.path = path
      if (typeof p.context === "number") out.context = cells(p.context)
      return out
    }
  }
}

const bodies = new WeakMap<Content, Body>()

/** A Code's or Diff's rows, as those under a tool: for `BodyRow` of ui/body. A Code's `n` is there only when lines are numbered. */
export function bodyOf(content: Exclude<Content, { kind: "markdown" }>): Body {
  let body = bodies.get(content)
  if (!body) {
    const rows = content.kind === "code" ? codeRows(content) : diffRows(content.patch, content.context ?? CONTEXT)
    body = { kind: content.kind === "code" ? "lines" : "diff", rows: rows.slice(0, MAX_LINES), hidden: Math.max(0, rows.length - MAX_LINES), hiddenAt: "end" }
    bodies.set(content, body)
  }
  return body
}

function codeRows({ text, start }: { text: string; start?: number }): Row[] {
  return text
    .replace(/\r/g, "")
    .split("\n")
    .map((line, i) => (start === undefined ? { text: oneRow(line) } : { n: start + i, text: oneRow(line) }))
}

// Diff, as the TUI's view/content reads it.

/** One line of a diff: its number is the old one for a removed line, else the new. */
interface DiffLine {
  sign: "-" | "+" | " "
  n: number
  text: string
}

const HUNK = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/
const HEADER = /^(diff |index |--- |\+\+\+ |new file|deleted file|similarity|rename |old mode|new mode|Binary |\\)/

/** Counts a hunk's lines, from its first old and new number. */
function counter(old: number, now: number) {
  const lines: DiffLine[] = []
  const add = (raw: string): DiffLine["sign"] => {
    const sign = raw[0] === "+" || raw[0] === "-" ? raw[0] : " "
    // An empty line of context may come without its space.
    const text = oneRow(sign !== " " || raw[0] === " " ? raw.slice(1) : raw)
    lines.push({ sign, n: sign === "-" ? old : now, text })
    if (sign !== "+") old++
    if (sign !== "-") now++
    return sign
  }
  return { lines, add }
}

/**
 * A patch's hunks. Each takes as many old and new lines as its header
 * counts (a missing count is 1); what is outside a hunk (file headers, a
 * trailer) is not drawn. A patch with no hunk header is drawn whole,
 * numbered from 1.
 */
function hunksOf(patch: string): DiffLine[][] {
  const raws = patch.replace(/\r/g, "").split("\n")
  if (!raws.some((raw) => HUNK.test(raw))) {
    const { lines, add } = counter(1, 1)
    for (const raw of raws) if (!HEADER.test(raw)) add(raw)
    // A patch that ends in a newline leaves an empty line of context.
    const last = lines.at(-1)
    if (last?.sign === " " && last.text === "") lines.pop()
    return lines.length > 0 ? [lines] : []
  }
  const hunks: DiffLine[][] = []
  let add: ReturnType<typeof counter>["add"] | undefined
  let [old, now] = [0, 0]
  for (const raw of raws) {
    const head = HUNK.exec(raw)
    if (head) {
      old = Number(head[2] ?? 1)
      now = Number(head[4] ?? 1)
      const hunk = counter(Number(head[1]), Number(head[3]))
      add = hunk.add
      hunks.push(hunk.lines)
    } else if (add && (old > 0 || now > 0) && !raw.startsWith("\\")) {
      const sign = add(raw)
      if (sign !== "+") old--
      if (sign !== "-") now--
    }
  }
  return hunks.filter((lines) => lines.length > 0)
}

/** A patch's rows: context further than `context` lines from a change is left out, with a `…` where parts are apart. */
function diffRows(patch: string, context: number): Row[] {
  const rows: Row[] = []
  for (const hunk of hunksOf(patch)) {
    // How far each line is from a change: from the one before it, then from the one after.
    const far = hunk.map(() => Infinity)
    const pass = (at: number[]) => {
      let away = Infinity
      for (const i of at) far[i] = Math.min(far[i]!, (away = hunk[i]!.sign === " " ? away + 1 : 0))
    }
    const at = [...hunk.keys()]
    pass(at)
    pass(at.reverse())
    let apart = rows.length > 0
    for (const [i, line] of hunk.entries()) {
      // A hunk without a change is all context, and kept.
      if (far[i]! > context && far[i] !== Infinity) {
        apart = true
        continue
      }
      if (apart && rows.length > 0) rows.push({ text: "…", note: true })
      apart = false
      rows.push(line)
    }
  }
  return rows
}
