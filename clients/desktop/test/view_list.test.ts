// A plugin's List: which items it has, which one is selected, how the keys
// move that, and how it is drawn, for the eye and for a screen reader.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { entriesOf, movedTo, PAGE, selectedAt } from "../src/view/list"
import { type Drawn, draw, MAX_VIEW_ELEMENTS } from "../src/view/node"
import { colorVar } from "../src/view/palette"

const text = (said: string, p: Record<string, unknown> = {}): ViewNode => ({ t: "Text", p: { text: said, ...p } })
const list = (items: unknown, c: ViewNode[] = [], more: Record<string, unknown> = {}): ViewNode => ({ t: "List", p: { items, ...more }, c })
const top = (tree: ViewNode, ids?: string, label?: string): Drawn => draw(tree, { ids, label }).children[0]!
const ids = (items: unknown) => entriesOf(items).map((entry) => entry.id)

test("what is no item, or repeats one, is skipped and keeps the others' places", () => {
  expect(entriesOf([{ id: "a" }, null, 3, { id: 4 }, { id: "a" }, { id: "b", depth: 99, heading: true, dim: 1 }])).toEqual([
    { id: "a", index: 0, depth: 0, heading: false, dim: false },
    { id: "b", index: 5, depth: 16, heading: true, dim: false },
  ])
  for (const none of [undefined, null, "ab", { id: "a" }]) expect(ids(none)).toEqual([])
})

test("the selection is the item named, else the first that is no heading", () => {
  const items = entriesOf([{ id: "h", heading: true }, { id: "a" }, { id: "b" }])
  expect(selectedAt(items, "b")).toBe(2)
  for (const other of ["h", "gone", undefined, 2]) expect(selectedAt(items, other)).toBe(1)
  expect(selectedAt(entriesOf([{ id: "h", heading: true }]), "h")).toBe(-1)
  expect(selectedAt([], undefined)).toBe(-1)
})

test("the keys skip headings and stop at the ends", () => {
  const items = entriesOf([{ id: "h", heading: true }, { id: "a" }, { id: "i", heading: true }, { id: "b" }, { id: "c" }])
  const to = (at: number, key: string) => movedTo(items, at, key)?.id
  expect([to(1, "ArrowDown"), to(3, "ArrowUp"), to(1, "ArrowUp"), to(4, "j"), to(4, "k")]).toEqual(["b", "a", "a", "c", "b"])
  expect([to(4, "Home"), to(1, "End"), to(1, "PageDown"), to(4, "PageUp")]).toEqual(["a", "c", "c", "a"])
  for (const key of ["x", "Enter", "constructor", "toString"]) expect(to(1, key)).toBeUndefined()
  expect(movedTo([], -1, "ArrowDown")).toBeUndefined()
  const long = entriesOf(Array.from({ length: 40 }, (_, i) => ({ id: `${i}` })))
  expect(movedTo(long, 3, "PageDown")?.index).toBe(3 + PAGE)
})

test("a row for each item: its content, whether it is selected, and the id a click gives", () => {
  const drawn = top(list([{ id: "a", heading: true }, { id: "b" }, { id: "c", depth: 2 }], [text("A"), text("B"), text("C")], { selected: "c" }), "v1", "model")
  expect(drawn.attrs).toEqual({ role: "listbox", tabindex: "0", "aria-label": "model", "aria-activedescendant": "v1-2" })
  expect(drawn.children.map((row) => [row.item, row.attrs?.role, row.attrs?.["aria-selected"], row.attrs?.id, row.children[0]?.text])).toEqual([
    [undefined, "presentation", undefined, "v1-0", "A"],
    ["b", "option", "false", "v1-1", "B"],
    ["c", "option", "true", "v1-2", "C"],
  ])
  expect(drawn.children[2]).toMatchObject({ path: [], class: "view-item", style: { "background-color": colorVar("sel_bg"), "padding-left": "4ch" } })
  expect(drawn.children[1]?.style?.["background-color"]).toBeUndefined()
})

test("without ids of its own no row has one", () => {
  const drawn = top(list([{ id: "a" }], [text("A")]))
  expect(drawn.attrs).toEqual({ role: "listbox", tabindex: "0" })
  expect(drawn.children[0]?.attrs).toEqual({ role: "option", "aria-selected": "true" })
})

test("contents that are missing, hidden or no node leave their row, and an item's id is never markup", () => {
  const c = [text("A", { visible: false }), null as unknown as ViewNode, text("C")]
  const drawn = top(list([{ id: "a" }, { id: "b" }, { id: '"><b' }, { id: "d" }], c), "v")
  expect(drawn.children.map((row) => row.children.map((kid) => kid.text))).toEqual([[], [], ["C"], []])
  expect(drawn.children.map((row) => row.attrs?.id)).toEqual(["v-0", "v-1", "v-2", "v-3"])
})

test("a dim item's text is dim whatever colour it has", () => {
  const row: ViewNode = { t: "Row", p: {}, c: [text("x", { color: "accent" })] }
  const drawn = top(list([{ id: "a", dim: true }], [row]))
  expect(drawn.children[0]?.children[0]?.children[0]?.style?.color).toBe(colorVar("t4")!)
})

test("an empty list says so, and has nothing to choose", () => {
  const drawn = top(list([], [], { empty: "No models" }))
  expect(drawn.attrs).toBeUndefined()
  expect(drawn.children.map((kid) => kid.text)).toEqual(["No models"])
  // Without `items` it is no List.
  expect(top({ t: "List", p: {}, c: [text("a"), text("b")] })).toMatchObject({ class: "view-fallback", text: "a b" })
})

test("a list draws no more than a view may", () => {
  const items = Array.from({ length: MAX_VIEW_ELEMENTS * 2 }, (_, i) => ({ id: `${i}` }))
  expect(top(list(items)).children.length).toBeLessThan(MAX_VIEW_ELEMENTS)
})
