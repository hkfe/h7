// Components wave B, the collections: List, Table, Tree and Tabs (design
// §6.2). `./node` draws them through here, and here too is how the
// keyboard drives them.
//
// On the wire a collection's items are data in its props and their
// content is its children:
//
// - List: `items: [{id, depth?, heading?, dim?}]`; child i is item i's content.
// - Tree: `items` as a List's, in order, each node's children after it one
//   deeper; `open: {id: true}`. Nodes are closed unless open.
// - Table: `columns: [{key, title?, align?, min?, max?, flex?, drop?}]` and
//   `rows: [{id, cells: {key: text | {node: i}}, glyph?, mark?, depth?,
//   heading?, dim?}]`; `{node: i}` draws child i in that place.
// - Tabs: `tabs: [{id, title, badge?}]`; the first child is the content.
//
// Ids are unique within a collection: a later entry with an id already
// seen is dropped.
//
// This differs from the Luau sketch (`apis/ui/View.d.luau`) on purpose: a
// Tree's `Nodes` (each with `Content` and nested `Children`) go on the
// wire flat, as `items` in order with a depth, the contents as children;
// a Tabs' `Content` is its first child. Plugins write the Luau shape; the
// server maps it to this one.
//
// `selected` (and a Tree's `open`) is two-way. A key moves it here: the
// client sets the prop in its own copy of the tree (`KeyResult.set`) and
// sends the event (`select` with the id, `toggle` with the new `open`,
// `activate` with the id); the server echoes the value it keeps. A list
// longer than its rows scrolls to keep the selection in sight, with
// `↑ N more` and `↓ N more` rows; the scroll is not kept between renders.

import type { ViewEventKind, ViewNode } from "../protocol"
import { type Placed, cutSpans, placeColumns } from "../ui/list"
import { COMPONENT_NAMES, SCHEMA, drawnAs } from "./components"
import { FIELDS, fieldKey, formFields, formKey } from "./forms"
import { type Grid, fromLines, grid, under } from "./layout"
import type { Drawn } from "./node"
import { type Line, type Style, oneRow, plain, span, width } from "./text"

/** The collection components. */
export const COLLECTIONS: readonly string[] = ["List", "Table", "Tree", "Tabs"]

/** What `./node` gives a collection to draw its children with. */
export interface Env {
  /** Child `index` drawn `w` wide, `h` rows high if given (else as high as it needs), within `max` rows; nothing if it is missing or hidden. */
  child(index: number, w: number, h: number | undefined, max: number): Drawn | undefined
  /** Child `index` drawn in one row `w` wide. */
  cell(index: number, w: number): Drawn | undefined
  /** The columns child `index` wants when it has at most `rows` rows. */
  natural(index: number, rows: number): number
  /** Draws `child` into `into` at `x`, `y`, with its hits. */
  place(into: Drawn, child: Drawn, x: number, y: number): void
  /** A client without colour. */
  mono: boolean
}

type Props = Record<string, unknown>
type Obj = Record<string, unknown>

const isObj = (v: unknown): v is Obj => v !== null && typeof v === "object" && !Array.isArray(v)
const num = (v: unknown): number | undefined => (typeof v === "number" && Number.isFinite(v) ? v : undefined)
const str = (v: unknown): string | undefined => (typeof v === "string" ? v : undefined)

/** The deepest an item is indented. */
export const MAX_DEPTH = 16
/** The rows page up and page down move, by default. */
export const PAGE = 10

const depthOf = (v: unknown) => Math.min(MAX_DEPTH, Math.max(0, Math.floor(num(v) ?? 0)))

/** `▌ ` before each List and Tree item. */
const LEAD = 2

const T3: Style = { fg: "t3" }

/** One item of a List or Tree, or a row of a Table: `index` is its place in the prop, and the child of its content. */
interface Item {
  id: string
  index: number
  depth: number
  heading: boolean
  dim: boolean
}

function itemOf(x: unknown, index: number): Item | undefined {
  if (!isObj(x) || typeof x.id !== "string") return undefined
  return { id: x.id, index, depth: depthOf(x.depth), heading: x.heading === true, dim: x.dim === true }
}

/** `list` with each id only once: a later entry with an id already seen is dropped, so a key can always move past it. */
function unique<T extends { id: string }>(list: T[]): T[] {
  const seen = new Set<string>()
  return list.filter((x) => !seen.has(x.id) && seen.add(x.id))
}

