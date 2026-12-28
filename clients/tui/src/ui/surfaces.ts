// Plugin splits, floats and screens (protocol 8), as rows of text.
//
// A split is a box beside the chat: left or right takes columns, bottom
// takes rows under the chat. The first opened is the outermost. A window
// narrower than a split's `min_columns`, or one with no room left for the
// chat, shows it as a float instead.
//
// Floats are boxes over the chat rows, the oldest drawn first so the
// newest is on top. A screen is the whole window.
//
// None of these is ever drawn over the rows under the chat, where an
// approval or a question card waits on the user (design §9.5): the screen
// gives a waiting card the bottom rows, and floats and splits only ever
// take chat rows.

import type { App } from "../state/app"
import { measure, renderView } from "../view/node"
import type { FloatView, ScreenView, SplitView, View } from "../view/store"
import { type Line, type Span, type Style, clip, fill, graphemes, oneRow, plain, span, width } from "../view/text"
import { box, type BoxOptions } from "./box"

/** The border of the surface with the focus. */
const FOCUS: Style = { fg: "accent" }
const TITLE: Style = { bold: true }

/** The fewest chat columns and rows a split leaves; one that would leave fewer shows as a float. */
const CHAT_COLUMNS = 20
const CHAT_ROWS = 3
/** The smallest split: a box with one cell inside. */
const MIN_SIDE = 10
const MIN_BOTTOM = 3
/** A split's size when it gives none. */
const SIDE = 30
const BOTTOM = 8

/** Rows drawn at column `x` and row `y` of the chat. */
export interface Placed {
  x: number
  y: number
  lines: Line[]
}

/** `view`'s tree `w` wide (`h` high if given), its `Time`s keeping the frame clock. */
function body(app: App, view: View, w: number, h: number | undefined, now: number): Line[] {
  if (h !== undefined && h <= 0) return []
  const focus = app.surfaceFocusPath(view.view)
  const drawn = renderView(view.tree, Math.max(1, w), {
    ...(h !== undefined ? { rows: h } : {}),
    now,
    presets: app.motion.presets,
    ...(focus ? { focus } : {}),
  })
  if (drawn.next !== undefined) app.animator.need(Math.max(0, drawn.next - now))
  return drawn.lines
}

/** `view` in a box `w` by `h`, its border lit when it has the focus. */
function framed(app: App, view: View, w: number, h: number, now: number, extra: { title?: string; note?: string; footer?: string } = {}): Line[] {
  const options: BoxOptions = {}
  if (extra.title) options.title = [span(oneRow(extra.title), TITLE)]
  if (extra.note) options.note = [span(oneRow(extra.note), { fg: "t3" })]
  if (extra.footer) options.footer = [span(oneRow(extra.footer), { fg: "t3" })]
  if (app.surfaceFocus() === view.view) options.border = FOCUS
  return box(body(app, view, w - 4, Math.max(0, h - 2), now), w, options)
}

/** A split's size in cells: columns for left and right, rows for bottom; below 1, a share of `total`. */
export function splitSize(size: number | undefined, total: number, fallback: number): number {
  if (size === undefined || !Number.isFinite(size) || size <= 0) return fallback
  return Math.floor(size < 1 ? total * size : size)
}

/** The chat drawn `w` wide and `h` high: its rows and the item each shows. */
export type DrawChat = (w: number, h: number) => { chat: Line[]; owners: (number | string | undefined)[] }

/**
 * The chat area, `columns` by `rows`, with the splits beside the chat
 * drawn by `drawChat`; the splits that do not fit come back, to be drawn
 * as floats. `at` is the chat's first column and width. A bottom split's
 * fractional size is a share of `windowRows`, so an overlay that shortens
 * `rows` does not shrink it.
 */
