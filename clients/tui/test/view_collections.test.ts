// Components wave B, the collections: List, Table, Tree and Tabs, drawn
// and driven from the keyboard.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { collectionPaths, viewKey } from "../src/view/collections"
import { measure, nodeAt, renderView } from "../src/view/node"
import { type Line, plain } from "../src/view/text"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const txt = (text: string, p: Record<string, unknown> = {}) => n("Text", { text, ...p })
const NOW = Date.UTC(2026, 11, 20, 12, 0, 0)
const draw = (tree: ViewNode, columns: number, more: { rows?: number; color?: "none" } = {}) =>
  renderView(tree, columns, { now: NOW, ...more }).lines.map((l) => plain(l))
const styleOf = (lines: Line[], text: string) => lines.flat().find((s) => s.text.includes(text))?.style

/** A List of `ids`, each item's content its id; `more` sets the List's props. */
function list(ids: string[], more: Record<string, unknown> = {}, flags: Record<string, Record<string, unknown>> = {}): ViewNode {
  return n(
    "List",
    { items: ids.map((id) => ({ id, ...flags[id] })), ...more },
    ids.map((id) => ({ ...txt(id), k: id })),
  )
}

/** `tree` with `props` set on the node at `path`, as the client does with a key's result. */
function set(tree: ViewNode, path: number[], props: Record<string, unknown>): ViewNode {
  if (path.length === 0) return { ...tree, p: { ...tree.p, ...props } }
  const [i, ...rest] = path
  return { ...tree, c: tree.c!.map((c, k) => (k === i ? set(c, rest, props) : c)) }
}

/** Presses `keys` one after another on `tree`, applying each result; the events sent. */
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

// List

test("List: one row per item, the selection marked and on its band", () => {
  const { lines } = renderView(list(["alpha", "beta"], { selected: "beta" }), 10)
  expect(lines.map((l) => plain(l))).toEqual(["  alpha   ", "▌ beta    "])
  expect(styleOf(lines, "▌")).toEqual({ fg: "accent", bg: "sel_bg" })
  expect(styleOf(lines, "beta")?.bg).toBe("sel_bg")
  expect(styleOf(lines, "alpha")?.bg).toBeUndefined()
})

test("List: with no selection the first item that is not a heading is selected", () => {
  const tree = list(["files", "a", "b"], {}, { files: { heading: true } })
  expect(draw(tree, 8)).toEqual(["  files ", "▌ a     ", "  b     "])
  // A selection that names no item, or a heading, is the first too.
  expect(draw(list(["files", "a"], { selected: "files" }, { files: { heading: true } }), 8)[1]).toBe("▌ a     ")
  expect(draw(list(["a", "b"], { selected: "gone" }), 6)[0]).toBe("▌ a   ")
})

test("List: depth indents, dim items are dimmed", () => {
  const tree = list(["root", "child"], {}, { child: { depth: 1, dim: true } })
  const { lines } = renderView(tree, 12)
  expect(lines.map((l) => plain(l))).toEqual(["▌ root      ", "    child   "])
  expect(styleOf(lines, "child")).toEqual({ fg: "t4" })
})

test("List: an item's content is cut to its room", () => {
  expect(draw(list(["a long item name"]), 8)).toEqual(["▌ a lon…"])
})

test("List: empty, it shows its empty text, else nothing", () => {
  expect(draw(n("List", { items: [], empty: "no threads" }), 14)).toEqual(["  no threads  "])
  expect(draw(n("List", { items: [] }), 6)).toEqual([])
})

test("List: too many to fit, it scrolls to the selection and counts what is hidden", () => {
  const ids = ["a", "b", "c", "d", "e", "f"]
  expect(draw(list(ids), 12, { rows: 4 })).toEqual(["▌ a         ", "  b         ", "  c         ", "  ↓ 3 more  "])
  expect(draw(list(ids, { selected: "d" }), 12, { rows: 4 })).toEqual(["  ↑ 2 more  ", "  c         ", "▌ d         ", "  ↓ 2 more  "])
  expect(draw(list(ids, { selected: "f" }), 12, { rows: 4 })).toEqual(["  ↑ 3 more  ", "  d         ", "  e         ", "▌ f         "])
})

