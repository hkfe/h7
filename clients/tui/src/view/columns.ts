// Laying out a script's list columns, and its `ago` cells: plain data to
// lines, shared by the list (`ui/list`) and plugin views (`view/collections`).

import type { Column } from "../protocol"
import { type Line, clip, plain, span, width } from "./text"

/** `▌`, the mark, a space: the glyph is in column 3. */
export const LEAD = 3
/** Between columns. */
export const GAP = 2

/** How long ago Unix-ms `stamp` was: `41s`, `9m`, `2h`, `1d`; nothing for none or 0. */
export function ago(stamp: number | undefined, now: number): string {
  if (!stamp || stamp <= 0) return ""
  const s = Math.max(0, Math.floor((now - stamp) / 1000))
  if (s < 60) return `${s}s`
  if (s < 3600) return `${Math.floor(s / 60)}m`
  if (s < 86_400) return `${Math.floor(s / 3600)}h`
  return `${Math.floor(s / 86_400)}d`
}

/** The ms until an `ago` cell next changes: they all change on the second. */
export function agoNext(now: number): number {
  return 1000 - (now % 1000)
}

/** A column as laid out: its width, for the first one at depth 0 without the glyph. */
export interface Placed {
  column: Column
  width: number
}

/**
 * The columns that fit in `total` cells and their widths. The first
 * column starts after the glyph; there are two spaces between columns and
 * one at the right. Fixed columns get their `min`; the flex ones share the
 * rest evenly, each up to its `max`; given `wants`, each first up to its
 * want, then the rest evenly. While the flex ones would get less
 * than twice their `min`, the column with the highest `drop` goes. Short
 * of room, the last flex column shrinks to its `min`, then the others.
 */
export function placeColumns(columns: Column[], total: number, wants?: Map<Column, number>): Placed[] {
  let shown = [...columns]
  const room = (cols: Column[]) => total - LEAD - 2 - 1 - GAP * Math.max(0, cols.length - 1)
  const flexRoom = (cols: Column[]) => room(cols) - cols.filter((c) => !c.flex).reduce((n, c) => n + c.min, 0)
  const comfortable = (cols: Column[]) => {
    const flex = cols.filter((c) => c.flex)
    if (flex.length === 0) return flexRoom(cols) >= 0
    return flexRoom(cols) >= flex.reduce((n, c) => n + 2 * c.min, 0)
  }
  while (!comfortable(shown)) {
    const droppable = shown.filter((c) => (c.drop ?? 0) > 0)
    if (droppable.length === 0) break
    const gone = droppable.reduce((a, b) => ((b.drop ?? 0) > (a.drop ?? 0) ? b : a))
    shown = shown.filter((c) => c !== gone)
  }
  const widths = new Map<Column, number>()
  for (const c of shown) if (!c.flex) widths.set(c, c.min)
  const flex = shown.filter((c) => c.flex)
  let left = Math.max(0, flexRoom(shown))
  const mins = flex.reduce((n, c) => n + c.min, 0)
  if (left >= mins) {
    // Evenly, each up to its cap; what a capped one leaves goes to the rest.
    const share = (open: Column[], cap: (c: Column) => number | undefined) => {
      while (open.length > 0 && left > 0) {
        const each = Math.floor(left / open.length)
        const capped = open.filter((c) => {
          const most = cap(c)
          return most !== undefined && most - (widths.get(c) ?? 0) <= each
        })
        if (capped.length > 0) {
          for (const c of capped) {
            const most = Math.max(widths.get(c) ?? 0, cap(c)!)
            left -= most - (widths.get(c) ?? 0)
            widths.set(c, most)
          }
          open = open.filter((c) => !capped.includes(c))
          continue
        }
        for (const c of open) widths.set(c, (widths.get(c) ?? 0) + each)
        left -= each * open.length
        // The cells left over go to the last.
        const last = open[open.length - 1]!
        widths.set(last, (widths.get(last) ?? 0) + left)
        left = 0
      }
    }
    for (const c of flex) widths.set(c, 0)
    const want = (c: Column) => wants?.get(c)
    // First each up to what it wants, so a short one leaves its room to a wide one.
    if (wants) share([...flex], (c) => Math.min(c.max ?? Number.POSITIVE_INFINITY, want(c) ?? Number.POSITIVE_INFINITY))
    share(
      flex.filter((c) => c.max === undefined || (widths.get(c) ?? 0) < c.max),
      (c) => c.max,
    )
  } else {
    // The last flex columns keep their min; the first ones give up the rest.
    for (let i = flex.length - 1; i >= 0; i--) {
      const c = flex[i]!
      const give = i === 0 ? left : Math.min(c.min, left)
      widths.set(c, Math.max(1, give))
      left = Math.max(0, left - give)
    }
  }
  return shown.map((column) => ({ column, width: widths.get(column) ?? column.min }))
}

/** `spans` cut to `w` cells, with `…` when cut. */
export function cutSpans(spans: Line, w: number): Line {
  if (w <= 0) return []
  if (width(plain(spans)) <= w) return spans
  const kept = clip(spans, w - 1)
  const last = kept[kept.length - 1]?.style ?? spans[0]?.style
  return [...kept, span("…", last)]
}