/** A List's or Tree's items; an entry that is not an object with an id, or that repeats one, is skipped. */
function itemsOf(v: unknown): Item[] {
  if (!Array.isArray(v)) return []
  return unique(v.flatMap((x, i) => itemOf(x, i) ?? []))
}

/** The index of the selected item: the one `selected` names, else the first that is not a heading; -1 for none. */
function selectedAt(items: Item[], selected: unknown): number {
  const at = typeof selected === "string" ? items.findIndex((i) => i.id === selected && !i.heading) : -1
  return at >= 0 ? at : items.findIndex((i) => !i.heading)
}

// Drawing

/** A collection's rows, scrolled: the items shown, and how many are hidden above and below. */
interface Window {
  top: number
  end: number
}

/** The items of `count` shown in `room` rows with item `sel` in sight; a marker row takes one item's place. */
function scrollTo(count: number, room: number, sel: number): Window {
  if (count <= room) return { top: 0, end: count }
  // Under three rows a marker would leave no room for the selection: no markers.
  if (room < 3) {
    const top = Math.max(0, Math.min(sel - room + 1, count - room))
    return { top, end: top + room }
  }
  let top = 0
  let shown = room
  // Settle the markers and the scroll together: each marker takes a row.
  for (let i = 0; i < 4; i++) {
    shown = Math.max(1, room - (top > 0 ? 1 : 0))
    shown = Math.max(1, shown - (top + shown < count ? 1 : 0))
    if (sel >= top + shown) top = sel - shown + 1
    else if (sel < top) top = sel
    top = Math.max(0, Math.min(top, count - shown))
  }
  return { top, end: top + shown }
}

/** A line as a drawn row `w` wide. */
function lineRow(line: Line, w: number): Drawn {
  return { g: fromLines([line], w), hits: [] }
}

/** Rows one under another, `h` high if given. */
function column(rows: Drawn[], w: number, h: number | undefined, env: Env): Drawn {
  const out: Drawn = { g: grid(w, h ?? rows.length), hits: [] }
  rows.forEach((r, y) => env.place(out, r, 0, y))
  return out
}

/** The `empty` text, or no rows. */
function emptyRows(p: Props, w: number, h: number | undefined, max: number, env: Env): Drawn {
  const text = str(p.empty)
  const rows = text && w > 0 && max > 0 ? [lineRow(cutSpans([span(`  ${oneRow(text)}`, env.mono ? undefined : T3)], w), w)] : []
  return column(rows, w, h, env)
}

/** The columns the `empty` text wants, as `emptyRows` draws it. */
function emptyWidth(p: Props): number {
  const text = str(p.empty)
  return text ? 2 + width(oneRow(text)) : 0
}

/** A `↑ N more` or `↓ N more` row. */
function moreRow(arrow: string, n: number, w: number, env: Env): Drawn {
  return lineRow(cutSpans([span(`${" ".repeat(LEAD)}${arrow} ${n} more`, env.mono ? undefined : T3)], w), w)
}

/** `rows` in `h` rows (else as many as fit in `max`), scrolled to row `sel`. */
function scrolled(count: number, sel: number, w: number, h: number | undefined, max: number, row: (i: number) => Drawn, env: Env, before: Drawn[] = []): Drawn {
  const room = Math.max(0, (h ?? Math.min(count + before.length, max)) - before.length)
  const { top, end } = scrollTo(count, room, Math.max(0, sel))
  const rows = [...before]
  const marks = room >= 3
  if (marks && top > 0) rows.push(moreRow("↑", top, w, env))
  for (let i = top; i < end; i++) rows.push(row(i))
  if (marks && end < count) rows.push(moreRow("↓", count - end, w, env))
  return column(rows.slice(0, before.length + room), w, h, env)
}

/** A row's dim: its drawn text in `t4` (dim without colour). */
function dimmed(g: Grid, mono: boolean): void {
  for (const row of g.rows) {
    row.forEach((c, x) => {
      if (!c || c.c.trim() === "") return
      const { bold: _, ...rest } = c.style ?? {}
      row[x] = { ...c, style: mono ? { ...rest, dim: true } : { ...rest, fg: "t4" } }
    })
  }
}

/** The selected row's mark `▌` at the left, and its band under the whole row. */
function selectRow(row: Drawn, env: Env): void {
  const cells = row.g.rows[0]
  if (cells && row.g.w > 0) cells[0] = { c: "▌", style: env.mono ? { bold: true } : { fg: "accent" } }
  if (!env.mono) under(row.g, { bg: "sel_bg" })
}