test("List: under three rows high it shows the selection without the more rows", () => {
  const ids = ["a", "b", "c", "d"]
  expect(draw(list(ids, { selected: "c", height: 1 }), 6)).toEqual(["▌ c   "])
  expect(draw(list(ids, { selected: "c", height: 2 }), 6)).toEqual(["  b   ", "▌ c   "])
  expect(draw(list(ids, { selected: "a", height: 2 }), 6)).toEqual(["▌ a   ", "  b   "])
})

test("List: without colour the selection is its mark only", () => {
  const { lines } = renderView(list(["a", "b"]), 4, { color: "none" })
  expect(lines.map((l) => plain(l))).toEqual(["▌ a ", "  b "])
  expect(lines.flat().some((s) => s.style?.bg !== undefined)).toBe(false)
})

test("List: an item without its content draws an empty row; without items it falls back", () => {
  expect(draw(n("List", { items: [{ id: "a" }, { id: "b" }] }, [txt("a")]), 4)).toEqual(["▌ a ", "    "])
  // The server removes an items prop of the wrong type, so it is missing here.
  expect(draw(n("List", { fallback: "two items" }), 10)).toEqual(["two items "])
})

test("List: a click on an item names its content", () => {
  const view = renderView(list(["a", "b"]), 6)
  expect(nodeAt(view, 3, 1)).toEqual([1])
  expect(nodeAt(view, 0, 1)).toEqual([])
})

test("List: measured, the widest item and its lead", () => {
  expect(measure(list(["a", "three"], {}, { a: { depth: 2 } }))).toBe(7)
})

test("List: empty, measured with its empty text, so in a Row the text is not cut", () => {
  const empty = n("List", { items: [], empty: "no plugins" })
  expect(measure(empty)).toBe(2 + 10)
  expect(draw(n("Row", {}, [empty, txt("x")]), 20)[0]).toContain("  no plugins")
})

test("List keys: up and down move the selection, skipping headings, and send select", () => {
  const tree = list(["h", "a", "b", "c"], {}, { h: { heading: true } })
  const { tree: after, events } = press(tree, ["down", "down", "down", "up"])
  expect(after.p.selected).toBe("b")
  expect(events).toEqual([
    { path: [], event: "select", value: "b" },
    { path: [], event: "select", value: "c" },
    { path: [], event: "select", value: "b" },
  ])
  // j and k too; home and end; at an end nothing is sent but the key is taken.
  expect(press(tree, ["j", "j", "k"]).tree.p.selected).toBe("b")
  expect(press(tree, ["end"]).tree.p.selected).toBe("c")
  expect(press(set(tree, [], { selected: "c" }), ["home"]).tree.p.selected).toBe("a")
  expect(viewKey(tree, "up")).toEqual({ path: [] })
})

test("List keys: page up and down move a page", () => {
  const ids = Array.from({ length: 30 }, (_, i) => `i${i}`)
  expect(press(list(ids), ["pagedown"]).tree.p.selected).toBe("i10")
  expect(viewKey(list(ids), "pagedown", { page: 5 })?.set).toEqual({ selected: "i5" })
  expect(press(list(ids, { selected: "i3" }), ["pageup"]).tree.p.selected).toBe("i0")
})

test("List keys: enter activates the selected item", () => {
  expect(viewKey(list(["a", "b"], { selected: "b" }), "enter")).toEqual({ path: [], event: { event: "activate", value: "b" } })
  expect(viewKey(n("List", { items: [] }), "enter")).toBeUndefined()
})

test("List keys: a key a list does not take is left", () => {
  expect(viewKey(list(["a"]), "x")).toBeUndefined()
  expect(viewKey(list(["a"]), "tab")).toBeUndefined()
})

// Table

const COLUMNS = [
  { key: "name", title: "Name", flex: true, min: 6 },
  { key: "state", title: "State", min: 7, drop: 2 },
  { key: "age", title: "Age", min: 3, align: "right", drop: 1 },
]

