// The collections of a view: List, Table, Tree and Tabs, as the TUI's
// view/collections has them. `./node` draws them through here (what the
// List has of its own is in ./list), and here too is how keys and presses
// drive them: a result says what the page sets in its own copy of the tree
// and what event goes to the plugin; `state/surfaces` does both. Pure:
// nothing here touches the page.
//
// On the wire the items are data in the props and their contents children:
//
// - List: `items: [{id, depth?, heading?, dim?}]`; child i is item i's.
// - Tree: the same, in order, each node's children after it one deeper;
//   `open: {id: true}`. Nodes are closed unless open.
// - Table: `columns: [{key, title?, align?, min?, max?, flex?, drop?}]` and
//   `rows: [{id, cells: {key: text | {node: i}}, glyph?, mark?, depth?,
//   heading?, dim?}]`; `{node: i}` draws child i in that place.
// - Tabs: `tabs: [{id, title, badge?}]`; the first child is the content.
//
// Unlike the TUI's, left and right move a Tabs too, and a field's keys are
// its control's. Tab moves the focus here, as on any page: what listens
// gives it to a Tabs only where it wants to.

import type { ViewEventKind, ViewNode } from "../protocol"
import { type Column, GAP, type Placed, placeColumns } from "./columns"
import { SCHEMA, drawnAs } from "./components"
import { FIELDS, fieldKey, formFields, formKey } from "./forms"
import { type Style, cells as cellsOf, columns as ch, num } from "./layout"
import { type Entry, PAGE, entriesOf, selectedAt } from "./list"
import { DRAWN, type Drawn, FIRST_ROWS, type Slice } from "./node"
import { colorVar } from "./palette"
import { ROWS, oneRow, width } from "./text"

/** The collection components. */
export const COLLECTIONS: readonly string[] = ["List", "Table", "Tree", "Tabs"]

type Props = Record<string, unknown>

const isObj = (v: unknown): v is Props => v !== null && typeof v === "object" && !Array.isArray(v)
const str = (v: unknown): string | undefined => (typeof v === "string" ? v : undefined)
const color = (name: string): string => colorVar(name)!

// Drawing

export const COLUMN: Style = { display: "flex", "flex-direction": "column" }

/** What `./node` gives a collection to draw with. */
export interface Env {
  path: number[]
  /** What it is called, for a screen reader. */
  label: string | undefined
  /** The room in cells, when it is known. */
  width: number | undefined
  /** The rows the page needs of it. */
  slice: Slice | undefined
  /** An id on the page for part `name` of it; none in a view without ids. */
  id(name: string | number): string | undefined
  /** Child `index`, as it is on the wire, in `room` cells; `rows`: at most this many. None when it is missing or hidden. */
  child(index: number, room: number | undefined, size: Style, rows?: number): Drawn[]
  /** The cells child `index` wants. */
  natural(index: number): number
  /** An element of the collection's own with a row of text. None once the view may draw no more. */
  part(tag: Drawn["tag"], text: string, style: Style): Drawn[]
  /** Takes one element of those the view may draw; false when there is none left. */
  take(): boolean
  /** Draws a row, on the selection's band or not. */
  band<T>(on: boolean, draw: () => T): T
  /** Says that the collection has `count` rows, more than a view is high otherwise. */
  tall(count: number): void
  /** The Tables of this view already read, by their props: a cell can name one more than once. */
  tables: Map<Props, TableModel>
}

/** Attributes without those that are not there. */
function attributes(all: Record<string, string | number | boolean | undefined>): Record<string, string> {
  return Object.fromEntries(Object.entries(all).flatMap(([key, v]) => (v === undefined || v === "" ? [] : [[key, String(v)]])))
}

/** Rows left out of a long collection, with their height. */
function gap(count: number, path: number[]): Drawn {
  return { tag: "div", class: "view-gap", style: { flex: "0 0 auto", height: `${count}lh` }, attrs: { role: "presentation" }, path, children: [] }
}

/**
 * The rows of a collection of `count`, `row` drawing each: all of a short
 * one, of a long one the slice the page asked for and always the selected
 * row `at`, which a screen reader is told of by its id.
 */