/** One List or Tree item's row: the lead, `pre` (a Tree's arrow) after the indent, then its content. */
function itemRow(item: Item, selected: boolean, pre: Line, w: number, env: Env): Drawn {
  const row: Drawn = { g: grid(w, 1), hits: [] }
  const indent = LEAD + 2 * item.depth
  if (pre.length > 0) env.place(row, lineRow(pre, Math.max(0, w - indent)), indent, 0)
  const at = indent + width(plain(pre))
  const content = at < w ? env.cell(item.index, w - at) : undefined
  if (content) env.place(row, content, at, 0)
  if (item.dim) dimmed(row.g, env.mono)
  if (selected) selectRow(row, env)
  return row
}

export function drawList(p: Props, w: number, h: number | undefined, max: number, env: Env): Drawn {
  const items = itemsOf(p.items)
  if (items.length === 0) return emptyRows(p, w, h, max, env)
  const sel = selectedAt(items, p.selected)
  return scrolled(items.length, sel, w, h, max, (i) => itemRow(items[i]!, i === sel, [], w, env), env)
}

/** The ids a Tree has open. */
function openOf(v: unknown): Record<string, boolean> {
  if (!isObj(v)) return {}
  const out: Record<string, boolean> = {}
  for (const [id, on] of Object.entries(v)) if (typeof on === "boolean") out[id] = on
  return out
}

const isOpen = (open: Record<string, boolean>, id: string) => Object.hasOwn(open, id) && open[id] === true

/**
 * A Tree's items that show: those under no closed node; whether each has
 * children; and the selected one. A selection hidden under a closed node
 * is its closest shown parent.
 */
function shownTree(p: Props): { items: Item[]; parents: Set<number>; sel: number } {
  const all = itemsOf(p.items)
  const open = openOf(p.open)
  const parents = new Set<number>()
  all.forEach((item, i) => {
    if ((all[i + 1]?.depth ?? -1) > item.depth) parents.add(item.index)
  })
  const items: Item[] = []
  let hideBelow = Number.POSITIVE_INFINITY
  for (const item of all) {
    if (item.depth > hideBelow) continue
    hideBelow = Number.POSITIVE_INFINITY
    items.push({ ...item, heading: false })
    if (parents.has(item.index) && !isOpen(open, item.id)) hideBelow = item.depth
  }
  let id = p.selected
  const at = all.findIndex((i) => i.id === id)
  if (at >= 0 && !items.some((i) => i.id === id)) {
    let depth = all[at]!.depth
    for (let i = at - 1; i >= 0; i--) {
      if (all[i]!.depth >= depth) continue
      depth = all[i]!.depth
      id = all[i]!.id
      if (items.some((x) => x.id === id)) break
    }
  }
  return { items, parents, sel: selectedAt(items, id) }
}

export function drawTree(p: Props, w: number, h: number | undefined, max: number, env: Env): Drawn {
  const { items, parents, sel } = shownTree(p)
  if (items.length === 0) return column([], w, h, env)
  const open = openOf(p.open)
  const arrow = (item: Item): Line => {
    if (!parents.has(item.index)) return [span("  ")]
    return [span(isOpen(open, item.id) ? "▾" : "▸", env.mono ? undefined : T3), span(" ")]
  }
  return scrolled(items.length, sel, w, h, max, (i) => itemRow(items[i]!, i === sel, arrow(items[i]!), w, env), env)
}

// Table

/** A Table's column, as the v1 list lays it out (`ui/list`), and its title. */
interface Col {
  key: string
  title?: string
  align?: "left" | "right"
  min: number
  max?: number
  flex?: boolean
  drop?: number
}

/** The columns `cellWidth` wants for a cell. */
type CellWidth = (c: Cell | undefined) => number

function cellWidthOf(env: Env): CellWidth {
  return (c) => (c === undefined ? 0 : typeof c === "string" ? width(c) : env.natural(c.node, 1))
}

/**
 * A Table's columns. A fixed column has its widest cell (and its title,
 * with the header on), at most its `max`, and at least its `min`; a flex one with no
 * `min` has its title with the header on, else 1. A flex column's `min` is
 * at most half its `max`, so at its `max` it is never short of room.
 */