function table(more: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode {
  return n(
    "Table",
    {
      columns: COLUMNS,
      rows: [
        { id: "git", cells: { name: "git", state: "loaded", age: "4m" } },
        { id: "motion", cells: { name: "motion", state: "lazy", age: "2h" } },
      ],
      ...more,
    },
    c,
  )
}

test("Table: columns laid out as the v1 list's, the header on top", () => {
  expect(draw(table({ header: true }), 32)).toEqual([
    "     Name          State    Age ",
    "▌    git           loaded    4m ",
    "     motion        lazy      2h ",
  ])
  const { lines } = renderView(table({ header: true }), 32)
  expect(styleOf(lines, "Name")).toEqual({ fg: "t3", bold: true })
  expect(styleOf(lines, "loaded")?.bg).toBe("sel_bg")
})

test("Table: narrow, the column with the highest drop goes first", () => {
  expect(draw(table(), 24)).toEqual(["▌    git             4m ", "     motion          2h "])
  expect(draw(table(), 14)).toEqual(["▌    git      ", "     motion   "])
})

test("Table: a cell can be a node, as can a glyph and a mark", () => {
  const tree = n(
    "Table",
    {
      columns: [{ key: "name", min: 4, flex: true }, { key: "bar", min: 6 }],
      rows: [{ id: "a", cells: { name: "a", bar: { node: 0 } }, glyph: { node: 1 }, mark: "*" }],
    },
    [n("Progress", { progress: 0.5, width: 6 }), txt("●", { color: "ok" })],
  )
  const view = renderView(tree, 20)
  expect(plain(view.lines[0]!)).toBe("▌* ● a       ███─── ")
  expect(nodeAt(view, 14, 0)).toEqual([0])
  expect(nodeAt(view, 3, 0)).toEqual([1])
})

test("Table: rows under others get a tree connector; headings have no glyph and are skipped", () => {
  const tree = n("Table", {
    columns: [{ key: "name", min: 8, flex: true }],
    rows: [
      { id: "h", cells: { name: "Threads" }, heading: true },
      { id: "a", cells: { name: "main" } },
      { id: "b", cells: { name: "sub one" }, depth: 1 },
      { id: "c", cells: { name: "sub two" }, depth: 1 },
    ],
  })
  expect(draw(tree, 20)).toEqual(["   Threads          ", "▌    main           ", "   ├   sub one      ", "   └   sub two      "])
  expect(press(tree, ["up", "down"]).events).toEqual([{ path: [], event: "select", value: "b" }])
})

test("Table: empty, its empty text; measured, its columns", () => {
  expect(draw(table({ rows: [], empty: "no plugins" }), 14)).toEqual(["  no plugins  "])
  // The lead, the columns and gaps, one at the right; a flex column wants twice its min, so drawn that wide it drops nothing.
  expect(measure(table())).toBe(5 + 12 + 2 + 7 + 2 + 3 + 1)
  expect(draw(table(), 32)[0]).toContain("loaded")
})

test("Table: a column with no min is as wide as its widest cell, at most its max", () => {
  const cols = (state: Record<string, unknown>) => [{ key: "name", min: 6 }, { key: "state", title: "State", ...state }]
  const t = (state: Record<string, unknown>, more: Record<string, unknown> = {}) => table({ columns: cols(state), ...more })
  expect(draw(t({}), 20)).toEqual(["▌    git     loaded ", "     motion  lazy   "])
  // Measured as drawn.
  expect(measure(t({}))).toBe(5 + 6 + 2 + 6 + 1)
  expect(draw(t({ max: 4 }), 20)[0]).toBe("▌    git     loa…   ")
  // With the header on, the title counts too.
  expect(measure(t({ title: "Loaded state" }, { header: true }))).toBe(5 + 6 + 2 + 12 + 1)
})

test("Table: a fixed column with a min still fits its widest cell, at most its max, and is measured as drawn", () => {
  const tree = table({ columns: [{ key: "name", min: 6 }, { key: "state", min: 6, max: 12 }], rows: [{ id: "a", cells: { name: "a", state: "loaded-long" } }] })
  const w = measure(tree)
  expect(w).toBe(5 + 6 + 2 + 11 + 1)
  expect(draw(tree, w)[0]).toContain("loaded-long")
  const capped = table({ columns: [{ key: "name", min: 6 }, { key: "state", min: 6, max: 8 }], rows: [{ id: "a", cells: { name: "a", state: "loaded-long" } }] })
  expect(measure(capped)).toBe(5 + 6 + 2 + 8 + 1)
  expect(draw(capped, measure(capped))[0]).toContain("loaded-…")
})

test("Table: empty, measured with its empty text when that is wider than its columns", () => {
  const empty = table({ rows: [], empty: "no plugins installed here yet, try Browse" })
  expect(measure(empty)).toBe(2 + 41)
  expect(draw(n("Row", {}, [empty, txt("x")]), 60)[0]).toContain("try Browse")
  expect(measure(table({ rows: [], empty: "none" }))).toBe(5 + 12 + 2 + 7 + 2 + 3 + 1)
})

test("Table: a flex column with no min does not make others drop while they fit", () => {
  const long = "x".repeat(60)
  const tree = n("Table", {
    columns: [{ key: "title", flex: true }, { key: "age", min: 3, drop: 1 }],
    rows: [{ id: "a", cells: { title: long, age: "4m" } }],
  })
  expect(draw(tree, 100)[0]).toContain("4m")
})

test("Table: drawn at its measured width, a flex column with a low max drops nothing", () => {
  const tree = n("Table", {
    columns: [{ key: "name", flex: true, min: 8, max: 12 }, { key: "age", min: 2, drop: 1 }],
    rows: [{ id: "a", cells: { name: "alpha", age: "4m" } }],
  })
  const w = measure(tree)
  expect(w).toBe(5 + 12 + 2 + 2 + 1)
  expect(draw(tree, w)[0]).toContain("4m")
})

test("Table: drawn at its measured width, two flex columns with unequal wants are not cut", () => {
  const title = "fix the login redirect loop on staging"
  const tree = n("Table", {
    columns: [{ key: "title", flex: true }, { key: "desc", flex: true }],
    rows: [{ id: "a", cells: { title, desc: "ok" } }],
  })
  const w = measure(tree)
  const row = draw(tree, w)[0]!
  expect(row).toContain(title)
  expect(row).toContain("ok")
  expect(row).not.toContain("…")
  // Narrower, the wide one gives up cells; the short one still fits.
  const narrow = draw(tree, w - 4)[0]!
  expect(narrow).toContain("ok")
  expect(narrow).toContain("…")
})

test("Table: a deep row is not cut at the Table's measured width", () => {
  const tree = n("Table", {
    columns: [{ key: "name" }],
    rows: [
      { id: "h", cells: { name: "Group" }, heading: true },
      { id: "root", cells: { name: "root" } },
      { id: "child", cells: { name: "child" }, depth: 1 },
      { id: "child1", cells: { name: "child1" }, depth: 2 },
    ],
  })
  const w = measure(tree)
  expect(w).toBe(5 + 6 + 4 + 1)
  expect(draw(tree, w)).toEqual(["   Group        ", "▌    root       ", "   ├   child    ", "     └   child1 "])
})

test("Table keys: as a List's", () => {
  expect(press(table(), ["down"]).events).toEqual([{ path: [], event: "select", value: "motion" }])
  expect(viewKey(table(), "enter")?.event).toEqual({ event: "activate", value: "git" })
})

// Tree

/** src (a.rs, view (b.rs)), README, as a Tree's items in order with depths. */
function tree(more: Record<string, unknown> = {}): ViewNode {
  const items = [
    { id: "src", depth: 0 },
    { id: "a.rs", depth: 1 },
    { id: "view", depth: 1 },
    { id: "b.rs", depth: 2 },
    { id: "README", depth: 0 },
  ]
  return n(
    "Tree",
    { items, ...more },
    items.map((i) => ({ ...txt(i.id), k: i.id })),
  )
}

test("Tree: closed nodes hide their children; open ones show them", () => {
  expect(draw(tree(), 14)).toEqual(["▌ ▸ src       ", "    README    "])
  expect(draw(tree({ open: { src: true } }), 14)).toEqual(["▌ ▾ src       ", "      a.rs    ", "    ▸ view    ", "    README    "])
  expect(draw(tree({ open: { src: true, view: true } }), 14)).toEqual([
    "▌ ▾ src       ",
    "      a.rs    ",
    "    ▾ view    ",
    "        b.rs  ",
    "    README    ",
  ])
})

test("Tree: an open node under a closed one stays hidden; a hidden selection shows on its closest shown parent", () => {
  expect(draw(tree({ open: { view: true }, selected: "b.rs" }), 14)).toEqual(["▌ ▸ src       ", "    README    "])
  const closed = tree({ open: { src: true }, selected: "b.rs" })
  expect(draw(closed, 14)).toEqual(["  ▾ src       ", "      a.rs    ", "▌   ▸ view    ", "    README    "])
  // Keys act on that parent too.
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

test("Tree keys: up and down go over the shown items only; space toggles; enter activates", () => {
  expect(press(tree(), ["down"]).tree.p.selected).toBe("README")
  expect(viewKey(tree(), " ")?.event).toEqual({ event: "toggle", value: { src: true } })
  expect(viewKey(tree({ selected: "README" }), " ")).toEqual({ path: [] })
  expect(viewKey(tree(), "enter")?.event).toEqual({ event: "activate", value: "src" })
})

test("Tree: without colour the arrows are still drawn; measured with closed nodes too, so opening one does not widen it", () => {
  expect(draw(tree(), 10, { color: "none" })).toEqual(["▌ ▸ src   ", "    README"])
  // b.rs: the lead, two levels, the arrow's room, the name.
  expect(measure(tree())).toBe(2 + 4 + 2 + 4)
})

// Tabs

function tabs(more: Record<string, unknown> = {}): ViewNode {
  return n(
    "Tabs",
    {
      tabs: [{ id: "installed", title: "Installed", badge: "20" }, { id: "browse", title: "Browse" }, { id: "logs", title: "Logs" }],
      selected: "installed",
      ...more,
    },
    [txt("the tab's content")],
  )
}

test("Tabs: the titles on top, the selected one marked, then a rule and the content", () => {
  const { lines } = renderView(tabs(), 30)
  expect(lines.map((l) => plain(l))).toEqual([
    " Installed 20  Browse  Logs   ",
    "──────────────────────────────",
    "the tab's content             ",
  ])
  expect(styleOf(lines, "Installed")).toEqual({ fg: "accent", bold: true, underline: true })
  expect(styleOf(lines, "20")).toEqual({ fg: "t2" })
  expect(styleOf(lines, "Browse")).toEqual({ fg: "t3" })
  expect(styleOf(lines, "───")).toEqual({ fg: "hair" })
})

test("Tabs: without colour the selected title is bracketed", () => {
  expect(draw(tabs({ selected: "browse" }), 30, { color: "none" })[0]).toBe(" Installed 20 [Browse] Logs   ")
})

test("Tabs: given rows, the content takes what the titles leave", () => {
  expect(draw(tabs(), 20, { rows: 4 })).toEqual([" Installed 20  Brow…", "────────────────────", "the tab's content   ", "                    "])
  expect(nodeAt(renderView(tabs(), 20, { rows: 4 }), 2, 2)).toEqual([0])
})

test("Tabs: without rows given, the content is as high as it needs", () => {
  const tree = { ...tabs(), c: [n("Column", {}, [txt("one"), txt("two")])] }
  expect(draw(tree, 12).slice(2)).toEqual(["one         ", "two         "])
})

test("Tabs: measures its content in the rows under the titles, so a Box keeps its title", () => {
  const box = n("Box", { title: "A long box title here" }, [txt("x")])
  const tb = n("Tabs", { tabs: [{ id: "a", title: "A" }], selected: "a" }, [box])
  expect(measure(tb)).toBe(measure(box))
  expect(measure(tb)).toBeGreaterThan(20)
  // With the titles and rule taking two of four rows, the Box has two: still a border.
  expect(measure(tb, { rows: 4 })).toBe(measure(box, { rows: 2 }))
})

test("Tabs keys: tab and shift+tab move between tabs, round", () => {
  const { tree: after, events } = press(tabs(), ["tab", "tab", "tab", "shift+tab"])
  expect(events.map((e) => (e as { value: unknown }).value)).toEqual(["browse", "logs", "installed", "logs"])
  expect(after.p.selected).toBe("logs")
  expect(viewKey(tabs(), "down")).toBeUndefined()
})

test("Keys: a repeated id is dropped, so the selection can move past it", () => {
  const dup = list(["a", "a", "b"])
  expect(draw(dup, 6)).toEqual(["▌ a   ", "  b   "])
  expect(press(dup, ["down"]).events).toEqual([{ path: [], event: "select", value: "b" }])
  const t = n("Table", { columns: [{ key: "name" }], rows: ["a", "a", "b"].map((id) => ({ id, cells: { name: id } })) })
  expect(press(t, ["down"]).events).toEqual([{ path: [], event: "select", value: "b" }])
  const tb = tabs({ tabs: [{ id: "a", title: "A" }, { id: "a", title: "A2" }, { id: "b", title: "B" }], selected: "a" })
  expect(press(tb, ["tab", "tab"]).events.map((e) => (e as { value: unknown }).value)).toEqual(["b", "a"])
})

// Keys in a view with several collections

test("keys go to the focused collection first, then the ones around it", () => {
  const view = n("Tabs", { tabs: [{ id: "a", title: "A" }, { id: "b", title: "B" }], selected: "a" }, [list(["x", "y"])])
  expect(collectionPaths(view)).toEqual([[], [0]])
  // Without a focus, the innermost takes the keys it knows.
  expect(viewKey(view, "down")).toEqual({ path: [0], set: { selected: "y" }, event: { event: "select", value: "y" } })
  expect(viewKey(view, "tab")?.path).toEqual([])
  // Focused on the tabs, the list inside is not asked.
  expect(viewKey(view, "down", { focus: [] })).toBeUndefined()
  expect(viewKey(view, "tab", { focus: [0] })?.path).toEqual([])
})

test("keys go only to collections that are drawn", () => {
  // A Tabs draws its first child only.
  const tabs = n("Tabs", { tabs: [{ id: "a", title: "A" }], selected: "a" }, [txt("x"), list(["x", "y"])])
  expect(collectionPaths(tabs)).toEqual([[]])
  expect(viewKey(tabs, "down")).toBeUndefined()
  // A List under a closed Tree node is hidden; open, it takes the key.
  const nested = (open: Record<string, boolean>) =>
    n("Tree", { items: [{ id: "top" }, { id: "inner", depth: 1 }], open }, [txt("top"), list(["x", "y"])])
  expect(collectionPaths(nested({}))).toEqual([[]])
  expect(viewKey(nested({}), "down")).toEqual({ path: [] })
  expect(collectionPaths(nested({ top: true }))).toEqual([[], [1]])
  expect(viewKey(nested({ top: true }), "down")?.path).toEqual([1])
  // A Table draws only the cells of its declared columns.
  const table = n("Table", { columns: [{ key: "name" }], rows: [{ id: "r", cells: { name: "r", other: { node: 0 } } }] }, [list(["x", "y"])])
  expect(collectionPaths(table)).toEqual([[]])
  expect(viewKey(table, "down")).toEqual({ path: [] })
  // A node drawn as its fallback draws no children as nodes.
  expect(collectionPaths(n("Gizmo", { fallback: "?" }, [list(["x"])]))).toEqual([])
  // A List scrolled out of sight, by the last draw's hits.
  const ids = ["a", "b", "c", "d", "e"]
  const outer = n("List", { items: ids.map((id) => ({ id })), height: 3 }, [...ids.slice(0, 4).map((id) => txt(id)), list(["x", "y"])])
  const view = renderView(outer, 10)
  expect(viewKey(outer, "down", { drawn: view.hits.map((h) => h.path) })).toEqual({ path: [], set: { selected: "b" }, event: { event: "select", value: "b" } })
  expect(viewKey(outer, "down")?.path).toEqual([4])
})

test("a collection the client did not declare takes no keys", () => {
  expect(viewKey(list(["a", "b"]), "down", { components: ["Text"] })).toBeUndefined()
})
