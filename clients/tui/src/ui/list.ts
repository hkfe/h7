// A script's list (the `list` piece): rows with columns that the window
// lays out itself. The plugin sends data; here it becomes lines: the
// columns get their widths (a narrow window drops the column with the
// highest `drop` first), text is cut by display width with `…`, a row
// under another gets its tree connector, and `ago` cells count up from
// their stamp with no message from the server. The selection is kept in
// `state/list`.

import type { BarCell, Column, Row } from "../protocol"
import type { ListPiece, ListView } from "../state/list"
import { GAP, type Placed, ago, agoNext, cutSpans, placeColumns } from "../view/columns"
import { type Line, type Style, clip, plain, pluginStyle, span, width } from "../view/text"

export { type Placed, ago, agoNext, cutSpans, placeColumns }

const T3: Style = { fg: "t3" }
const T4: Style = { fg: "t4" }
/** `line` padded with spaces to `w` cells. */
function pad(line: Line, w: number, right = false): Line {
  const used = width(plain(line))
  if (used >= w) return line
  const fill = span(" ".repeat(w - used))
  return right ? [fill, ...line] : [...line, fill]
}

/** One protocol span as the window draws it, cut to one cell. */
function one(s: { text: string; style?: Parameters<typeof pluginStyle>[0] } | undefined, cells: number): Line {
  if (!s) return [span(" ".repeat(cells))]
  return pad(clip([span(s.text, pluginStyle(s.style))], cells), cells)
}

/**
 * A bar `w` cells wide, drawn in half cells (`▌`, `█`, `▐`): it starts
 * `start` of the way in and fills `len`, both kept in 0..1 and the end at
 * most 1. A bar with any length shows at least half a cell. It is always
 * `w` cells, so a column's alignment does not move it, and takes only
 * `fg` from the style: nothing animates it wider.
 */
export function barSpans(bar: BarCell, w: number): Line {
  if (w <= 0) return []
  const f = (v: number | undefined) => (typeof v === "number" && Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : 0)
  const start = f(bar.start)
  const len = Math.min(f(bar.len), 1 - start)
  if (len <= 0) return []
  const halves = 2 * w
  const a = Math.min(halves - 1, Math.round(start * halves))
  let b = Math.min(halves, Math.round((start + len) * halves))
  if (b <= a) b = a + 1
  let text = ""
  for (let i = Math.floor(a / 2); 2 * i < b; i++) {
    const left = 2 * i >= a && 2 * i < b
    const right = 2 * i + 1 >= a && 2 * i + 1 < b
    text += left && right ? "█" : left ? "▌" : "▐"
  }
  const lead = Math.floor(a / 2)
  const trail = w - lead - text.length
  const style: Style = { fg: bar.style?.fg || "accent" }
  return [
    ...(lead > 0 ? [span(" ".repeat(lead))] : []),
    span(text, style),
    ...(trail > 0 ? [span(" ".repeat(trail))] : []),
  ]
}

/** A cell's spans now, `w` cells wide: an `ago` cell is its time, a bar its blocks. */
function cellSpans(row: Row, column: Column, now: number, w: number): Line {
  const cell = row.cells[column.key]
  if (cell === undefined) return []
  if (Array.isArray(cell)) return cell.map((s) => span(s.text, pluginStyle(s.style)))
  if ("ago_ms" in cell) {
    const text = ago(cell.ago_ms, now)
    return text ? [span(text, T3)] : []
  }
  return barSpans(cell, w)
}


/** Whether a list shows `ago` cells (it then redraws each second). */
export function counts(piece: ListPiece): boolean {
  return piece.columns.some((c) => c.kind === "ago")
}

/**
 * The list's rows in `w` × `h` cells: as many as fit, scrolled so the
 * selection shows, with `↑ N more` first and `↓ N more` last when some do
 * not, each counting its own side.
 */