function rowsOf(count: number, at: number, env: Env, row: (i: number, fixed: Style) => Drawn): { kids: Drawn[]; total?: number } {
  const kids: Drawn[] = []
  if (count <= FIRST_ROWS) {
    for (let i = 0; i < count && env.take(); i++) kids.push(row(i, { "min-height": "1lh" }))
    return { kids }
  }
  env.tall(count)
  const fixed: Style = { height: "1lh", "min-height": "0", overflow: "hidden" }
  const first = Math.min(count, cellsAt(env.slice?.first ?? 0))
  const end = Math.min(count, Math.max(first, cellsAt(env.slice?.end ?? FIRST_ROWS)))
  let next = 0
  const draw = (i: number): boolean => {
    if (!env.take()) return false
    if (i > next) kids.push(gap(i - next, env.path))
    kids.push(row(i, fixed))
    next = i + 1
    return true
  }
  if (at >= 0 && at < first) draw(at)
  for (let i = first; i < end; i++) if (!draw(i)) break
  if (at >= next) draw(at)
  if (next < count) kids.push(gap(count - next, env.path))
  return { kids, total: count }
}

const cellsAt = (n: number): number => (Number.isFinite(n) ? Math.max(0, Math.floor(n)) : 0)

/** The element of a collection around its rows. */
function around(kids: Drawn[], env: Env, attrs: Record<string, string> | undefined, total?: number): Drawn {
  const out: Drawn = { tag: "div", style: { ...COLUMN, overflow: "hidden" }, path: env.path, children: kids }
  if (attrs) out.attrs = attrs
  if (total !== undefined) out.total = total
  return out
}

/** What stands in for a collection without items. */
const nothing = (p: Props, env: Env): Drawn => around(env.part("div", str(p.empty) ?? "", { ...ROWS, color: color("t3") }), env, undefined)

/** A dim item's text, whatever colours it has. The TUI's darker grey is too dark to read on a page. */
function dimmed(drawn: Drawn) {
  if (drawn.text) drawn.style = { ...drawn.style, color: color("t3") }
  drawn.children.forEach(dimmed)
}

const FILL: Style = { flex: "1 1 auto", "min-width": "0" }

/** A List: a row for each item, child i its content. What holds the view scrolls, not the List. */
function drawList(p: Props, env: Env): Drawn {
  const items = entriesOf(p.items)
  if (items.length === 0) return nothing(p, env)
  const at = selectedAt(items, p.selected)
  const { kids, total } = rowsOf(items.length, at, env, (i, height) => {
    const entry = items[i]!
    const style: Style = { display: "flex", flex: "0 0 auto", ...height, "padding-left": ch(2 * entry.depth) }
    if (i === at) style["background-color"] = color("sel_bg")
    const children = env.band(i === at, () => env.child(entry.index, inside(env.width, 2 * entry.depth), FILL))
    if (entry.dim) children.forEach(dimmed)
    const place = items.length > FIRST_ROWS ? { "aria-posinset": i + 1, "aria-setsize": items.length } : {}
    const attrs = attributes({ ...(entry.heading ? { role: "presentation" } : { role: "option", "aria-selected": i === at, ...place }), id: env.id(entry.index) })
    return { tag: "div", class: "view-item", style, attrs, ...(entry.heading ? {} : { item: entry.id }), path: env.path, children }
  })
  const active = items[at] && env.id(items[at].index)
  return around(kids, env, attributes({ role: "listbox", tabindex: 0, "aria-label": env.label, "aria-activedescendant": active }), total)
}

const inside = (room: number | undefined, less: number): number | undefined => (room === undefined ? undefined : Math.max(0, room - less))

// Tree

/** The ids a Tree has open. */
function openOf(v: unknown): Record<string, boolean> {
  return isObj(v) ? (Object.fromEntries(Object.entries(v).filter(([, on]) => typeof on === "boolean")) as Record<string, boolean>) : {}
}

const isOpen = (open: Record<string, boolean>, id: string) => Object.hasOwn(open, id) && open[id] === true

interface ShownTree {
  items: Entry[]
  /** The places of those with children. */
  parents: ReadonlySet<number>
  at: number
  open: Record<string, boolean>
}

