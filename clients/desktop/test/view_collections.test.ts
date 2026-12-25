// The collections of a plugin's view: Table, Tree and Tabs as they are
// drawn (the List is in view_list.test.ts), how a long one is drawn in
// part, and how keys and presses drive them all.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { MAX_COLUMNS, nodeAt, selects, viewKey } from "../src/view/collections"
import { type Column, placeColumns } from "../src/view/columns"
import { type DrawOptions, type Drawn, draw, FIRST_ROWS, MAX_VIEW_ELEMENTS, type Slice } from "../src/view/node"
import { colorVar } from "../src/view/palette"
import { width } from "../src/view/text"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const txt = (text: string, p: Record<string, unknown> = {}) => n("Text", { text, ...p })
const top = (tree: ViewNode, options?: DrawOptions): Drawn => draw(tree, options).children[0]!
const plain = (d: Drawn): string => (d.text ?? "") + d.children.map(plain).join("")
const all = (d: Drawn): Drawn[] => [d, ...d.children.flatMap(all)]
const styleOf = (d: Drawn, text: string) => all(d).find((x) => x.text?.includes(text))?.style
/** The cells of each row, or of the titles. */
const cells = (d: Drawn) => d.children.map((row) => row.children.map(plain))
/** What each cell of a row takes, without the little it has to spare. */
const basis = (row: Drawn) => row.children.map((c) => c.style?.flex?.replace(/\.25ch$/, "ch"))

function list(ids: string[], more: Record<string, unknown> = {}, flags: Record<string, Record<string, unknown>> = {}): ViewNode {
  return n("List", { items: ids.map((id) => ({ id, ...flags[id] })), ...more }, ids.map((id) => txt(id)))
}

/** `tree` with `props` set on the node at `path`, as the page does with a key's result. */
function set(tree: ViewNode, path: number[], props: Record<string, unknown>): ViewNode {
  if (path.length === 0) return { ...tree, p: { ...tree.p, ...props } }
  const [i, ...rest] = path
  return { ...tree, c: tree.c!.map((c, k) => (k === i ? set(c, rest, props) : c)) }
}

/** Presses `keys` one after another, applying each result; the events sent. */
function press(tree: ViewNode, keys: string[], focus?: number[]): { tree: ViewNode; events: unknown[] } {
  const events: unknown[] = []
  for (const key of keys) {
    const out = viewKey(tree, key, { focus })
    if (!out) continue
    if (out.set) tree = set(tree, out.path, out.set)
    if (out.event) events.push({ path: out.path, ...out.event })
  }
  return { tree, events }
}

// Text

test("the cells a text takes are those a terminal gives it", () => {
  for (const text of ["", "main", "é", "e\u0301", "漢字", "ｗ", "한글", "✓", "⠋", "🎉", "❤️", "👍🏽", "👨‍💻", "a\u200bb", "…·—"]) expect({ text, cells: width(text) }).toEqual({ text, cells: Bun.stringWidth(text) })
})

// Columns

const COLS: Column[] = [
  { key: "name", min: 12, flex: true, max: 60 },
  { key: "where", min: 10, drop: 2 },
  { key: "now", min: 12, flex: true, drop: 1 },
  { key: "time", min: 3 },
]
const total = (placed: { width: number }[]) => placed.reduce((sum, p) => sum + p.width, 0) + 2 * (placed.length - 1)

test("columns fill the room: fixed ones their min, flex ones share the rest up to their max", () => {
  const placed = placeColumns(COLS, 94)
  expect(placed.map((p) => p.column.key)).toEqual(["name", "where", "now", "time"])
  expect(total(placed)).toBe(94)
  expect([placed[1]!.width, placed[3]!.width]).toEqual([10, 3])
  expect(placeColumns(COLS, 400)[0]!.width).toBe(60)
})

