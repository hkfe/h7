// A frame of the TUI as a grid of cells, and the `.snap` text it is kept
// as (format version 1, see devtools/h7-snap/src/grid.rs: both sides read
// and write the same bytes, checked on devtools/h7-snap/tests/corpus).

import { type RGBA, TextAttributes } from "@opentui/core"
import type { TestRendererSetup } from "@opentui/core/testing"

import { graphemes, width } from "../src/view/text"

/** The foreground of a cell the theme gives none (the terminal's). */
export const DEFAULT_FG = "#cccccc"

export interface SnapCell {
  /** One grapheme; "" for the second cell of a wide one. */
  text: string
  fg: string
  bg?: string
  /** Attribute letters in alphabetical order (see LETTERS). */
  attrs: string
}

export interface SnapFrame {
  cols: number
  rows: number
  cells: SnapCell[][]
  /** [row, col], if the cursor shows. */
  cursor?: [number, number]
}

/** A rectangle of cells left out of comparisons. */
export interface Mask {
  row: number
  col: number
  rows: number
  cols: number
}

/** Attribute letters and opentui's bits, by name (never by value). */
const LETTERS: [string, number][] = [
  ["b", TextAttributes.BOLD],
  ["d", TextAttributes.DIM],
  ["h", TextAttributes.HIDDEN],
  ["i", TextAttributes.ITALIC],
  ["k", TextAttributes.BLINK],
  ["r", TextAttributes.INVERSE],
  ["s", TextAttributes.STRIKETHROUGH],
  ["u", TextAttributes.UNDERLINE],
]

export function letters(attributes: number): string {
  return LETTERS.filter(([, bit]) => (attributes & bit) !== 0)
    .map(([l]) => l)
    .join("")
}

const hex = (c: RGBA) =>
  `#${c
    .toInts()
    .slice(0, 3)
    .map((n) => n.toString(16).padStart(2, "0"))
    .join("")}`

const blank = (): SnapCell => ({ text: " ", fg: DEFAULT_FG, attrs: "" })

/** The frame the test renderer shows now, cell by cell. */
export function captureGrid(setup: TestRendererSetup): SnapFrame {
  const frame = setup.captureSpans()
  const cols = frame.cols
  const cells = frame.lines.slice(0, frame.rows).map((line) => {
    const row: SnapCell[] = []
    for (const s of line.spans) {
      const fg = s.fg.intent === "default" ? DEFAULT_FG : hex(s.fg)
      const bg = s.bg.intent === "default" ? undefined : hex(s.bg)
      const attrs = letters(s.attributes)
      for (const g of graphemes(s.text)) {
        row.push({ text: g, fg, bg, attrs })
        for (let k = 1; k < width(g); k++) row.push({ text: "", fg, bg, attrs })
      }
    }
    while (row.length < cols) row.push(blank())
    return row.slice(0, cols)
  })
  while (cells.length < frame.rows) cells.push(Array.from({ length: cols }, blank))
  const state = setup.renderer.getCursorState()
  // The renderer counts from 1 (window.tsx places it so).
  const cursor: [number, number] | undefined = state.visible ? [state.y - 1, state.x - 1] : undefined
  const inside = cursor && cursor[0] >= 0 && cursor[0] < frame.rows && cursor[1] >= 0 && cursor[1] < cols
  return { cols, rows: frame.rows, cells, cursor: inside ? cursor : undefined }
}

const masked = (masks: Mask[], row: number, col: number) =>
  masks.some((m) => row >= m.row && row < m.row + m.rows && col >= m.col && col < m.col + m.cols)

/** The frame as compared: masked cells and orphan halves of wide cells
 * are blanks, and a space that draws nothing has the default colour. */
export function normalize(frame: SnapFrame, masks: Mask[]): SnapCell[][] {
  return frame.cells.map((row, r) =>
    row.map((cell, c) => {
      if (masked(masks, r, c)) return blank()
      if (cell.text === "") {
        const lead = c > 0 && row[c - 1]!.text !== "" && !masked(masks, r, c - 1)
        return lead ? { ...cell } : blank()
      }
      if (cell.text === " " && !/[urs]/.test(cell.attrs)) return { ...cell, fg: DEFAULT_FG }
      return { ...cell }
    }),
  )
}

const styleKey = (c: SnapCell) => `${c.fg} ${c.bg ?? "-"} ${c.attrs}`