/** A Tree's items that show: those under no closed node. A selection hidden under a closed node is its closest shown parent. */
function shownTree(p: Props): ShownTree {
  const all = entriesOf(p.items)
  const open = openOf(p.open)
  const parents = new Set(all.filter((item, i) => (all[i + 1]?.depth ?? -1) > item.depth).map((item) => item.index))
  const items: Entry[] = []
  const shown = new Set<string>()
  let hidden = Infinity
  for (const item of all) {
    if (item.depth > hidden) continue
    hidden = parents.has(item.index) && !isOpen(open, item.id) ? item.depth : Infinity
    items.push({ ...item, heading: false })
    shown.add(item.id)
  }
  let i = all.findIndex((item) => item.id === p.selected)
  while (i >= 0 && !shown.has(all[i]!.id)) {
    const { depth } = all[i]!
    do i--
    while (i >= 0 && all[i]!.depth >= depth)
  }
  return { items, parents, at: selectedAt(items, all[i]?.id), open }
}

function drawTree(p: Props, env: Env): Drawn {
  const { items, parents, at, open } = shownTree(p)
  if (items.length === 0) return around([], env, undefined)
  const { kids, total } = rowsOf(items.length, at, env, (i, height) => {
    const entry = items[i]!
    const style: Style = { display: "flex", flex: "0 0 auto", "box-sizing": "border-box", ...height, padding: `0 1ch 0 ${ch(1 + 2 * entry.depth)}` }
    if (i === at) style["background-color"] = color("sel_bg")
    const parent = parents.has(entry.index)
    const on = parent && isOpen(open, entry.id)
    const arrow = env.part("span", parent ? (on ? "▾" : "▸") : "", { flex: `0 0 ${ch(2)}`, color: color("t3") })
    for (const a of arrow) {
      // The row itself says whether it is open.
      a.attrs = { "aria-hidden": "true" }
      if (parent) Object.assign(a, { class: "view-twist", item: entry.id, twist: true })
    }
    const content = env.band(i === at, () => env.child(entry.index, inside(env.width, 4 + 2 * entry.depth), FILL))
    if (entry.dim) content.forEach(dimmed)
    const attrs = attributes({ role: "treeitem", "aria-level": entry.depth + 1, "aria-expanded": parent ? on : undefined, "aria-selected": i === at, id: env.id(entry.index) })
    return { tag: "div", class: "view-line", style, attrs, item: entry.id, path: env.path, children: [...arrow, ...content] }
  })
  const active = items[at] && env.id(items[at].index)
  return around(kids, env, attributes({ role: "tree", tabindex: 0, "aria-label": env.label, "aria-activedescendant": active }), total)
}

// Table

/** A cell, glyph or mark: text, or the child it names. */
type Cell = string | { node: number }

interface TableRow extends Entry {
  cells: Record<string, Cell>
  glyph?: Cell
  mark?: Cell
}

function cellOf(v: unknown): Cell | undefined {
  if (typeof v === "string") return oneRow(v)
  return isObj(v) && Number.isSafeInteger(v.node) && (v.node as number) >= 0 ? { node: v.node as number } : undefined
}

function tableRows(v: unknown): TableRow[] {
  return entriesOf(v).map((entry) => {
    const row = (v as Props[])[entry.index]!
    const cells: Record<string, Cell> = Object.create(null)
    for (const [key, given] of Object.entries(isObj(row.cells) ? row.cells : {})) {
      const cell = cellOf(given)
      if (cell !== undefined) cells[key] = cell
    }
    return { ...entry, cells, glyph: cellOf(row.glyph), mark: cellOf(row.mark) }
  })
}

/** A Table as it is laid out, once for each draw. */
export interface TableModel {
  rows: TableRow[]
  columns: Column[]
  /** What each column's content takes, within its bounds. */
  wants: Map<Column, number>
  /** Whether any row has a mark or a glyph: without, there is no room for one. */
  marks: boolean
  glyphs: boolean
  /** The cells before the first column. */
  lead: number
}

/** The most columns a Table has, and the most cells one is wide. */
export const MAX_COLUMNS = 64
const MAX_COLUMN = 1000