export function withSplits(
  app: App,
  splits: SplitView[],
  columns: number,
  rows: number,
  now: number,
  drawChat: DrawChat,
  windowRows = rows,
): { chat: Line[]; owners: (number | string | undefined)[]; floating: SplitView[]; at: [number, number] } {
  if (splits.length === 0) return { ...drawChat(columns, rows), floating: [], at: [0, columns] }
  const floating: SplitView[] = []
  const left: { view: SplitView; w: number }[] = []
  const right: { view: SplitView; w: number }[] = []
  const bottom: { view: SplitView; h: number }[] = []
  let w = columns
  let h = rows
  for (const view of splits) {
    const s = view.surface
    if (columns < (s.min_columns ?? 0) || s.side === "bottom") continue
    const size = Math.min(splitSize(s.size, columns, SIDE), w - CHAT_COLUMNS)
    if (size < MIN_SIDE) continue
    ;(s.side === "left" ? left : right).push({ view, w: size })
    w -= size
  }
  for (const view of splits) {
    const s = view.surface
    if (columns < (s.min_columns ?? 0) || s.side !== "bottom") continue
    const size = Math.min(splitSize(s.size, windowRows, BOTTOM), h - CHAT_ROWS)
    if (size < MIN_BOTTOM) continue
    bottom.push({ view, h: size })
    h -= size
  }
  const placed = new Set<SplitView>([...left, ...right, ...bottom].map((p) => p.view))
  for (const view of splits) if (!placed.has(view)) floating.push(view)

  const inner = drawChat(w, h)
  const middle: Line[] = inner.chat.slice(0, h).map((line) => fill(clip(line, w), w))
  while (middle.length < h) middle.push(fill([], w))
  const owners = inner.owners.slice(0, h)
  while (owners.length < h) owners.push(undefined)
  // The first opened is the outermost: below, the lowest.
  for (const b of [...bottom].reverse()) {
    middle.push(...framed(app, b.view, w, b.h, now, titled(app, b.view)))
    for (let i = 0; i < b.h; i++) owners.push(undefined)
  }
  const sides = (list: { view: SplitView; w: number }[]) => list.map((p) => framed(app, p.view, p.w, rows, now, titled(app, p.view)))
  const lefts = sides(left)
  // The first opened is the outermost: on the right, the last column.
  const rights = sides(right).reverse()
  const chat: Line[] = []
  for (let i = 0; i < rows; i++) chat.push([...lefts.flatMap((l) => l[i] ?? []), ...(middle[i] ?? []), ...rights.flatMap((r) => r[i] ?? [])])
  const x = left.reduce((sum, p) => sum + p.w, 0)
  return { chat, owners, floating, at: [x, w] }
}

/** A split's box: its title, and while it has the focus, how to leave it. */
function titled(app: App, view: SplitView): { title?: string; footer?: string } {
  return {
    ...(view.surface.title ? { title: view.surface.title } : {}),
    ...(app.surfaceFocus() === view.view ? { footer: "ctrl+w next · ctrl+w q close" } : {}),
  }
}

/**
 * A float (or a split shown as one) placed over `columns` by `rows` of
 * chat; `undefined` when there is no room for a box.
 */
export function floatBox(app: App, view: FloatView | SplitView, columns: number, rows: number, now: number): Placed | undefined {
  if (rows < 3 || columns < 8) return undefined
  const s = view.surface
  const float = s.kind === "float" ? s : undefined
  const margin = columns >= 24 ? 1 : 0
  const most = columns - 2 * margin
  const natural = () => Math.max(24, Math.min(measure(view.tree, { now }) + 4, Math.floor(columns * 0.8)))
  const w = Math.max(8, Math.min(most, float?.width ?? natural()))
  const extra = {
    ...(s.title ? { title: s.title } : {}),
    ...(float?.right ? { note: float.right } : {}),
    ...(float?.footer ? { footer: float.footer } : s.kind === "split" && app.surfaceFocus() === view.view ? { footer: "ctrl+w q close" } : {}),
  }
  let h: number
  if (float?.height !== undefined) h = Math.max(3, Math.min(rows, float.height))
  else h = Math.max(3, Math.min(rows, body(app, view, w - 4, undefined, now).length + 2))
  const lines = framed(app, view, w, h, now, extra)
  const anchor = float?.anchor ?? "center"
  const x = anchor === "bottom-right" ? columns - margin - w : anchor === "cursor" ? margin : Math.floor((columns - w) / 2)
  const y = anchor === "top" ? 0 : anchor === "bottom" || anchor === "bottom-right" || anchor === "cursor" ? rows - h : Math.floor((rows - h) / 2)
  return { x, y, lines }
}

/** `line` from column `x` on; a wide character cut in two leaves spaces. */
export function from(line: Line, x: number): Line {
  const out: Line = []
  let used = 0
  for (const s of line) {
    let text = ""
    for (const c of graphemes(oneRow(s.text))) {
      const cw = width(c)
      if (used >= x) text += c
      else if (used + cw > x) text += " ".repeat(used + cw - x)
      used += cw
    }
    if (text) out.push(span(text, s.style))
  }
  return out
}

/** `placed` drawn over `rows`, which keep what shows either side of it. */
export function paste(rows: Line[], placed: Placed) {
  placed.lines.forEach((row, i) => {
    const at = placed.y + i
    if (at < 0 || at >= rows.length) return
    const line = rows[at] ?? []
    const right = placed.x + width(plain(row))
    rows[at] = [...fill(clip(line, placed.x), placed.x), ...row, ...from(line, right)]
  })
}

/** A screen `columns` by `rows`: its title and `esc back` on top, then its tree. */
export function screenRows(app: App, view: ScreenView, columns: number, rows: number, now: number): Line[] {
  if (rows <= 0) return []
  const title = view.surface.title || view.view.split("/")[0] || ""
  const head: Line = [span(" "), span(oneRow(title), { fg: "accent", bold: true })]
  const hint: Span[] = [span("esc back", { fg: "t3" }), span(" ")]
  const gap = Math.max(1, columns - width(plain(head)) - width(plain(hint)))
  const top = clip([...head, span(" ".repeat(gap)), ...hint], columns)
  const content = body(app, view, columns - 2, rows - 1, now).map((line): Line => [span(" "), ...line])
  return [top, ...content]
}
