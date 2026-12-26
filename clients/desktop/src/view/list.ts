// A List's items, and how the keys move its selection, as the TUI's
// view/collections does it: a heading is skipped, a second item with an id
// already seen is dropped, and a selection that names no item is the first
// that is no heading. On the wire the items are data in the List's props and
// their contents its children: child i is item i's.

import { cells } from "./layout"

/** The deepest an item is indented. */
export const MAX_INDENT = 16

/** How many items page up and page down move. */
export const PAGE = 10

export interface Entry {
  id: string
  /** Its place in the prop, and the child of its content. */
  index: number
  depth: number
  /** It cannot be chosen. */
  heading: boolean
  dim: boolean
}

/** A List's `items`; what is no object with an id is skipped. */
export function entriesOf(items: unknown): Entry[] {
  if (!Array.isArray(items)) return []
  const seen = new Set<string>()
  return items.flatMap((item: unknown, index): Entry[] => {
    const { id, depth, heading, dim } = (item ?? {}) as Record<string, unknown>
    if (typeof id !== "string" || seen.has(id)) return []
    seen.add(id)
    return [{ id, index, depth: Math.min(MAX_INDENT, cells(depth)), heading: heading === true, dim: dim === true }]
  })
}

/** The index of the selected item; -1 when none can be. */
export function selectedAt(items: readonly Entry[], selected: unknown): number {
  const at = items.findIndex((item) => item.id === selected && !item.heading)
  return at >= 0 ? at : items.findIndex((item) => !item.heading)
}

/** The item key `key` (a KeyboardEvent's) moves to from `at`: at an end the same one. `undefined` when the key moves nothing. */
export function movedTo(items: readonly Entry[], at: number, key: string): Entry | undefined {
  const can = items.filter((item) => !item.heading)
  const from = Math.max(0, can.indexOf(items[at]!))
  const to: Record<string, number> = { ArrowUp: from - 1, k: from - 1, ArrowDown: from + 1, j: from + 1, PageUp: from - PAGE, PageDown: from + PAGE, Home: 0, End: can.length - 1 }
  if (!Object.hasOwn(to, key)) return undefined
  return can[Math.min(can.length - 1, Math.max(0, to[key]!))]
}