/** A Table's `columns` that count, each key once: every one goes over all the rows. */
function columnsOf(v: unknown): (Props & { key: string })[] {
  const found = new Map<string, Props & { key: string }>()
  for (const given of Array.isArray(v) ? (v as unknown[]) : []) {
    if (found.size >= MAX_COLUMNS) break
    if (isObj(given) && typeof given.key === "string" && !found.has(given.key)) found.set(given.key, given as Props & { key: string })
  }
  return [...found.values()]
}

/** The cells before a Table's row, and after it. */
const PAD = 1

/** A column is a little wider than its cells, of the gap after it: at exactly its width a text can still be cut, as widths are rounded. */
const SPARE = 0.25

/** What a row's first cell gives up of its column to the row's indent, or gains without a glyph (a heading that brings none). */
const indent = (row: TableRow, glyphs: boolean) => 2 * row.depth - (glyphs && row.heading && row.glyph === undefined ? 2 : 0)

/**
 * Reads a Table. A fixed column has its widest cell (and its title, with
 * the header on), at most its `max` and at least its `min`; a flex one with
 * no `min` has its title, else 1. A flex column's `min` is at most half its
 * `max`, so at its `max` it is never short of room.
 */
function tableOf(p: Props, env: Pick<Env, "natural" | "tables">): TableModel {
  const known = env.tables.get(p)
  if (known) return known
  const rows = tableRows(p.rows)
  const marks = rows.some((r) => r.mark !== undefined)
  const glyphs = rows.some((r) => r.glyph !== undefined)
  const model: TableModel = { rows, columns: [], wants: new Map(), marks, glyphs, lead: (marks ? 2 : 0) + (glyphs ? 2 : 0) }
  // A Table inside one of its own cells cannot be: this is only for the same props twice.
  env.tables.set(p, model)
  for (const given of columnsOf(p.columns)) {
    const { key } = given
    const title = typeof given.title === "string" ? oneRow(given.title) : undefined
    const titled = p.header === true && title ? width(title, MAX_COLUMN) : 0
    const first = model.columns.length === 0
    let widest = 0
    for (const row of rows) {
      const cell = row.cells[key]
      const wide = cell === undefined ? 0 : typeof cell === "string" ? width(cell, MAX_COLUMN) : env.natural(cell.node)
      widest = Math.max(widest, wide + (first ? indent(row, glyphs) : 0))
    }
    const bound = (v: unknown) => (num(v) === undefined ? undefined : Math.min(MAX_COLUMN, cellsOf(v)))
    const [least, most] = [bound(given.min), bound(given.max)]
    const fits = Math.min(most ?? MAX_COLUMN, Math.max(1, titled, widest))
    const flex = given.flex === true
    let min = flex ? (least ?? Math.max(1, titled)) : Math.max(least ?? 0, fits)
    if (flex && most !== undefined) min = Math.max(1, Math.min(min, Math.floor(most / 2)))
    const column: Column = { key, min }
    if (title !== undefined) column.title = title
    if (given.align === "left" || given.align === "right") column.align = given.align
    if (most !== undefined) column.max = Math.max(min, most)
    if (flex) column.flex = true
    if (num(given.drop) !== undefined) column.drop = num(given.drop)
    model.columns.push(column)
    // At least twice its `min`: at the width a Table asks for, no column goes.
    model.wants.set(column, Math.max(flex ? 2 * min : min, Math.min(column.max ?? Infinity, Math.max(titled, widest))))
  }
  return model
}

/** The cells a Table's columns want, with what is between and around them. */
function tableWidth({ columns, wants, lead }: TableModel): number {
  return 2 * PAD + lead + columns.reduce((sum, c) => sum + wants.get(c)!, 0) + GAP * Math.max(0, columns.length - 1)
}

