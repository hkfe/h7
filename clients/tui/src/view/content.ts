// Components wave C, content: Markdown, Code and Diff (design §6.2),
// drawn with the TUI's own renderers, so a plugin's text looks as the
// transcript's does. `./node` lays them out; here they become rows.
//
// - Markdown: `text`, as an answer is drawn (`./markdown`).
// - Code: `text` with syntax colours by `language`; `line_numbers` from
//   `start_line` (default 1). A line wider than the view ends in `…`.
// - Diff: `patch`, a unified diff, drawn as an edit's diff is
//   (`./tools`): removed lines on red, added on green, numbered from their
//   hunk. Context further than `context` lines (default 3) from a change
//   is cut, with a `…` row between the parts kept. `path` goes over it.

import { codeLine, markdownLines } from "./markdown"
import { type Line, clip, oneRow, plain, span, width } from "./text"
import { diffRow } from "./tools"

/** The content components. */
export const CONTENT: readonly string[] = ["Markdown", "Code", "Diff"]

/** The widest a Markdown wants to be: a reading width. */
export const MARKDOWN_WIDTH = 80

type Props = Record<string, unknown>

const num = (v: unknown): number | undefined => (typeof v === "number" && Number.isFinite(v) ? v : undefined)
const str = (v: unknown): string => (typeof v === "string" ? v : "")

/** `line` cut to `w`, ending in `…` when it was wider. */
function cutLine(line: Line, w: number): Line {
  if (w <= 0) return []
  if (width(oneRow(plain(line))) <= w) return clip(line, w)
  return [...clip(line, w - 1), span("…", { fg: "t3" })]
}

/** The rows of content component `t`, `w` wide, at most `most` of them. */
export function contentRows(t: string, p: Props, w: number, most: number): Line[] {
  if (most <= 0) return []
  switch (t) {
    case "Markdown":
      return markdownLines(str(p.text), Math.max(1, w))
        .slice(0, most)
        .map((l) => clip(l, w))
    case "Code":
      return codeRows(p, most).map((l) => cutLine(l, w))
    case "Diff":
      return diffRows(p, w, most)
    default:
      return []
  }
}

/** The columns content component `t` wants. */
export function measureContent(t: string, p: Props): number {
  const widest = (rows: Line[]) => Math.max(0, ...rows.map((l) => width(oneRow(plain(l)))))
  switch (t) {
    case "Markdown":
      return Math.min(MARKDOWN_WIDTH, widest(markdownLines(str(p.text), MARKDOWN_WIDTH)))
    case "Code":
      return widest(codeRows(p, Number.POSITIVE_INFINITY))
    case "Diff": {
      const { rows, numbers } = diffParts(p)
      const path = str(p.path) ? width(oneRow(str(p.path))) : 0
      return Math.max(path, ...rows.map((r) => (r === GAP ? 0 : numbers + 4 + width(oneRow(r.text.replace(/\t/g, "    "))))))
    }
    default:
      return 0
  }
}

// Code

/** A Code's lines with their colours and numbers, uncut; at most `most`. */
function codeRows(p: Props, most: number): Line[] {
  const lines = str(p.text).replace(/\r/g, "").split("\n")
  const lang = str(p.language).toLowerCase()
  const start = Math.floor(num(p.start_line) ?? 1)
  const numbers = String(start + lines.length - 1).length
  return lines.slice(0, most).map((raw, i) => {
    const code = codeLine(raw, lang)
    return p.line_numbers === true ? [span(String(start + i).padStart(numbers), { fg: "lnum" }), span("  "), ...code] : code
  })
}

// Diff

/** One line of a diff: its sign, its number (old for a removed line, else new) and its text. */
interface DiffLine {
  sign: "-" | "+" | " "
  n: number
  text: string
}

/** Where kept parts of a diff are apart. */
const GAP = "gap" as const

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/

/** A patch's hunks, as lines; lines before any hunk header are numbered from 1. */
function hunksOf(patch: string): DiffLine[][] {
  const hunks: DiffLine[][] = []
  let hunk: DiffLine[] | undefined
  let old = 1
  let now = 1
  for (const raw of patch.replace(/\r/g, "").split("\n")) {
    const head = HUNK.exec(raw)
    if (head) {
      old = Number(head[1])
      now = Number(head[2])
      hunks.push((hunk = []))
      continue
    }
    // A file's headers, before its first hunk; a `diff ` line starts the
    // next file of a multi-file patch, and its headers again.
    if (raw.startsWith("diff ")) {
      hunk = undefined
      continue
    }
    if (!hunk && /^(diff |index |--- |\+\+\+ |new file|deleted file|similarity|rename |old mode|new mode|Binary )/.test(raw)) continue
    if (raw.startsWith("\\")) continue
    const sign = raw[0] === "+" || raw[0] === "-" ? raw[0] : " "
    if (!hunk) hunks.push((hunk = []))
    const text = raw[0] === "+" || raw[0] === "-" || raw[0] === " " ? raw.slice(1) : raw
    if (sign === "-") hunk.push({ sign, n: old++, text })
    else if (sign === "+") hunk.push({ sign, n: now++, text })
    else hunk.push({ sign, n: (old++, now++), text })
  }
  // A patch that ends in a newline leaves an empty context line.
  const last = hunks.at(-1)
  if (last && last.at(-1)?.sign === " " && last.at(-1)?.text === "") last.pop()
  return hunks.filter((h) => h.length > 0)
}

/** A patch's rows to draw, with context cut and gaps marked, and the cells its numbers take. */
function diffParts(p: Props): { rows: (DiffLine | typeof GAP)[]; numbers: number } {
  const context = Math.max(0, Math.floor(num(p.context) ?? 3))
  const rows: (DiffLine | typeof GAP)[] = []
  for (const hunk of hunksOf(str(p.patch))) {
    const changes = hunk.flatMap((l, i) => (l.sign === " " ? [] : [i]))
    let skipped = rows.length > 0
    hunk.forEach((line, i) => {
      const near = line.sign !== " " || changes.length === 0 || changes.some((c) => Math.abs(c - i) <= context)
      if (!near) {
        skipped = true
        return
      }
      if (skipped && rows.length > 0 && rows.at(-1) !== GAP) rows.push(GAP)
      skipped = false
      rows.push(line)
    })
  }
  const numbers = Math.max(3, ...rows.map((r) => (r === GAP ? 0 : String(r.n).length)))
  return { rows, numbers }
}

function diffRows(p: Props, w: number, most: number): Line[] {
  const { rows, numbers } = diffParts(p)
  const out: Line[] = []
  const path = str(p.path)
  if (path) out.push(cutLine([span(oneRow(path), { fg: "t1", bold: true })], w))
  for (const row of rows) {
    if (out.length >= most) break
    out.push(row === GAP ? cutLine([span(`${" ".repeat(numbers - 1)}…`, { fg: "t3" })], w) : diffRow(row.n, row.sign, oneRow(row.text), w, numbers))
  }
  return out.slice(0, most).map((l) => clip(l, w))
}