function columnsOf(p: Props, rows: TableRow[], cellWidth: CellWidth): Col[] {
  const v = p.columns
  if (!Array.isArray(v)) return []
  let first = true
  return v.flatMap((x): Col[] => {
    if (!isObj(x) || typeof x.key !== "string") return []
    // The first column takes each row's indent, so counts it.
    const k = first ? 0 : 1
    first = false
    const key = x.key
    const title = str(x.title) === undefined ? undefined : oneRow(x.title as string)
    const cells = (n: unknown) => (num(n) === undefined ? undefined : Math.min(1000, Math.max(0, Math.floor(num(n)!))))
    const most = cells(x.max)
    const widest = () => Math.max(1, p.header === true && title ? width(title) : 0, ...rows.map((r) => wantOf(r, key, k, cellWidth)))
    const flex = x.flex === true
    const given = cells(x.min) ?? (flex ? Math.max(1, p.header === true && title ? width(title) : 0) : undefined)
    const fits = () => Math.min(1000, most ?? Number.POSITIVE_INFINITY, widest())
    // A fixed column is drawn exactly `min` wide, so it is at least what fits.
    let min = given === undefined ? fits() : flex ? given : Math.max(given, fits())
    if (flex && most !== undefined) min = Math.max(1, Math.min(min, Math.floor(most / 2)))
    const col: Col = { key, min }
    if (title !== undefined) col.title = title
    if (x.align === "left" || x.align === "right") col.align = x.align
    if (most !== undefined) col.max = Math.max(min, most)
    if (flex) col.flex = true
    const drop = num(x.drop)
    if (drop !== undefined) col.drop = drop
    return [col]
  })
}

/** A cell, glyph or mark: text, or the child it names. */
type Cell = string | { node: number }

function cellOf(v: unknown): Cell | undefined {
  if (typeof v === "string") return oneRow(v)
  if (isObj(v) && Number.isInteger(v.node) && (v.node as number) >= 0) return { node: v.node as number }
  return undefined
}

interface TableRow extends Item {
  cells: Record<string, Cell>
  glyph?: Cell
  mark?: Cell
}

function rowsOf(v: unknown): TableRow[] {
  if (!Array.isArray(v)) return []
  const rows = v.flatMap((x, i): TableRow[] => {
    const item = itemOf(x, i)
    if (!item) return []
    const o = x as Obj
    const cells: Record<string, Cell> = {}
    if (isObj(o.cells)) {
      for (const [key, c] of Object.entries(o.cells)) {
        const cell = cellOf(c)
        if (cell !== undefined) cells[key] = cell
      }
    }
    return [{ ...item, cells, glyph: cellOf(o.glyph), mark: cellOf(o.mark) }]
  })
  return unique(rows)
}

/** Whether a row has a glyph column: a heading has none unless it brings a glyph (a plan's todo). */
const hasGlyph = (row: TableRow) => !row.heading || row.glyph !== undefined

/** The cells a row's first column gives up to its indent, or gains when it has no glyph column. */
const firstLead = (row: TableRow) => 2 * row.depth + (hasGlyph(row) ? 0 : -2)

/** The columns column `k` (the first, or another) wants for `row`'s cell. */
const wantOf = (row: TableRow, key: string, k: number, cellWidth: CellWidth) =>
  Math.max(0, cellWidth(row.cells[key]) + (k === 0 ? firstLead(row) : 0))

/** Between columns. */
const GAP = 2
/** The selection mark, the row's mark and a space, before the tree connector and glyph. */
const TABLE_LEAD = 3

/** A cell `w` wide: its text cut and padded (to the right when it aligns right), or its node. */
function drawCell(cell: Cell | undefined, w: number, right: boolean, env: Env): Drawn {
  if (cell === undefined || w <= 0) return { g: grid(Math.max(0, w), 1), hits: [] }
  if (typeof cell !== "string") return env.cell(cell.node, w) ?? { g: grid(w, 1), hits: [] }
  const text = cutSpans([span(cell)], w)
  const used = width(plain(text))
  return lineRow(right && used < w ? [span(" ".repeat(w - used)), ...text] : text, w)
}

/** The header: each column's title where its cells go, in `t3`. */
function headerRow(placed: Placed[], w: number, env: Env): Drawn {
  const row: Drawn = { g: grid(w, 1), hits: [] }
  let x = TABLE_LEAD + 2
  placed.forEach((pc, k) => {
    if (k > 0) x += GAP
    const col = pc.column as Col
    env.place(row, drawCell(col.title, pc.width, col.align === "right", env), x, 0)
    x += pc.width
  })
  for (const c of row.g.rows[0] ?? []) if (c) c.style = env.mono ? { bold: true } : { fg: "t3", bold: true }
  return row
}