function drawTable(p: Props, env: Env): Drawn {
  const table = tableOf(p, env)
  const { rows, lead, marks, glyphs } = table
  if (rows.length === 0) return nothing(p, env)
  const placed = placeColumns(table.columns, Math.max(0, (env.width ?? tableWidth(table)) - 2 * PAD - lead), table.wants)
  const at = selectedAt(rows, p.selected)
  const headed = p.header === true && table.columns.some((c) => c.title)

  /** The size of column `k`'s cells, the same in every row, so that they stand under each other. The first holds what is before it too. */
  const slot = ({ column, width: w }: Placed, k: number): Style => {
    const more = k === 0 ? lead : 0
    const out: Style = { flex: `${column.flex ? 1 : 0} 1 ${ch(w + more + SPARE)}`, "min-width": "0", overflow: "hidden" }
    if (column.flex && column.max !== undefined) out["max-width"] = ch(column.max + more + SPARE)
    if (k > 0) out["margin-left"] = ch(GAP - SPARE)
    if (column.align === "right") out["text-align"] = "right"
    return out
  }
  /** `cell` in `room` cells, as an element of `size`. */
  const draw = (cell: Cell | undefined, room: number, size: Style): Drawn[] =>
    cell === undefined ? [] : typeof cell === "string" ? env.part("div", cell, { ...ROWS, ...size }) : env.child(cell.node, room, size, 1)
  /** The room of a sign, that of another font may be a little wider than a cell. */
  const fixed = (cells: number): Style => ({ flex: `0 0 ${ch(cells)}`, width: ch(cells), overflow: "visible" })

  const cell = (i: number, pc: Placed, k: number): Drawn[] => {
    const row = rows[i]!
    const size = slot(pc, k)
    const given = row.cells[pc.column.key]
    const role = (made: Drawn[]) => made.map((d): Drawn => ({ ...d, class: d.class ?? "view-cell", attrs: { ...d.attrs, role: "gridcell" } }))
    if (given === undefined || typeof given === "string") {
      if (k > 0 || (lead === 0 && row.depth === 0)) return role(env.part("div", given ?? "", { ...ROWS, ...size }))
    }
    if (!env.take()) return []
    const kids: Drawn[] = []
    let room = pc.width
    if (k === 0) {
      room -= indent(row, glyphs)
      if (marks) kids.push(...(row.mark === undefined ? env.part("span", "", fixed(2)) : draw(row.mark, 1, fixed(2))))
      if (row.depth > 0) {
        const next = rows[i + 1]
        const line = `${"  ".repeat(row.depth - 1)}${!next || next.depth < row.depth ? "└" : "├"} `
        kids.push(...env.part("span", line, { ...fixed(2 * row.depth), "white-space": "pre", color: color("t4") }).map((d): Drawn => ({ ...d, attrs: { "aria-hidden": "true" } })))
      }
      if (glyphs && !(row.heading && row.glyph === undefined)) kids.push(...(row.glyph === undefined ? env.part("span", "", fixed(2)) : draw(row.glyph, 1, fixed(2))))
    }
    kids.push(...draw(given, Math.max(0, room), FILL))
    return [{ tag: "div", class: "view-cell", style: { ...size, display: "flex" }, attrs: { role: "gridcell" }, path: env.path, children: kids }]
  }

  const line: Style = { display: "flex", flex: "0 0 auto", "box-sizing": "border-box", height: "1lh", overflow: "hidden", padding: `0 ${ch(PAD - SPARE)} 0 ${ch(PAD)}` }
  const { kids, total } = rowsOf(rows.length, at, env, (i) => {
    const row = rows[i]!
    const style: Style = { ...line }
    if (i === at) style["background-color"] = color("sel_bg")
    const children = env.band(i === at, () => placed.flatMap((pc, k) => cell(i, pc, k)))
    if (row.dim) children.forEach(dimmed)
    const attrs = attributes({ role: "row", "aria-rowindex": i + (headed ? 2 : 1), "aria-selected": row.heading ? undefined : i === at, id: env.id(row.index) })
    return { tag: "div", class: "view-line", style, attrs, ...(row.heading ? {} : { item: row.id }), path: env.path, children }
  })
  if (headed && env.take()) {
    const titles = placed.flatMap((pc, k) => {
      const style: Style = { ...ROWS, ...slot(pc, k), color: color("t3"), "box-sizing": "border-box" }
      if (k === 0 && lead > 0) style["padding-left"] = ch(lead)
      return env.part("div", pc.column.title ?? "", style).map((d): Drawn => ({ ...d, class: "view-cell", attrs: { role: "columnheader" } }))
    })
    kids.unshift({ tag: "div", class: "view-head", style: line, attrs: { role: "row", "aria-rowindex": "1" }, path: env.path, children: titles })
  }
  const active = rows[at] && env.id(rows[at].index)
  const attrs = attributes({ role: "grid", tabindex: 0, "aria-label": env.label, "aria-rowcount": rows.length + (headed ? 1 : 0), "aria-activedescendant": active })
  return around(kids, env, attrs, total)
}