export function listBody(view: ListView, w: number, h: number, now: number): Line[] {
  const rows = view.piece.rows
  if (h <= 0) return []
  if (rows.length === 0) return [[span(` ${view.piece.empty ?? "nothing here"}`, T3)]]
  const placed = placeColumns(view.piece.columns, w)
  const sel = Math.max(0, rows.findIndex((r) => r.id === view.selected))
  let top = 0
  let room = rows.length
  if (rows.length > h) {
    top = Math.max(0, Math.min(view.top, rows.length - 1))
    // Settle the markers and the scroll together: each marker takes a row.
    for (let i = 0; i < 4; i++) {
      const up = top > 0 ? 1 : 0
      room = Math.max(1, h - up)
      const down = top + room < rows.length ? 1 : 0
      room = Math.max(1, room - down)
      if (sel < top) top = sel
      else if (sel >= top + room) top = sel - room + 1
      top = Math.max(0, Math.min(top, rows.length - room))
    }
  }
  view.top = top
  const out: Line[] = []
  if (top > 0) out.push([span(`   ↑ ${top} more`, T3)])
  const end = Math.min(rows.length, top + room)
  for (let i = top; i < end; i++) out.push(rowLine(rows, i, placed, w, rows[i]!.id === view.selected, now))
  if (end < rows.length) out.push([span(`   ↓ ${rows.length - end} more`, T3)])
  return out.slice(0, h)
}

/** Row `i` of `rows`, `w` cells wide. */
function rowLine(rows: Row[], i: number, placed: Placed[], w: number, selected: boolean, now: number): Line {
  const row = rows[i]!
  const depth = row.depth ?? 0
  const line: Line = [selected ? span("▌", { fg: "accent" }) : span(" "), ...one(row.mark, 1), span(" ")]
  if (depth > 0) {
    const next = rows[i + 1]
    const last = !next || (next.depth ?? 0) < depth
    line.push(span(`${"  ".repeat(depth - 1)}${last ? "└" : "├"} `, T4))
  }
  // A heading has no glyph column unless it brings a glyph (a plan's todo).
  const glyph = !row.heading || row.glyph !== undefined
  if (glyph) line.push(...one(row.glyph, 1), span(" "))
  placed.forEach((p, k) => {
    if (k > 0) line.push(span(" ".repeat(GAP)))
    const lead = k === 0 ? 2 * depth + (glyph ? 0 : -2) : 0
    const cw = Math.max(0, p.width - lead)
    const text = cutSpans(cellSpans(row, p.column, now, cw), cw)
    line.push(...pad(text, cw, p.column.align === "right"))
  })
  let out = pad(clip(line, w), w)
  // The selection's `▌` is the first span; a bar's `▌` dims with the rest.
  if (row.dim) out = out.map((s, k) => (s.text.trim() && !(k === 0 && selected) ? span(s.text, { ...s.style, fg: "t4", bold: false }) : s))
  if (selected) out = out.map((s) => span(s.text, { ...s.style, bg: "sel_bg" }))
  return out
}

/** The keys line: each key bold on its band, then what it does. */
export function hintLine(piece: ListPiece): Line {
  const keys = piece.keys ?? []
  if (keys.length === 0) return []
  const out: Line = [span(" ")]
  for (const k of keys) {
    out.push(span(k.key, { fg: "t0", bold: true, bg: "head_bg" }))
    out.push(span(` ${k.label}  `, T3))
  }
  return out
}

/** A popup's footer: `↑↓ move · enter open · esc close`. */
export function footerText(piece: ListPiece): string | undefined {
  const keys = piece.keys ?? []
  return keys.length > 0 ? keys.map((k) => `${k.key} ${k.label}`).join(" · ") : undefined
}

/** A full-window list: its title, a rule, its rows; the keys line goes at the bottom. */
export function listScreen(view: ListView, columns: number, rows: number, now: number): { lines: Line[]; hint: Line[] } {
  const hint = hintLine(view.piece)
  const hintRows = hint.length > 0 ? 2 : 0
  const title: Line = [span(` ${view.piece.title}`, { fg: "t0b", bold: true })]
  const rule: Line = [span("─".repeat(columns), { fg: "hair" })]
  const body = listBody(view, columns, Math.max(1, rows - 2 - hintRows), now)
  return { lines: [title, rule, ...body], hint: hintRows > 0 ? [[], hint] : [] }
}