test("in too little room the column with the highest drop goes first, and one without drop never", () => {
  const keys = (room: number) => placeColumns(COLS, room).map((p) => p.column.key)
  expect(keys(67)).toEqual(["name", "where", "now", "time"])
  expect(keys(66)).toEqual(["name", "now", "time"])
  expect(keys(40)).toEqual(["name", "time"])
  expect(keys(0)).toEqual(["name", "time"])
  expect(placeColumns(COLS, 0).every((p) => p.width >= 1)).toBe(true)
})

test("each flex column first has what it wants, then they share the rest", () => {
  const [a, b]: Column[] = [{ key: "a", min: 1, flex: true }, { key: "b", min: 1, flex: true }]
  const wide = (room: number) => placeColumns([a!, b!], room, new Map([[a!, 38], [b!, 2]])).map((p) => p.width)
  expect(wide(42)).toEqual([38, 2])
  expect(wide(38)).toEqual([34, 2])
  expect(wide(52)).toEqual([43, 7])
})

// Table

const COLUMNS = [
  { key: "name", title: "Name", flex: true, min: 6 },
  { key: "state", title: "State", min: 7, drop: 2 },
  { key: "age", title: "Age", min: 3, align: "right", drop: 1 },
]
const ROWS = [
  { id: "git", cells: { name: "git", state: "loaded", age: "4m" } },
  { id: "motion", cells: { name: "motion", state: "lazy", age: "2h" } },
]
const table = (more: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => n("Table", { columns: COLUMNS, rows: ROWS, ...more }, c)

test("Table: titles over the rows, every cell as wide as its column in all of them", () => {
  const drawn = top(table({ header: true, selected: "motion" }), { ids: "v", label: "Plugins", width: 32 })
  expect(cells(drawn)).toEqual([["Name", "State", "Age"], ["git", "loaded", "4m"], ["motion", "lazy", "2h"]])
  const [head, git, motion] = drawn.children
  // 32 less one cell at each end, 7, 3 and twice 2 between.
  expect(basis(head!)).toEqual(["1 1 16ch", "0 1 7ch", "0 1 3ch"])
  expect([basis(git!), basis(motion!)]).toEqual([basis(head!), basis(head!)])
  expect(motion!.children[2]!.style).toMatchObject({ "text-align": "right", "margin-left": "1.75ch", "text-overflow": "ellipsis" })
  expect(motion!.style?.["background-color"]).toBe(colorVar("sel_bg"))
  expect(git!.style?.["background-color"]).toBeUndefined()
})

test("Table: a grid to a screen reader, its titles counted as a row", () => {
  const drawn = top(table({ header: true, selected: "motion" }), { ids: "v", label: "Plugins" })
  expect(drawn.attrs).toEqual({ role: "grid", tabindex: "0", "aria-label": "Plugins", "aria-rowcount": "3", "aria-activedescendant": "v-1" })
  expect(drawn.children.map((row) => row.attrs)).toEqual([
    { role: "row", "aria-rowindex": "1" },
    { role: "row", "aria-rowindex": "2", "aria-selected": "false", id: "v-0" },
    { role: "row", "aria-rowindex": "3", "aria-selected": "true", id: "v-1" },
  ])
  expect(drawn.children.map((row) => row.children[0]!.attrs?.role)).toEqual(["columnheader", "gridcell", "gridcell"])
  expect(drawn.children.map((row) => row.item)).toEqual([undefined, "git", "motion"])
  // Without titles there is no such row.
  expect(top(table()).attrs?.["aria-rowcount"]).toBe("2")
})

test("Table: narrow, columns go by their drop; without a known width none does", () => {
  const keys = (options?: DrawOptions) => cells(top(table(), options))[0]
  expect(keys({ width: 21 })).toEqual(["git", "4m"])
  expect(keys({ width: 12 })).toEqual(["git"])
  expect(keys()).toEqual(["git", "loaded", "4m"])
})

test("Table: a fixed column fits its widest cell, at most its max", () => {
  const long = (state: Record<string, unknown>) => basis(top(table({ columns: [{ key: "name", min: 6 }, { key: "state", ...state }] })).children[0]!)[1]
  expect(long({})).toBe("0 1 6ch")
  expect(long({ min: 9 })).toBe("0 1 9ch")
  expect(long({ max: 4 })).toBe("0 1 4ch")
  // The title counts only when it is drawn.
  expect(long({ title: "Loaded state" })).toBe("0 1 6ch")
})

test("Table: a flex column takes at most its max, also where the browser shares out the room", () => {
  const row = top(table({ columns: [{ key: "name", flex: true, min: 8, max: 12 }, { key: "age", min: 2, drop: 1 }] })).children[0]!
  expect(row.children[0]!.style).toMatchObject({ flex: "1 1 12.25ch", "max-width": "12.25ch" })
  expect(row.children).toHaveLength(2)
})

test("Table: a cell can be a node, as can a glyph and a mark, and each keeps its path", () => {
  const tree = n(
    "Table",
    { columns: [{ key: "name", min: 4, flex: true }, { key: "bar", min: 6 }], rows: [{ id: "a", cells: { name: "a", bar: { node: 0 } }, glyph: { node: 1 }, mark: "*" }, { id: "b", cells: { name: "b" } }] },
    [n("Progress", { progress: 0.5 }), txt("●", { color: "ok" })],
  )
  const [a, b] = top(tree).children
  expect(a!.children.map(plain)).toEqual(["*●a", ""])
  expect(a!.children[1]!.children[0]).toMatchObject({ class: "view-progress", path: [0], style: { flex: "1 1 auto" } })
  expect(a!.children[0]!.children[1]).toMatchObject({ text: "●", path: [1], style: { flex: "0 0 2ch" } })
  // A row without them keeps their room, so the names stand under each other.
  expect(b!.children[0]!.children.map((c) => [c.text, c.style?.flex])).toEqual([["", "0 0 2ch"], ["", "0 0 2ch"], ["b", "1 1 auto"]])
  // The bar wants ten cells.
  expect(basis(a!)[1]).toBe("0 1 10ch")
  // A cell that names no child, or no node at all, is empty.
  for (const cell of [{ node: 7 }, { node: -1 }, 3, null]) expect(plain(top(table({ columns: [{ key: "x" }], rows: [{ id: "a", cells: { x: cell } }] })))).toBe("")
})

test("Table: rows under others stand at a line of the tree; headings cannot be chosen and have no glyph", () => {
  const rows = [
    { id: "h", cells: { name: "Threads" }, heading: true },
    { id: "a", cells: { name: "main" }, glyph: "●" },
    { id: "b", cells: { name: "sub one" }, depth: 1, glyph: "●" },
    { id: "c", cells: { name: "sub two" }, depth: 1, glyph: "●", dim: true },
  ]
  const drawn = top(table({ columns: [{ key: "name" }], rows }))
  expect(cells(drawn).flat()).toEqual(["Threads", "●main", "├ ●sub one", "└ ●sub two"])
  expect(drawn.children[0]).toMatchObject({ attrs: { role: "row" } })
  expect([drawn.children[0]!.item, drawn.children[0]!.attrs?.["aria-selected"]]).toEqual([undefined, undefined])
  expect(drawn.children[1]!.attrs?.["aria-selected"]).toBe("true")
  // The glyph's two, the indent's two, and the widest name.
  expect(basis(drawn.children[0]!)).toEqual(["0 1 11ch"])
  expect(styleOf(drawn, "sub two")?.color).toBe(colorVar("t3"))
})

test("Table: empty it says so; its rows are read once however often a cell names it", () => {
  expect(plain(top(table({ rows: [], empty: "no plugins" })))).toBe("no plugins")
  expect(top(table({ rows: [] })).attrs).toBeUndefined()
  // Each of a thousand cells draws the same Table of a thousand rows.
  const inner = table({ rows: Array.from({ length: 1000 }, (_, i) => ({ id: `${i}`, cells: { name: `${i}` } })) })
  const outer = n("Table", { columns: [{ key: "x" }], rows: Array.from({ length: 1000 }, (_, i) => ({ id: `${i}`, cells: { x: { node: 0 } } })) }, [inner])
  expect(all(draw(outer)).length).toBeLessThanOrEqual(MAX_VIEW_ELEMENTS + 200)
})

test("Table: a key given again is no second column, and there is a most of them", () => {
  const cells = (keys: string[]) => {
    const row = { id: "r", cells: Object.fromEntries(keys.map((key) => [key, "x"])) }
    return draw(n("Table", { columns: keys.map((key) => ({ key })), rows: [row] })).children[0]!.children[0]!.children.length
  }
  expect(cells(Array<string>(10_000).fill("a"))).toBe(1)
  expect(cells(Array.from({ length: 200 }, (_, i) => `k${i}`))).toBe(MAX_COLUMNS)
  // A cell is read as far as a column can be wide.
  expect(width("é".repeat(40_000), 1000)).toBe(1000)
})

test("Tables in Tables are measured once, not once for each level above", () => {
  let tree = txt("leaf")
  for (let i = 0; i < 40; i++) tree = n("Table", { columns: [{ key: "a" }, { key: "b" }], rows: [{ id: "r", cells: { a: { node: 0 }, b: { node: 0 } } }] }, [tree])
  expect(all(draw(tree, { width: 100 })).length).toBeLessThanOrEqual(MAX_VIEW_ELEMENTS + 200)
})

test("a Table knows the room a Box, a Row and a width leave it", () => {
  const seen = (tree: ViewNode, room: number) => cells(all(draw(tree, { width: room })).find((d) => d.class === "view-table")!)[0]!.length
  expect(seen(table(), 30)).toBe(3)
  expect(seen(n("Box", { padding: 3 }, [table()]), 30)).toBe(2)
  expect(seen(n("Row", { gap: 1 }, [txt("x".repeat(9)), table()]), 40)).toBe(3)
  expect(seen(n("Row", { gap: 1 }, [txt("x".repeat(19)), table()]), 40)).toBe(2)
  expect(seen(n("Column", { width: 20 }, [table()]), 40)).toBe(2)
})

// Long collections

const many = (count: number) => Array.from({ length: count }, (_, i) => ({ id: `r${i}`, cells: { name: `row ${i}`, state: "ok", age: "1m" } }))
const slices = (first: number, end: number, path = ""): ReadonlyMap<string, Slice> => new Map([[path, { first, end }]])
/** A long one as its rows, `+n` for n that are left out. */
const shown = (d: Drawn) => d.children.map((row) => (row.class === "view-gap" ? `+${row.style?.height}` : row.item)).filter((x, i, a) => i === 0 || i === a.length - 1 || x?.startsWith("+") || a[i - 1]?.startsWith("+") || a[i + 1]?.startsWith("+"))

test("a long Table draws the rows asked for, with the room of the others around them", () => {
  const long = table({ rows: many(3000) })
  expect(top(long)).toMatchObject({ total: 3000 })
  expect(shown(top(long))).toEqual(["r0", "r99", "+2900lh"])
  expect(shown(top(long, { slices: slices(1000, 1050) }))).toEqual(["r0", "+999lh", "r1000", "r1049", "+1950lh"])
  expect(shown(top(long, { slices: slices(2990, 9999) }))).toEqual(["r0", "+2989lh", "r2990", "r2999"])
  // Rows and what is left out make the whole.
  for (const s of [slices(0, 0), slices(10, 5), slices(-5, 20), slices(Number.NaN, Number.NaN), slices(1000, 1050)]) {
    const rows = top(long, { slices: s }).children
    expect(rows.reduce((sum, row) => sum + Number.parseInt(row.style!.height!), 0)).toBe(3000)
  }
  // The view is as high as they are, not cut at its usual most.
  expect(draw(long).style?.["max-height"]).toBe("4000lh")
  // The place of a row is its own, whatever is drawn before it.
  expect(top(long, { slices: slices(1000, 1050) }).children[2]!.attrs?.["aria-rowindex"]).toBe("1001")
})

test("the selected row of a long one is always drawn, for its id is said", () => {
  const at = (selected: string) => top(table({ rows: many(3000), selected }), { ids: "v", slices: slices(1000, 1050) })
  expect(shown(at("r5"))).toEqual(["+5lh", "r5", "+994lh", "r1000", "r1049", "+1950lh"])
  expect(shown(at("r2000"))).toEqual(["+1000lh", "r1000", "r1049", "+950lh", "r2000", "+999lh"])
  expect(shown(at("r1020"))).toEqual(["+1000lh", "r1000", "r1049", "+1950lh"])
  for (const id of ["r5", "r2000", "r1020"]) {
    const drawn = at(id)
    expect(drawn.children.map((row) => row.attrs?.id)).toContain(drawn.attrs!["aria-activedescendant"])
  }
})

test("a short one is always whole; a long List and Tree are drawn in part as well", () => {
  const ids = (count: number) => Array.from({ length: count }, (_, i) => `r${i}`)
  expect(top(list(ids(FIRST_ROWS)), { slices: slices(3, 5) }).children).toHaveLength(FIRST_ROWS)
  expect(top(list(ids(FIRST_ROWS))).total).toBeUndefined()
  const long = top(list(ids(500)), { slices: slices(200, 210) })
  expect(shown(long)).toEqual(["r0", "+199lh", "r200", "r209", "+290lh"])
  expect(long.children[2]!.attrs).toMatchObject({ "aria-posinset": "201", "aria-setsize": "500" })
  expect(long.children[2]!.style).toMatchObject({ height: "1lh" })
  expect(shown(top({ ...list(ids(500)), t: "Tree" }))).toEqual(["r0", "r99", "+400lh"])
  // By the path of the collection.
  const inside = n("Column", {}, [txt("x"), list(ids(500))])
  expect(shown(top(inside, { slices: slices(100, 110, "1") }).children[1]!)).toEqual(["r0", "+99lh", "r100", "r109", "+390lh"])
})

test("drawing and moving in a Table of thousands of rows is quick", () => {
  const long = table({ rows: many(5000), selected: "r2500" })
  draw(long)
  const start = performance.now()
  for (let i = 0; i < 20; i++) {
    draw(long, { width: 100, slices: slices(2400, 2500) })
    viewKey(long, "down")
  }
  // Far more than it takes: about 5 ms each, and CI is slow.
  expect((performance.now() - start) / 20).toBeLessThan(150)
})

// Tree

const ITEMS = [{ id: "src", depth: 0 }, { id: "a.rs", depth: 1 }, { id: "view", depth: 1 }, { id: "b.rs", depth: 2 }, { id: "README", depth: 0 }]
const tree = (more: Record<string, unknown> = {}) => n("Tree", { items: ITEMS, ...more }, ITEMS.map((i) => txt(i.id)))

test("Tree: closed nodes hide their children, open ones show them", () => {
  const rows = (more?: Record<string, unknown>) => top(tree(more)).children.map(plain)
  expect(rows()).toEqual(["▸src", "README"])
  expect(rows({ open: { src: true } })).toEqual(["▾src", "a.rs", "▸view", "README"])
  expect(rows({ open: { src: true, view: true } })).toEqual(["▾src", "a.rs", "▾view", "b.rs", "README"])
  // An open one under a closed one stays hidden.
  expect(rows({ open: { view: true } })).toEqual(["▸src", "README"])
  expect(rows({ open: "all" })).toEqual(["▸src", "README"])
})

test("Tree: its rows say how deep they are and whether they are open; only an arrow twists", () => {
  const drawn = top(tree({ open: { src: true }, selected: "view" }), { ids: "v", label: "Files" })
  expect(drawn.attrs).toEqual({ role: "tree", tabindex: "0", "aria-label": "Files", "aria-activedescendant": "v-2" })
  expect(drawn.children.map((row) => [row.item, row.attrs?.["aria-level"], row.attrs?.["aria-expanded"], row.attrs?.["aria-selected"]])).toEqual([
    ["src", "1", "true", "false"],
    ["a.rs", "2", undefined, "false"],
    ["view", "2", "false", "true"],
    ["README", "1", undefined, "false"],
  ])
  expect(drawn.children.map((row) => [row.children[0]!.twist, row.children[0]!.item])).toEqual([[true, "src"], [undefined, undefined], [true, "view"], [undefined, undefined]])
  expect(drawn.children[2]!.style?.padding).toBe("0 1ch 0 3ch")
})

test("Tree: a hidden selection is its closest parent that shows, for the keys too", () => {
  const closed = tree({ open: { src: true }, selected: "b.rs" })
  expect(top(closed).children.map((row) => row.attrs?.["aria-selected"])).toEqual(["false", "false", "true", "false"])
  expect(top(tree({ open: { view: true }, selected: "b.rs" })).children[0]!.attrs?.["aria-selected"]).toBe("true")
  expect(viewKey(closed, "enter")?.event).toEqual({ event: "activate", value: "view" })
  expect(press(closed, ["down"]).tree.p.selected).toBe("README")
  expect(press(closed, ["left"]).tree.p.selected).toBe("src")
})

test("Tree keys: right opens, then goes to the first child; left closes, then goes to the parent", () => {
  const { tree: after, events } = press(tree(), ["right", "right", "down", "right", "right", "left", "left", "left", "left"])
  expect(events).toEqual([
    { path: [], event: "toggle", value: { src: true } },
    { path: [], event: "select", value: "a.rs" },
    { path: [], event: "select", value: "view" },
    { path: [], event: "toggle", value: { src: true, view: true } },
    { path: [], event: "select", value: "b.rs" },
    { path: [], event: "select", value: "view" },
    { path: [], event: "toggle", value: { src: true, view: false } },
    { path: [], event: "select", value: "src" },
    { path: [], event: "toggle", value: { src: false, view: false } },
  ])
  expect(after.p).toMatchObject({ selected: "src", open: { src: false, view: false } })
})

test("Tree keys: up and down go over the rows that show; space toggles; enter activates", () => {
  expect(press(tree(), ["down"]).tree.p.selected).toBe("README")
  for (const key of [" ", "space"]) expect(viewKey(tree(), key)?.event).toEqual({ event: "toggle", value: { src: true } })
  expect(viewKey(tree({ selected: "README" }), " ")).toEqual({ path: [] })
  expect(viewKey(tree(), "enter")?.event).toEqual({ event: "activate", value: "src" })
})

// Tabs

const TABS = [{ id: "installed", title: "Installed", badge: "20" }, { id: "browse", title: "Browse" }, { id: "logs", title: "Logs" }]
const tabs = (more: Record<string, unknown> = {}) => n("Tabs", { tabs: TABS, selected: "installed", ...more }, [txt("the content")])

test("Tabs: the titles, the selected one marked, then its content", () => {
  const drawn = top(tabs({ selected: "browse" }), { ids: "v", label: "Plugins" })
  const [titles, panel] = drawn.children
  expect(titles!.children.map(plain)).toEqual(["Installed20", "Browse", "Logs"])
  expect(titles!.children.map((tab) => [tab.item, tab.attrs?.["aria-selected"]])).toEqual([["installed", "false"], ["browse", "true"], ["logs", "false"]])
  expect(titles!.attrs).toEqual({ role: "tablist", tabindex: "0", "aria-label": "Plugins", "aria-activedescendant": "v-t1" })
  expect(titles!.children[1]!.attrs).toMatchObject({ role: "tab", id: "v-t1", "aria-controls": "v-p" })
  expect(panel).toMatchObject({ attrs: { role: "tabpanel", id: "v-p", "aria-labelledby": "v-t1" }, path: [] })
  expect(panel!.children[0]).toMatchObject({ text: "the content", path: [0] })
  expect(styleOf(drawn, "Browse")).toEqual({ color: colorVar("accent")!, "font-weight": "bold" })
})

test("Tabs keys: left and right move between them, round; so does Tab for who gives it", () => {
  const values = (keys: string[]) => press(tabs(), keys).events.map((e) => (e as { value: unknown }).value)
  expect(values(["right", "right", "right", "left"])).toEqual(["browse", "logs", "installed", "logs"])
  expect(values(["tab", "shift+tab", "shift+tab"])).toEqual(["browse", "installed", "logs"])
  expect(viewKey(tabs(), "down")).toBeUndefined()
  expect(viewKey(tabs({ tabs: [] }), "right")).toBeUndefined()
  expect(viewKey(tabs({ tabs: [TABS[0]] }), "right")).toEqual({ path: [] })
})

// Keys

test("List and Table keys: the selection moves over headings and stops at the ends", () => {
  const { tree: after, events } = press(list(["h", "a", "b", "c"], {}, { h: { heading: true } }), ["down", "down", "down", "up"])
  expect(after.p.selected).toBe("b")
  expect(events).toEqual(["b", "c", "b"].map((value) => ({ path: [], event: "select", value })))
  const ids = Array.from({ length: 30 }, (_, i) => `i${i}`)
  expect(press(list(ids), ["pagedown"]).tree.p.selected).toBe("i10")
  expect(viewKey(list(ids), "pagedown", { page: 5 })?.set).toEqual({ selected: "i5" })
  expect(press(list(ids), ["end", "k", "j", "pageup", "home", "j"]).tree.p.selected).toBe("i1")
  // At an end the key is taken and nothing is sent.
  expect(viewKey(list(ids), "up")).toEqual({ path: [] })
  expect(press(table(), ["down"]).events).toEqual([{ path: [], event: "select", value: "motion" }])
  expect(viewKey(table(), "enter")).toEqual({ path: [], event: { event: "activate", value: "git" } })
  for (const key of ["x", "tab", "left", "constructor"]) expect(viewKey(table(), key)).toBeUndefined()
  for (const none of [list([]), table({ rows: [] }), list(["h"], {}, { h: { heading: true } })]) for (const key of ["down", "enter"]) expect(viewKey(none, key)).toBeUndefined()
})

test("a press on a row chooses it", () => {
  expect(selects([1], "git")).toEqual({ path: [1], set: { selected: "git" }, event: { event: "select", value: "git" } })
})

test("an id that comes again is dropped, so the selection can move past it", () => {
  expect(press(list(["a", "a", "b"]), ["down"]).events).toEqual([{ path: [], event: "select", value: "b" }])
  expect(top(table({ rows: [ROWS[0], ROWS[0], ROWS[1]] })).children).toHaveLength(2)
  expect(press(tabs({ tabs: [TABS[0], TABS[0], TABS[1]] }), ["right"]).events).toEqual([{ path: [], event: "select", value: "browse" }])
})

test("keys go to the collection with the focus, then to those around it", () => {
  const view = n("Tabs", { tabs: TABS, selected: "installed" }, [list(["x", "y"])])
  // Without a focus the innermost has those it knows.
  expect(viewKey(view, "down")).toEqual(selects([0], "y"))
  expect(viewKey(view, "right")?.path).toEqual([])
  expect(viewKey(view, "down", { focus: [] })).toBeUndefined()
  expect(viewKey(view, "right", { focus: [0] })?.path).toEqual([])
})

test("keys go only to what is drawn", () => {
  // A Tabs draws its first child only.
  expect(viewKey({ ...tabs(), c: [txt("x"), list(["x", "y"])] }, "down")).toBeUndefined()
  const nested = (open: Record<string, boolean>) => n("Tree", { items: [{ id: "top" }, { id: "inner", depth: 1 }], open }, [txt("top"), list(["x", "y"])])
  expect(viewKey(nested({}), "down")).toEqual({ path: [] })
  expect(viewKey(nested({ top: true }), "down")?.path).toEqual([1])
  // A Table draws only the cells of its columns.
  const other = n("Table", { columns: [{ key: "name" }], rows: [{ id: "r", cells: { name: "r", other: { node: 0 } } }] }, [list(["x", "y"])])
  expect(viewKey(other, "down")).toEqual({ path: [] })
  for (const hidden of [n("Gizmo", { fallback: "?" }, [list(["x", "y"])]), n("Column", { visible: false }, [list(["x", "y"])])]) expect(viewKey(hidden, "down")).toBeUndefined()
  expect(viewKey(list(["a", "b"]), "down", { components: ["Text"] })).toBeUndefined()
})

test("malformed collections draw what they can, and no key throws", () => {
  const bad: unknown[] = [undefined, null, 3, "x", {}, [null, 3, { id: 1 }, { id: "a" }, { id: "b", cells: 4 }], { a: 1 }]
  for (const t of ["List", "Table", "Tree", "Tabs"]) {
    for (const v of bad) {
      const node = { t, p: { items: v, rows: v, columns: v, tabs: v, open: v, selected: v ?? "" }, c: [null, 4, txt("ok")] } as unknown as ViewNode
      expect(() => draw(node, { width: 40 })).not.toThrow()
      for (const key of ["down", "enter", "right", "left", " "]) expect(() => viewKey(node, key)).not.toThrow()
    }
  }
  expect(nodeAt(list(["a"]), [0])?.p.text).toBe("a")
  expect(nodeAt(list(["a"]), [4, 1])).toBeUndefined()
})

// The usage plugin's screen, as plugins/usage/src/init.luau makes it.

test("the usage plugin's threads: tabs, a table with bars, and its hints, in a wide and a narrow window", () => {
  const threads = (selected: string) =>
    n("Column", {}, [
      txt("30 days · by thread"),
      n("Tabs", { tabs: [{ id: "day", title: "Day" }, { id: "thread", title: "Thread" }], selected: "thread" }, [
        n(
          "Table",
          {
            columns: [
              { key: "name", min: 10, max: 32, flex: true },
              { key: "bar", min: 8, flex: true, drop: 2 },
              { key: "turns", min: 10, align: "right", drop: 3 },
              { key: "tokens", min: 7, align: "right", drop: 1 },
              { key: "cost", min: 9, align: "right" },
            ],
            rows: ["c1", "c2"].map((id, i) => ({ id, cells: { name: `thread ${id}`, bar: { node: 2 * i }, turns: "3 turns", tokens: "12k", cost: { node: 2 * i + 1 } } })),
            selected,
          },
          [n("Progress", { progress: 1 }), txt("$1.20", { color: "t3" }), n("Progress", { progress: 0.5 }), txt("$0.60", { color: "t3" })],
        ),
      ]),
      n("KeyHint", { keys: [["enter", "turns"], ["esc", "close"]] }),
    ])
  const cellsAt = (room: number) => cells(all(draw(threads("c1"), { width: room })).find((d) => d.class === "view-table")!)
  expect(cellsAt(100)).toEqual([["thread c1", "", "3 turns", "12k", "$1.20"], ["thread c2", "", "3 turns", "12k", "$0.60"]])
  expect(cellsAt(50)[0]).toEqual(["thread c1", "12k", "$1.20"])
  expect(viewKey(threads("c1"), "down")).toEqual(selects([1, 0], "c2"))
})