/** Row `i` of `rows`, `w` wide: as `rowLine` in `ui/list`, with nodes in cells. */
function tableRow(rows: TableRow[], i: number, placed: Placed[], w: number, selected: boolean, env: Env): Drawn {
  const row = rows[i]!
  const out: Drawn = { g: grid(w, 1), hits: [] }
  env.place(out, drawCell(row.mark, 1, false, env), 1, 0)
  let x = TABLE_LEAD
  if (row.depth > 0) {
    const next = rows[i + 1]
    const last = !next || next.depth < row.depth
    const connector = `${"  ".repeat(row.depth - 1)}${last ? "└" : "├"} `
    env.place(out, lineRow([span(connector, env.mono ? undefined : { fg: "t4" })], width(connector)), x, 0)
    x += width(connector)
  }
  const glyph = hasGlyph(row)
  if (glyph) {
    env.place(out, drawCell(row.glyph, 1, false, env), x, 0)
    x += 2
  }
  placed.forEach((pc, k) => {
    if (k > 0) x += GAP
    const lead = k === 0 ? firstLead(row) : 0
    const cw = Math.max(0, pc.width - lead)
    const col = pc.column as Col
    if (x < w) env.place(out, drawCell(row.cells[col.key], Math.min(cw, w - x), col.align === "right", env), x, 0)
    x += cw
  })
  if (row.dim) dimmed(out.g, env.mono)
  if (selected) selectRow(out, env)
  return out
}

export function drawTable(p: Props, w: number, h: number | undefined, max: number, env: Env): Drawn {
  const rows = rowsOf(p.rows)
  if (rows.length === 0) return emptyRows(p, w, h, max, env)
  const cols = columnsOf(p, rows, cellWidthOf(env)) as Parameters<typeof placeColumns>[0]
  // Each flex column first gets what it wants, so a short one does not leave a wide one cut.
  const wants = columnWants(p, rows, cols as Col[], env)
  const placed = placeColumns(cols, w, new Map(cols.map((c, k) => [c, wants[k]!])))
  const sel = selectedAt(rows, p.selected)
  const header = p.header === true && max > 0 && (h === undefined || h > 0) ? [headerRow(placed, w, env)] : []
  return scrolled(rows.length, sel, w, h, max, (i) => tableRow(rows, i, placed, w, i === sel, env), env, header)
}

/** Each column's width in a Table's measure: its widest cell (a flex one at least twice its min, so it is not dropped). */
function columnWants(p: Props, rows: TableRow[], cols: Col[], env: Env): number[] {
  const cellWidth = cellWidthOf(env)
  return cols.map((col, k) => {
    const want = Math.max(p.header === true && col.title ? width(col.title) : 0, ...rows.map((r) => wantOf(r, col.key, k, cellWidth)))
    const least = col.flex ? 2 * col.min : col.min
    return Math.max(least, Math.min(col.max ?? Number.POSITIVE_INFINITY, want))
  })
}

/** The lead, `wants` and the gaps between them. */
function tableWidth(cols: Col[], wants: number[]): number {
  return TABLE_LEAD + 2 + 1 + wants.reduce((a, b) => a + b, 0) + GAP * Math.max(0, cols.length - 1)
}

/** The columns a Table wants: each column's want, the lead and gaps. */
function measureTable(p: Props, env: Env): number {
  const rows = rowsOf(p.rows)
  const cols = columnsOf(p, rows, cellWidthOf(env))
  const drawn = tableWidth(cols, columnWants(p, rows, cols, env))
  return rows.length === 0 ? Math.max(drawn, emptyWidth(p)) : drawn
}

// Tabs

interface Tab {
  id: string
  title: string
  badge?: string
}

function tabsOf(v: unknown): Tab[] {
  if (!Array.isArray(v)) return []
  const tabs = v.flatMap((x): Tab[] => {
    if (!isObj(x) || typeof x.id !== "string" || typeof x.title !== "string") return []
    const badge = str(x.badge)
    return [{ id: x.id, title: oneRow(x.title), ...(badge ? { badge: oneRow(badge) } : {}) }]
  })
  return unique(tabs)
}

