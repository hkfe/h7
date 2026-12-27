// How wide a Table's columns are, as the TUI's view/columns works it out.
// In cells, which the page draws as `ch`. What stands before the first
// column (a mark, a glyph) is the Table's own and not counted here.

export interface Column {
  key: string
  title?: string
  align?: "left" | "right"
  min: number
  max?: number
  flex?: boolean
  /** The higher, the sooner it goes when there is too little room; without it, it never does. */
  drop?: number
}

/** The cells between two columns. */
export const GAP = 2

export interface Placed {
  column: Column
  width: number
}

/**
 * The columns that fit in `total` cells and their widths. Fixed columns get
 * their `min`; the flex ones share the rest evenly, each up to its `max`;
 * given `wants`, each first up to its want, then the rest evenly. While the
 * flex ones would get less than twice their `min`, the column with the
 * highest `drop` goes. Short of room, the last flex columns keep their
 * `min` and the first ones give up the rest.
 */
export function placeColumns(columns: readonly Column[], total: number, wants?: ReadonlyMap<Column, number>): Placed[] {
  let shown = [...columns]
  const flexRoom = (cols: Column[]) => total - GAP * Math.max(0, cols.length - 1) - cols.filter((c) => !c.flex).reduce((n, c) => n + c.min, 0)
  const comfortable = (cols: Column[]) => flexRoom(cols) >= cols.filter((c) => c.flex).reduce((n, c) => n + 2 * c.min, 0)
  while (!comfortable(shown)) {
    const droppable = shown.filter((c) => (c.drop ?? 0) > 0)
    if (droppable.length === 0) break
    const gone = droppable.reduce((a, b) => (b.drop! > a.drop! ? b : a))
    shown = shown.filter((c) => c !== gone)
  }
  const widths = new Map<Column, number>()
  for (const c of shown) if (!c.flex) widths.set(c, c.min)
  const flex = shown.filter((c) => c.flex)
  let left = Math.max(0, flexRoom(shown))
  if (left >= flex.reduce((n, c) => n + c.min, 0)) {
    // Evenly, each up to its cap; what a capped one leaves goes to the rest.
    const share = (open: Column[], cap: (c: Column) => number) => {
      while (open.length > 0 && left > 0) {
        const each = Math.floor(left / open.length)
        const capped = open.filter((c) => cap(c) - widths.get(c)! <= each)
        for (const c of capped) {
          const most = Math.max(widths.get(c)!, cap(c))
          left -= most - widths.get(c)!
          widths.set(c, most)
        }
        if (capped.length > 0) {
          open = open.filter((c) => !capped.includes(c))
          continue
        }
        for (const c of open) widths.set(c, widths.get(c)! + each)
        left -= each * open.length
        // The cells left over go to the last.
        const last = open.at(-1)!
        widths.set(last, widths.get(last)! + left)
        left = 0
      }
    }
    for (const c of flex) widths.set(c, 0)
    const most = (c: Column) => c.max ?? Infinity
    // First each up to what it wants, so a short one leaves its room to a wide one.
    if (wants) share([...flex], (c) => Math.min(most(c), wants.get(c) ?? Infinity))
    share(
      flex.filter((c) => widths.get(c)! < most(c)),
      most,
    )
  } else {
    for (let i = flex.length - 1; i >= 0; i--) {
      const give = i === 0 ? left : Math.min(flex[i]!.min, left)
      widths.set(flex[i]!, Math.max(1, give))
      left = Math.max(0, left - give)
    }
  }
  return shown.map((column) => ({ column, width: widths.get(column) ?? column.min }))
}