/** The `.snap` text of a frame. */
export function writeSnap(scene: string, frame: SnapFrame, masks: Mask[] = []): string {
  const cells = normalize(frame, masks)
  const out: string[] = ["h7-snap 1", `scene ${scene}`, `size ${frame.cols}x${frame.rows}`]
  out.push(frame.cursor ? `cursor ${frame.cursor[0]} ${frame.cursor[1]}` : "cursor none")
  for (const m of masks) out.push(`mask ${m.row} ${m.col} ${m.rows} ${m.cols}`)
  const index = new Map<string, number>()
  out.push("palette")
  for (const row of cells) {
    for (const c of row) {
      const key = styleKey(c)
      if (index.has(key)) continue
      index.set(key, index.size)
      out.push(`  ${index.size - 1} fg=${c.fg} bg=${c.bg ?? "-"} a=${c.attrs}`)
    }
  }
  out.push("text")
  const wide: string[] = []
  cells.forEach((row, r) => {
    out.push(`|${row.map((c) => c.text).join("")}|`)
    const here: number[] = []
    for (let c = 0; c + 1 < row.length; c++) if (row[c]!.text !== "" && row[c + 1]!.text === "") here.push(c)
    if (here.length) wide.push(`  ${r}: ${here.join(" ")}`)
  })
  out.push("wide", ...wide, "style")
  cells.forEach((row, r) => {
    const runs: string[] = []
    for (let c = 0; c < row.length; ) {
      const key = styleKey(row[c]!)
      let end = c + 1
      while (end < row.length && styleKey(row[end]!) === key) end++
      runs.push(`${index.get(key)}*${end - c}`)
      c = end
    }
    out.push(`  ${r}: ${runs.join(" ")}`)
  })
  return `${out.join("\n")}\n`
}

/** Reads a `.snap` file back into a frame and its masks (for tests and
 * the corpus check; the comparing is done by h7-snap). */
export function parseSnap(text: string): { scene: string; frame: SnapFrame; masks: Mask[] } {
  const lines = text.replace(/\r\n/g, "\n").split("\n")
  let i = 0
  const next = () => {
    const line = lines[i++]
    if (line === undefined) throw new Error("the file ends early")
    return line
  }
  if (next() !== "h7-snap 1") throw new Error("not an h7-snap 1 file")
  const scene = next().replace(/^scene /, "")
  const size = /^size (\d+)x(\d+)$/.exec(next())
  if (!size) throw new Error("bad size")
  const cols = Number(size[1])
  const rows = Number(size[2])
  const cur = next()
  const at = /^cursor (\d+) (\d+)$/.exec(cur)
  const cursor: [number, number] | undefined = at ? [Number(at[1]), Number(at[2])] : undefined
  if (!at && cur !== "cursor none") throw new Error("bad cursor")
  const masks: Mask[] = []
  let line = next()
  for (let m = /^mask (\d+) (\d+) (\d+) (\d+)$/.exec(line); m; m = /^mask (\d+) (\d+) (\d+) (\d+)$/.exec(line)) {
    masks.push({ row: Number(m[1]), col: Number(m[2]), rows: Number(m[3]), cols: Number(m[4]) })
    line = next()
  }
  if (line !== "palette") throw new Error("expected palette")
  const palette: Omit<SnapCell, "text">[] = []
  for (line = next(); line.startsWith("  "); line = next()) {
    const p = /^ {2}\d+ fg=(#[0-9a-f]{6}) bg=(-|#[0-9a-f]{6}) a=([a-z]*)$/.exec(line)
    if (!p) throw new Error(`bad palette entry: ${line}`)
    palette.push({ fg: p[1]!, bg: p[2] === "-" ? undefined : p[2], attrs: p[3]! })
  }
  if (line !== "text") throw new Error("expected text")
  const texts: string[] = []
  for (let r = 0; r < rows; r++) texts.push(next().slice(1, -1))
  if (next() !== "wide") throw new Error("expected wide")
  const wide = new Map<number, number[]>()
  for (line = next(); line.startsWith("  "); line = next()) {
    const [r, list] = line.trim().split(": ")
    wide.set(Number(r), list!.split(" ").map(Number))
  }
  if (line !== "style") throw new Error("expected style")
  const styles: Omit<SnapCell, "text">[][] = []
  for (let r = 0; r < rows; r++) {
    const runs = next().trim().split(": ")[1]!.split(" ")
    const row: Omit<SnapCell, "text">[] = []
    for (const run of runs) {
      const [p, n] = run.split("*").map(Number)
      for (let k = 0; k < n!; k++) row.push(palette[p!]!)
    }
    styles.push(row)
  }
  const cells = texts.map((t, r) => {
    const row: SnapCell[] = []
    const w = wide.get(r) ?? []
    for (const g of graphemes(t)) {
      const c = row.length
      row.push({ text: g, ...styles[r]![c]! })
      if (w.includes(c)) row.push({ text: "", ...styles[r]![c + 1]! })
    }
    return row
  })
  return { scene, frame: { cols, rows, cells, cursor }, masks }
}