function selectedTab(tabs: Tab[], selected: unknown): number {
  return Math.max(0, tabs.findIndex((t) => t.id === selected))
}

/** ` Installed 20  Browse  Logs `: the selected title in `accent`, bold and underlined (bracketed without colour), badges in `t2`. */
function tabLine(tabs: Tab[], sel: number, mono: boolean): Line {
  return tabs.flatMap((tab, i): Line => {
    const on = i === sel
    const [open, close] = on && mono ? ["[", "]"] : [" ", " "]
    const title: Style | undefined = on ? (mono ? { bold: true } : { fg: "accent", bold: true, underline: true }) : mono ? undefined : T3
    return [span(open), span(tab.title, title), ...(tab.badge ? [span(" "), span(tab.badge, mono ? undefined : { fg: "t2" })] : []), span(close)]
  })
}

/** The child that is a Tabs' content. */
const CONTENT = 0

export function drawTabs(p: Props, w: number, h: number | undefined, max: number, env: Env): Drawn {
  const tabs = tabsOf(p.tabs)
  const head = Math.min(2, h ?? max, max)
  const rows: Drawn[] = []
  if (head > 0) rows.push(lineRow(cutSpans(tabLine(tabs, selectedTab(tabs, p.selected), env.mono), w), w))
  if (head > 1) rows.push(lineRow([span("─".repeat(w), env.mono ? { dim: true } : { fg: "hair" })], w))
  const left = Math.max(0, (h ?? max) - head)
  const content = left > 0 ? env.child(CONTENT, w, h === undefined ? undefined : left, left) : undefined
  const out = column(rows, w, h ?? rows.length + (content?.g.rows.length ?? 0), env)
  if (content) env.place(out, content, 0, head)
  return out
}

/** A collection `t` drawn `w` wide, `h` rows high if given, within `max` rows. */
export function drawCollection(t: string, p: Props, w: number, h: number | undefined, max: number, env: Env): Drawn {
  switch (t) {
    case "List":
      return drawList(p, w, h, max, env)
    case "Table":
      return drawTable(p, w, h, max, env)
    case "Tree":
      return drawTree(p, w, h, max, env)
    default:
      return drawTabs(p, w, h, max, env)
  }
}

/** The columns collection `t` wants when it has at most `rows` rows. */
export function measureCollection(t: string, p: Props, rows: number, env: Env): number {
  switch (t) {
    case "List": {
      const items = itemsOf(p.items)
      if (items.length === 0) return emptyWidth(p)
      return Math.max(0, ...items.map((i) => LEAD + 2 * i.depth + env.natural(i.index, 1)))
    }
    case "Tree":
      return Math.max(0, ...itemsOf(p.items).map((i) => LEAD + 2 * i.depth + 2 + env.natural(i.index, 1)))
    case "Table":
      return measureTable(p, env)
    default: {
      // The content gets the rows under the titles and the rule (`drawTabs`).
      const tabs = tabsOf(p.tabs)
      return Math.max(width(plain(tabLine(tabs, selectedTab(tabs, p.selected), env.mono))), env.natural(CONTENT, Math.max(0, rows - 2)))
    }
  }
}

// Keys

/**
 * What a key did to a collection, Form or field: its path, the props the
 * client sets in its copy of the tree, the event it sends, and where the
 * focus went when it moved (`./forms`).
 */
export interface KeyResult {
  path: number[]
  set?: Props
  event?: { event: ViewEventKind; value?: unknown }
  focus?: number[]
}

export interface KeyOptions {
  /**
   * The path of the node with focus: the collections it is in take the key,
   * the innermost first. Default: every collection, the innermost first, and
   * a Form's first field. A field outside a Form takes keys only with the
   * focus, and only a Form moves it (`KeyResult.focus`): an App with fields
   * outside a Form sets the focus itself.
   */
  focus?: number[]
  /** The rows page up and page down move. Default `PAGE`. */
  page?: number
  /** The components the client declared. Default all. */
  components?: readonly string[]
  /** The paths of the nodes the last draw showed (`Rendered.hits`): a collection not among them takes no keys. Default: every collection that would be drawn. */
  drawn?: readonly (readonly number[])[]
}

function props(node: ViewNode): Props {
  return isObj(node.p) ? node.p : {}
}

function kids(node: ViewNode): ViewNode[] {
  return Array.isArray(node.c) ? node.c.filter((x) => isObj(x)) : []
}