// Tabs

interface Tab {
  id: string
  title: string
  badge?: string
}

function tabsOf(v: unknown): Tab[] {
  const seen = new Set<string>()
  return (Array.isArray(v) ? (v as unknown[]) : []).flatMap((tab): Tab[] => {
    if (!isObj(tab) || typeof tab.id !== "string" || typeof tab.title !== "string" || seen.has(tab.id)) return []
    seen.add(tab.id)
    return [{ id: tab.id, title: oneRow(tab.title), ...(str(tab.badge) ? { badge: oneRow(tab.badge as string) } : {}) }]
  })
}

const selectedTab = (tabs: Tab[], selected: unknown): number =>
  Math.max(
    0,
    tabs.findIndex((tab) => tab.id === selected),
  )

/** The child that is a Tabs' content. */
const CONTENT = 0

/** A Tabs: its titles, which have the focus as one, and under them the content of the selected one. */
function drawTabs(p: Props, env: Env): Drawn {
  const tabs = tabsOf(p.tabs)
  const at = selectedTab(tabs, p.selected)
  const [active, panel] = [env.id(`t${at}`), env.id("p")]
  const titles: Drawn[] = []
  for (const [i, tab] of tabs.entries()) {
    if (!env.take()) break
    const on = i === at
    const title: Style = on ? { color: color("accent"), "font-weight": "bold" } : { color: color("t3") }
    const children = env.part("span", tab.title, title)
    if (tab.badge) children.push(...env.part("span", tab.badge, { color: color("t2"), "margin-left": ch(1) }))
    const attrs = attributes({ role: "tab", "aria-selected": on, "aria-controls": on ? panel : undefined, id: env.id(`t${i}`) })
    titles.push({ tag: "div", class: "view-tab", style: { flex: "0 0 auto", padding: `0 ${ch(1)}` }, attrs, item: tab.id, path: env.path, children })
  }
  const kids: Drawn[] = []
  if (env.take()) {
    const attrs = attributes({ role: "tablist", tabindex: 0, "aria-label": env.label, "aria-activedescendant": tabs.length > 0 ? active : undefined })
    kids.push({ tag: "div", class: "view-titles", style: { display: "flex", flex: "0 0 auto", "flex-wrap": "wrap" }, attrs, path: env.path, children: titles })
  }
  if (env.take()) {
    const attrs = attributes({ role: "tabpanel", "aria-labelledby": tabs.length > 0 ? active : undefined, id: panel })
    kids.push({ tag: "div", class: "view-panel", style: { ...COLUMN, flex: "1 1 auto", "min-height": "0" }, attrs, path: env.path, children: env.child(CONTENT, env.width, { flex: "0 0 auto", "min-width": "0" }) })
  }
  return around(kids, env, undefined)
}

/** Collection `t` with props `p`. */
export function drawCollection(t: string, p: Props, env: Env): Drawn {
  switch (t) {
    case "List":
      return drawList(p, env)
    case "Table":
      return drawTable(p, env)
    case "Tree":
      return drawTree(p, env)
    default:
      return drawTabs(p, env)
  }
}

