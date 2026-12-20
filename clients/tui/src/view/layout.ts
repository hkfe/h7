// The cell grid plugin views are drawn on (`view/node`), and how room is
// shared out. A grid is a fixed number of columns wide; each cell holds
// one character and its style, or nothing when nothing was drawn there,
// so a layer in a Stack lets the one below it show. A wide character
// takes its cell and an empty continuation cell after it. Nothing here
// knows about components or OpenTUI.

import { type Line, type Style, graphemes, oneRow, span, width } from "./text"

/**
 * One drawn character, `""` for the right half of a wide one; `undefined`
 * is undrawn. `by` is the path of the view node that drew it.
 */
export type Cell = { c: string; style?: Style; by?: number[] } | undefined

export interface Grid {
  w: number
  rows: Cell[][]
}

/** An undrawn grid. */
export function grid(w: number, h: number): Grid {
  w = Math.max(0, w)
  return { w, rows: Array.from({ length: Math.max(0, h) }, () => new Array<Cell>(w).fill(undefined)) }
}

/** `lines` as a grid `w` wide: cut at the right, with no control characters. */
export function fromLines(lines: Line[], w: number): Grid {
  const out = grid(w, lines.length)
  lines.forEach((line, y) => {
    const row = out.rows[y]!
    let x = 0
    for (const s of line) {
      for (const c of graphemes(oneRow(s.text))) {
        const cw = width(c)
        if (cw === 0) continue
        if (x + cw > out.w) {
          // A wide character with one cell left: a space instead.
          if (x < out.w) row[x] = cell(" ", s.style)
          x = out.w
          break
        }
        row[x] = cell(c, s.style)
        if (cw === 2) row[x + 1] = cell("", s.style)
        x += cw
      }
    }
  })
  return out
}

function cell(c: string, style?: Style): Cell {
  return style ? { c, style } : { c }
}

/** Draws `top`'s drawn cells over `bottom`, with its corner at `x`, `y`; cut to `bottom`. */
export function blit(bottom: Grid, top: Grid, x: number, y: number): void {
  top.rows.forEach((row, dy) => {
    const into = bottom.rows[y + dy]
    if (!into) return
    let touched = false
    row.forEach((c, dx) => {
      const at = x + dx
      if (c === undefined || at < 0 || at >= bottom.w) return
      into[at] = c
      touched = true
    })
    if (touched) repair(into)
  })
}

/** A wide character missing a half, after a layer drew over the other one, becomes a space. */
function repair(row: Cell[]): void {
  for (let i = 0; i < row.length; i++) {
    const c = row[i]
    if (!c) continue
    if (c.c === "" && (i === 0 || !isWide(row[i - 1]))) row[i] = { ...c, c: " " }
    else if (c.c !== "" && width(c.c) === 2 && row[i + 1]?.c !== "") row[i] = { ...c, c: " " }
  }
}

function isWide(c: Cell): boolean {
  return c !== undefined && c.c !== "" && width(c.c) === 2
}

/** `style` under every cell's own; undrawn cells become spaces in it. */
export function under(g: Grid, style: Style): void {
  for (const row of g.rows) {
    for (let i = 0; i < row.length; i++) {
      const c = row[i]
      row[i] = c ? { ...c, style: { ...style, ...c.style } } : cell(" ", style)
    }
  }
}

/**
 * The grid as lines, `w` columns each: undrawn cells are plain spaces, runs
 * of one style one span. An animated run joins only cells one node drew, so
 * two spinners side by side stay two spans, each animated on its own.
 */
export function toLines(g: Grid): Line[] {
  return g.rows.map((row) => {
    const out: Line = []
    let lastBy: number[] | undefined
    for (const c of row) {
      if (c?.c === "") continue
      const text = c ? c.c : " "
      const style = c?.style
      const last = out[out.length - 1]
      if (last && sameStyle(last.style, style) && (!style?.anim || samePath(lastBy, c?.by))) last.text += text
      else out.push(span(text, style))
      lastBy = c?.by
    }
    return out
  })
}

function samePath(a: number[] | undefined, b: number[] | undefined): boolean {
  if (a === b) return true
  if (!a || !b || a.length !== b.length) return false
  return a.every((n, i) => n === b[i])
}

function sameStyle(a: Style | undefined, b: Style | undefined): boolean {
  if (a === b) return true
  if (!a || !b) return false
  const ka = Object.keys(a) as (keyof Style)[]
  if (ka.length !== Object.keys(b).length) return false
  return ka.every((k) => JSON.stringify(a[k]) === JSON.stringify(b[k]))
}

/** One child's claim on room: what it wants, and its share of what is spare. */
export interface Claim {
  base: number
  grow: number
}

/**
 * Sizes for `claims` in `total`: each its base, and the spare room shared
 * by `grow` weight (what rounding leaves goes to the first growers). Short
 * of room, the last ones shrink first, down to nothing.
 */
export function distribute(claims: Claim[], total: number): number[] {
  // Not a finite number: a base of nothing, a weight of none.
  const finite = (n: number) => (Number.isFinite(n) ? Math.max(0, n) : 0)
  const sizes = claims.map((c) => Math.floor(finite(c.base)))
  let spare = finite(total) - sizes.reduce((a, b) => a + b, 0)
  if (spare < 0) {
    for (let i = sizes.length - 1; i >= 0 && spare < 0; i--) {
      const cut = Math.min(sizes[i]!, -spare)
      sizes[i]! -= cut
      spare += cut
    }
    return sizes
  }
  // Weights so big their sum overflows are scaled down first.
  let grows = claims.map((c) => finite(c.grow))
  const top = Math.max(0, ...grows)
  if (!Number.isFinite(grows.reduce((a, b) => a + b, 0))) grows = grows.map((g) => g / top)
  const weight = grows.reduce((a, b) => a + b, 0)
  if (weight <= 0 || spare === 0) return sizes
  let left = spare
  grows.forEach((g, i) => {
    const share = Math.min(left, Math.floor(spare * (g / weight)))
    sizes[i]! += share
    left -= share
  })
  for (let i = 0; left > 0 && i < claims.length; i++) {
    if (grows[i]! > 0) {
      sizes[i]! += 1
      left -= 1
    }
  }
  return sizes
}

export type Align = "start" | "center" | "end"

/** Where something `size` big starts in `room`. */
export function align(how: Align | undefined, room: number, size: number): number {
  const spare = Math.max(0, room - size)
  if (how === "center") return Math.floor(spare / 2)
  if (how === "end") return spare
  return 0
}