/** The children a node draws, by index: a collection draws only some (a Tabs its content, a Tree the items it shows); a fallback none. */
function drawnKids(t: string, p: Props, count: number): number[] {
  switch (t) {
    case "":
      return []
    case "List":
      return itemsOf(p.items).map((i) => i.index)
    case "Tree":
      return shownTree(p).items.map((i) => i.index)
    case "Table": {
      // Only the cells of declared columns are drawn (`tableRow`).
      const keys = Array.isArray(p.columns) ? p.columns.flatMap((x) => (isObj(x) && typeof x.key === "string" ? [x.key] : [])) : []
      return rowsOf(p.rows).flatMap((r) =>
        [...keys.map((k) => r.cells[k]), r.glyph, r.mark].flatMap((c) => (c !== undefined && typeof c !== "string" ? [c.node] : [])),
      )
    }
    case "Tabs":
      return [CONTENT]
    default:
      return SCHEMA.components[t]?.children ? Array.from({ length: count }, (_, i) => i) : []
  }
}

/** A collection's drawn children, for a Form's stops: the ones it draws; anything else, none. */
function into(t: string, node: ViewNode): readonly number[] | undefined {
  return COLLECTIONS.includes(t) ? [...new Set(drawnKids(t, props(node), kids(node).length))] : undefined
}

/** What takes keys: the collections, Forms and fields. */
const TAKERS: readonly string[] = [...COLLECTIONS, "Form", ...FIELDS]

/** The paths of the collections drawn in `tree`, parents before their children. */
export function collectionPaths(tree: ViewNode, components: readonly string[] = COMPONENT_NAMES): number[][] {
  return takers(tree, components)
    .filter((x) => COLLECTIONS.includes(x.t))
    .map((x) => x.path)
}

/** The nodes drawn in `tree` that take keys, and what each is drawn as, parents before their children. */
function takers(tree: ViewNode, components: readonly string[]): { path: number[]; t: string }[] {
  const known = new Set(components)
  const out: { path: number[]; t: string }[] = []
  const walk = (node: ViewNode, path: number[]) => {
    const p = props(node)
    if (p.visible === false) return
    const t = drawnAs(typeof node.t === "string" ? node.t : "", p, known)
    if (TAKERS.includes(t)) out.push({ path, t })
    const children = kids(node)
    for (const i of [...new Set(drawnKids(t, p, children.length))].sort((a, b) => a - b)) {
      const c = children[i]
      if (c) walk(c, [...path, i])
    }
  }
  walk(tree, [])
  return out
}

function nodeAtPath(tree: ViewNode, path: number[]): ViewNode | undefined {
  let node: ViewNode | undefined = tree
  for (const i of path) node = node ? kids(node)[i] : undefined
  return node
}

const prefixOf = (root: number[], path: number[]) => root.length <= path.length && root.every((i, at) => path[at] === i)

/**
 * Key `key` (as `keyName` names it: `down`, `shift+tab`, `j`) pressed in a
 * view: the first collection, Form or field that takes it, the innermost
 * first, and what it did; `undefined` when none takes it. A Form takes the
 * keys of its fields (`./forms`).
 */
export function viewKey(tree: ViewNode, key: string, options: KeyOptions = {}): KeyResult | undefined {
  const focus = options.focus
  const components = options.components ?? COMPONENT_NAMES
  const drawn = options.drawn === undefined ? undefined : new Set(options.drawn.map((path) => path.join(",")))
  const shown = (path: number[]) => drawn === undefined || drawn.has(path.join(","))
  const known = new Set(components)
  const all = takers(tree, components)
  const forms = all.filter((x) => x.t === "Form").map((x) => x.path)
  // A Form's own fields take their keys through it; a field under a Tabs,
  // List or Tree in a Form is not one of them and takes its own.
  const stops = new Set(
    forms.flatMap((f) => {
      const node = nodeAtPath(tree, f)
      return node ? formFields(node, f, known).map((s) => s.path.join(",")) : []
    }),
  )
  // A field takes keys only with the focus, as only then is it drawn with it.
  const found = all
    .filter((x) => !(FIELDS.includes(x.t) && (focus === undefined || stops.has(x.path.join(",")))))
    .filter((x) => focus === undefined || prefixOf(x.path, focus))
    .filter((x) => shown(x.path))
  // Innermost first; among equals, the first drawn. With no focus set, a
  // Form's first field is drawn with it, so the Form goes before what is
  // inside it: as deep as the outermost Form it is in.
  const depth = (path: number[]) => {
    const outer = focus === undefined ? forms.find((f) => prefixOf(f, path)) : undefined
    return (outer ?? path).length
  }
  const order = found.map((x, i) => ({ ...x, i })).sort((a, b) => depth(b.path) - depth(a.path) || a.i - b.i)
  for (const { path, t } of order) {
    const node = nodeAtPath(tree, path)
    if (!node) continue
    if (t === "Form") {
      const fields = formFields(node, path, known, into).filter((f) => shown(f.path))
      const out = formKey(path, fields, focus, key, props(node).cancel === true)
      if (out) return out
      continue
    }
    // In a Form tab moves the focus, so a Tabs there switches with left and right.
    let k: string | undefined = key
    if (t === "Tabs" && forms.some((f) => f.length < path.length && prefixOf(f, path))) {
      k = key === "right" ? "tab" : key === "left" ? "shift+tab" : undefined
      if (k === undefined) continue
    }
    const out = FIELDS.includes(t) ? fieldKey(t, props(node), k) : collectionKey(t, props(node), k, options.page ?? PAGE)
    if (out) return { path, ...out }
  }
  return undefined
}