/** The cells collection `t` wants. */
export function measureCollection(t: string, p: Props, env: Pick<Env, "natural" | "tables">): number {
  const empty = width(oneRow(str(p.empty) ?? ""))
  const widest = (items: readonly Entry[], more: number) => items.reduce((most, item) => Math.max(most, more + 2 * item.depth + env.natural(item.index)), 0)
  switch (t) {
    case "List": {
      const items = entriesOf(p.items)
      return items.length === 0 ? empty : widest(items, 0)
    }
    case "Tree":
      // With what is closed: opening a node makes it no wider.
      return widest(entriesOf(p.items), 4)
    case "Table": {
      const table = tableOf(p, env)
      return table.rows.length === 0 ? Math.max(empty, tableWidth(table)) : tableWidth(table)
    }
    default: {
      const titles = tabsOf(p.tabs).reduce((sum, tab) => sum + 2 + width(tab.title) + (tab.badge ? 1 + width(tab.badge) : 0), 0)
      return Math.max(titles, env.natural(CONTENT))
    }
  }
}

// Keys

/** What a key or a press did to the node at `path`. */
export interface KeyResult {
  path: number[]
  /** Props to set at once in the page's copy of the tree. */
  set?: Record<string, unknown>
  event?: { event: ViewEventKind; value?: unknown }
  /** Where the focus went, when it moved: the path of a field or a collection, or a Form's own for its submit button (`CANCEL`). */
  focus?: number[]
}

export interface KeyOptions {
  /** The path of the node with the focus. Default: every collection, the innermost first. */
  focus?: number[]
  /** The rows page up and page down move. */
  page?: number
  /** The components the page declared. Default all it draws. */
  components?: readonly string[]
}

/** The node at `path`; none when the tree has no such one. */
export function nodeAt(tree: ViewNode, path: readonly number[]): ViewNode | undefined {
  let node: ViewNode | undefined = tree
  for (const i of path) node = node?.c?.[i]
  return node
}

const propsOf = (node: ViewNode): Props => (isObj(node.p) ? node.p : {})
const kidsOf = (node: ViewNode): unknown[] => (Array.isArray(node.c) ? node.c : [])

/** The children a node draws, by index: a collection draws only some (a Tabs its content, a Tree the items it shows); a fallback none. */
function drawnKids(t: string, node: ViewNode): number[] {
  const p = propsOf(node)
  switch (t) {
    case "List":
      return entriesOf(p.items).map((item) => item.index)
    case "Tree":
      return shownTree(p).items.map((item) => item.index)
    case "Table": {
      const keys = columnsOf(p.columns).map(({ key }) => key)
      const found = tableRows(p.rows).flatMap((row) => [...keys.map((key) => row.cells[key]), row.glyph, row.mark])
      return [...new Set(found.flatMap((cell) => (typeof cell === "object" ? [cell.node] : [])))].sort((a, b) => a - b)
    }
    case "Tabs":
      return [CONTENT]
    default:
      return SCHEMA.components[t]?.children ? [...kidsOf(node).keys()] : []
  }
}

/** What takes keys: the collections, Forms and fields. */
const TAKERS: ReadonlySet<string> = new Set([...COLLECTIONS, "Form", ...FIELDS])

interface Taker {
  path: number[]
  /** What it is drawn as. */
  t: string
  node: ViewNode
}

/** The nodes drawn in `tree` that take keys, parents before their children. */
function takers(tree: ViewNode, known: ReadonlySet<string>): Taker[] {
  const out: Taker[] = []
  const walk = (node: unknown, path: number[]) => {
    if (!isObj(node)) return
    const one = node as unknown as ViewNode
    const p = propsOf(one)
    if (p.visible === false) return
    const t = drawnAs(typeof one.t === "string" ? one.t : "", p, known)
    if (!t) return
    if (TAKERS.has(t)) out.push({ path, t, node: one })
    for (const i of drawnKids(t, one)) walk(kidsOf(one)[i], [...path, i])
  }
  walk(tree, [])
  return out
}

const prefixOf = (root: readonly number[], path: readonly number[]) => root.length <= path.length && root.every((i, at) => path[at] === i)

/**
 * What key `key` (as h7-protocol names it: `down`, `ctrl+s`, `enter`) does
 * in the view: of the collections, Forms and fields around the focus, the
 * innermost that takes it; `undefined` when none does, and the key is the
 * page's, or what a field's control does itself.
 */
