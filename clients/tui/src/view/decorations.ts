// Plugin views in the transcript (protocol 8): the decorations on a
// thread's rows and its custom rows, as the lines the transcript draws.
// A `replace` draws instead of the row's body, `below` under it, a
// `label` after its first line and a `gutter` in the cell left of it.

import type { Anim, ViewNode } from "../protocol"
import { measure, renderView } from "./node"
import type { RowDecorations, View, Views } from "./store"
import { type Line, type Span, span } from "./text"
import type { CustomRowLines, RowDecor } from "./transcript"

export interface DrawOptions {
  /** Now, in Unix ms, for `Time`. */
  now?: number
  presets?: Record<string, Anim>
}

/** True if `node` has a `Time`, whose text changes with now. */
function timed(node: ViewNode): boolean {
  return node.t === "Time" || (node.c ?? []).some(timed)
}

/** Lines drawn of a view, by how; a patch makes a new `View`, so a new entry. */
type Drawn = { presets?: Record<string, Anim>; timed: boolean; lines: Map<string, Line[]> }
const drawnOf = new WeakMap<View, Drawn>()

/** `draw()` of `view`, kept by `key` while its rev and the presets stay, unless it shows a `Time`. */
function cached(view: View, key: string, options: DrawOptions, draw: () => Line[]): Line[] {
  let drawn = drawnOf.get(view)
  if (!drawn || drawn.presets !== options.presets) {
    drawn = { presets: options.presets, timed: timed(view.tree), lines: new Map() }
    drawnOf.set(view, drawn)
  }
  if (drawn.timed) return draw()
  let lines = drawn.lines.get(key)
  if (!lines) drawn.lines.set(key, (lines = draw()))
  return lines
}

/** `view` drawn `columns` wide, as many rows as it needs. */
function block(view: View, columns: number, options: DrawOptions): Line[] {
  const w = Math.max(1, columns)
  return cached(view, `block ${w}`, options, () => renderView(view.tree, w, { now: options.now, presets: options.presets }).lines)
}

/** `view` on one row, as wide as it wants up to `columns`. */
function inline(view: View, columns: number, options: DrawOptions): Line {
  const [line] = cached(view, `inline ${columns}`, options, () => {
    const w = Math.min(measure(view.tree, { rows: 1, now: options.now }), columns)
    if (w <= 0) return []
    return renderView(view.tree, w, { rows: 1, now: options.now, presets: options.presets }).lines.slice(0, 1)
  })
  return line ?? []
}

/** One row's decorations as the transcript draws them. */
export function rowDecor(row: RowDecorations, options: DrawOptions = {}): RowDecor {
  const label: Line = []
  for (const view of row.label) {
    const drawn = inline(view, 40, options)
    if (drawn.length === 0) continue
    if (label.length > 0) label.push(span(" "))
    label.push(...drawn)
  }
  let gutter: Span | undefined
  for (const view of row.gutter) {
    gutter = inline(view, 1, options)[0]
    if (gutter) break
  }
  const replace = row.replace
  return {
    ...(replace ? { replace: (columns: number) => block(replace, columns, options) } : {}),
    below: row.below.map((view) => (columns: number) => block(view, columns, options)),
    label,
    ...(gutter ? { gutter } : {}),
  }
}

/** The decorations of thread `sessionId`, by row id, for `RowOptions.decor`. */
export function decorOf(views: Views, sessionId: string | undefined, options: DrawOptions = {}): ((id: string) => RowDecor | undefined) | undefined {
  if (sessionId === undefined) return undefined
  const rows = views.decorations(sessionId)
  if (rows.size === 0) return undefined
  return (id) => {
    const row = rows.get(id)
    return row ? rowDecor(row, options) : undefined
  }
}

/** The custom rows of thread `sessionId`, for `RowOptions.custom`. */
export function customOf(views: Views, sessionId: string | undefined, options: DrawOptions = {}): CustomRowLines[] {
  if (sessionId === undefined) return []
  return views.customRows(sessionId).map((view) => ({
    view: view.view,
    ...(view.surface.after != null ? { after: view.surface.after } : {}),
    lines: (columns: number) => block(view, columns, options),
  }))
}

/** The views on row `id` of thread `sessionId`: the replace first. */
export function viewsOn(views: Views, sessionId: string | undefined, id: string | undefined): View[] {
  if (sessionId === undefined || id === undefined) return []
  const row = views.decorations(sessionId).get(id)
  if (!row) return []
  return [...(row.replace ? [row.replace] : []), ...row.below, ...row.label, ...row.gutter]
}