type Did = Omit<KeyResult, "path">

const select = (id: string): Did => ({ set: { selected: id }, event: { event: "select", value: id } })

/** Moves the selection among `items` (headings skipped) by `key`; `undefined` if `key` is not a move. */
function moveKey(items: Item[], sel: number, key: string, page: number): Did | undefined {
  const picks = items.flatMap((item, i) => (item.heading ? [] : [i]))
  const at = Math.max(0, picks.indexOf(sel))
  const by: Record<string, number> = { up: -1, k: -1, down: 1, j: 1, pageup: -page, pagedown: page }
  let to: number
  if (key === "home") to = 0
  else if (key === "end") to = picks.length - 1
  else if (key in by) to = Math.max(0, Math.min(picks.length - 1, at + by[key]!))
  else return undefined
  if (picks.length === 0) return undefined
  // At an end the key is still taken, so it does not go on to something else.
  return to === at && sel >= 0 ? {} : select(items[picks[to]!]!.id)
}

function listKey(items: Item[], selected: unknown, key: string, page: number): Did | undefined {
  const sel = selectedAt(items, selected)
  if (key === "enter") return sel >= 0 ? { event: { event: "activate", value: items[sel]!.id } } : undefined
  return moveKey(items, sel, key, page)
}

function treeKey(p: Props, key: string, page: number): Did | undefined {
  const { items, parents, sel } = shownTree(p)
  const item = items[sel]
  if (!item) return undefined
  const open = openOf(p.open)
  const toggle = (on: boolean): Did => {
    const next = { ...open, [item.id]: on }
    return { set: { open: next }, event: { event: "toggle", value: next } }
  }
  const hasKids = parents.has(item.index)
  const on = isOpen(open, item.id)
  switch (key) {
    case "right":
    case "l":
      if (!hasKids) return {}
      return on ? select(items[sel + 1]!.id) : toggle(true)
    case "left":
    case "h": {
      if (hasKids && on) return toggle(false)
      for (let i = sel - 1; i >= 0; i--) if (items[i]!.depth < item.depth) return select(items[i]!.id)
      return {}
    }
    case " ":
    case "space":
      return hasKids ? toggle(!on) : {}
    default:
      return listKey(items, item.id, key, page)
  }
}

function tabsKey(p: Props, key: string): Did | undefined {
  const tabs = tabsOf(p.tabs)
  if (tabs.length === 0 || (key !== "tab" && key !== "shift+tab")) return undefined
  const at = selectedTab(tabs, p.selected)
  const to = (at + (key === "tab" ? 1 : tabs.length - 1)) % tabs.length
  return to === at ? {} : select(tabs[to]!.id)
}

/** What `key` does to a collection `t` with props `p`; `undefined` if it does not take the key. */
export function collectionKey(t: string, p: Props, key: string, page = PAGE): Did | undefined {
  switch (t) {
    case "List":
      return listKey(itemsOf(p.items), p.selected, key, page)
    case "Table":
      return listKey(rowsOf(p.rows), p.selected, key, page)
    case "Tree":
      return treeKey(p, key, page)
    case "Tabs":
      return tabsKey(p, key)
    default:
      return undefined
  }
}