export function viewKey(tree: ViewNode, key: string, options: KeyOptions = {}): KeyResult | undefined {
  const { focus, page = PAGE } = options
  const known = new Set(options.components ?? DRAWN)
  const found = takers(tree, known)
    .filter((x) => (focus ? prefixOf(x.path, focus) : !FIELDS.includes(x.t)))
    .map((x, i) => ({ ...x, i }))
    .sort((a, b) => b.path.length - a.path.length || a.i - b.i)
  // What is typed in a field is not for the List it stands in.
  const typing = focus !== undefined && found.some((x) => FIELDS.includes(x.t) && x.path.length === focus.length)
  for (const { path, t, node } of found) {
    const p = propsOf(node)
    if (t === "Form") {
      const fields = formFields(node, path, known, (name, at) => (COLLECTIONS.includes(name) ? drawnKids(name, at) : undefined))
      const did = formKey(path, fields, focus, key, p.cancel === true)
      if (did) return did
    } else if (FIELDS.includes(t)) {
      const did = fieldKey(t, p, path, key)
      if (did) return did
    } else if (!typing) {
      // In a Form Tab is never a Tabs' key: it goes on to the next field.
      if (t === "Tabs" && key.endsWith("tab") && found.some((x) => x.t === "Form" && x.path.length < path.length)) continue
      const did = collectionKey(t, p, key, page)
      if (did) return { path, ...did }
    }
  }
  return undefined
}

type Did = Omit<KeyResult, "path">

const select = (id: string): Did => ({ set: { selected: id }, event: { event: "select", value: id } })

/** What row or tab `id` of the collection at `path` does when it is chosen. */
export const selects = (path: number[], id: string): KeyResult => ({ path, ...select(id) })

function toggle(open: Record<string, boolean>, id: string, on = !isOpen(open, id)): Did {
  const next = { ...open, [id]: on }
  return { set: { open: next }, event: { event: "toggle", value: next } }
}

/** Moves the selection among `items`, over the headings. */
function listKey(items: readonly Entry[], selected: unknown, key: string, page: number): Did | undefined {
  const at = selectedAt(items, selected)
  if (at < 0) return undefined
  if (key === "enter") return { event: { event: "activate", value: items[at]!.id } }
  const can = items.filter((item) => !item.heading)
  const from = can.indexOf(items[at]!)
  const to: Record<string, number> = { up: from - 1, k: from - 1, down: from + 1, j: from + 1, pageup: from - page, pagedown: from + page, home: 0, end: can.length - 1 }
  if (!Object.hasOwn(to, key)) return undefined
  const next = can[Math.min(can.length - 1, Math.max(0, to[key]!))]!
  // At an end the key is still taken, so that it goes on to nothing else.
  return next === items[at] ? {} : select(next.id)
}

function treeKey(p: Props, key: string, page: number): Did | undefined {
  const { items, parents, at, open } = shownTree(p)
  const item = items[at]
  if (!item) return undefined
  const parent = parents.has(item.index)
  const on = isOpen(open, item.id)
  switch (key) {
    case "right":
    case "l":
      if (!parent) return {}
      return on ? select(items[at + 1]!.id) : toggle(open, item.id, true)
    case "left":
    case "h": {
      if (parent && on) return toggle(open, item.id, false)
      const above = items.slice(0, at).findLast((x) => x.depth < item.depth)
      return above ? select(above.id) : {}
    }
    case " ":
    case "space":
      return parent ? toggle(open, item.id) : {}
    default:
      return listKey(items, item.id, key, page)
  }
}

function tabsKey(p: Props, key: string): Did | undefined {
  const tabs = tabsOf(p.tabs)
  const by = { right: 1, tab: 1, left: -1, "shift+tab": -1 }[key]
  if (tabs.length === 0 || by === undefined) return undefined
  const at = selectedTab(tabs, p.selected)
  const to = (at + by + tabs.length) % tabs.length
  return to === at ? {} : select(tabs[to]!.id)
}

function collectionKey(t: string, p: Props, key: string, page: number): Did | undefined {
  switch (t) {
    case "List":
      return listKey(entriesOf(p.items), p.selected, key, page)
    case "Table":
      return listKey(entriesOf(p.rows), p.selected, key, page)
    case "Tree":
      return treeKey(p, key, page)
    default:
      return tabsKey(p, key)
  }
}
