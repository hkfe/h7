// The forms of a plugin's view: what each field's control is given, what an
// edit sends, how a Form is drawn, and the keys that are not a control's.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { viewKey } from "../src/view/collections"
import { CANCEL, edited, type Field, fieldOf, numberFrom } from "../src/view/forms"
import { type Drawn, draw } from "../src/view/node"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const top = (tree: ViewNode): Drawn => draw(tree).children[0]!
const all = (d: Drawn): Drawn[] => [d, ...d.children.flatMap(all)]

const name = (p: Record<string, unknown> = {}) => n("TextField", { label: "Name", value: "Ada", ...p })
const dark = (p: Record<string, unknown> = {}) => n("Toggle", { label: "Dark mode", value: false, ...p })
const size = (p: Record<string, unknown> = {}) => n("NumberField", { label: "Size", value: 4, min: 1, max: 6, ...p })
const theme = (p: Record<string, unknown> = {}) => n("Select", { label: "Theme", value: "ink", options: [{ value: "ash", label: "Ash" }, { value: "ink", label: "Ink" }], ...p })
const list = n("List", { items: [{ id: "a" }, { id: "b" }] }, [n("Text", { text: "a" }), n("Text", { text: "b" })])
const form = (fields: ViewNode[], p: Record<string, unknown> = {}) => n("Form", { submit_label: "Save", cancel: true, ...p }, fields)
const field = (node: ViewNode): Field => fieldOf(node.t, node.p)!

const SUBMIT = { path: [], event: { event: "submit" } }
const ESC = { path: [], event: { event: "key", value: "esc" } }

// Fields

test("each field as its control needs it", () => {
  expect(field(name({ help: "As others see it.", error: "taken", placeholder: "your name" }))).toEqual({
    kind: "text",
    label: "Name",
    value: "Ada",
    multiline: false,
    help: "As others see it.",
    error: "taken",
    placeholder: "your name",
  })
  expect(field(size({ step: 2 }))).toEqual({ kind: "number", label: "Size", value: 4, min: 1, max: 6, step: 2 })
  expect(field(dark({ value: true }))).toEqual({ kind: "toggle", label: "Dark mode", value: true })
  expect(field(theme())).toEqual({ kind: "select", label: "Theme", value: "ink", options: [{ value: "ash", label: "Ash" }, { value: "ink", label: "Ink" }] })
  expect(fieldOf("Text", { text: "x" })).toBeUndefined()
})

test("props of a wrong type are left out, never thrown on", () => {
  expect(field(name({ label: 3, value: { a: 1 }, help: 4, error: "", placeholder: [] }))).toEqual({ kind: "text", label: "", value: "", multiline: false })
  expect(field(size({ value: "4", min: "1", max: Number.NaN, step: -1 }))).toEqual({ kind: "number", label: "Size", value: undefined })
  expect(field(dark({ value: "yes" }))).toMatchObject({ value: false })
  expect(field(theme({ value: "", options: [null, { value: "a" }, { value: "b", label: "B" }, { value: "b", label: "again" }] }))).toMatchObject({ value: undefined, options: [{ value: "b", label: "B" }] })
  // One that is no option is still said.
  expect(field(theme({ value: "lime", options: "x" }))).toMatchObject({ value: "lime", options: [] })
})

test("a text of one line has no line breaks, one of several keeps them; no control characters", () => {
  expect(field(name({ value: "one\ntwo\x1b" }))).toMatchObject({ value: "onetwo" })
  expect(field(name({ value: "one\r\ntwo\x1b\tx", multiline: true }))).toMatchObject({ value: "one\ntwo\tx", multiline: true })
  expect(field(size({ value: 0.1 + 0.2 }))).toMatchObject({ value: 0.3 })
})

test("an edit sets the value here and sends it; a Toggle has an event of its own", () => {
  expect(edited([0, 1], field(name()), "Ada L")).toEqual({ path: [0, 1], set: { value: "Ada L" }, event: { event: "change", value: "Ada L" } })
  expect(edited([], field(dark()), true)).toEqual({ path: [], set: { value: true }, event: { event: "toggle", value: true } })
  expect(edited([], field(size()), 5).event).toEqual({ event: "change", value: 5 })
  expect(edited([], field(theme()), "ash").event).toEqual({ event: "change", value: "ash" })
  // What is pasted can hold what no key types, which the core refuses.
  expect(edited([], field(name()), "a\tb\x1b[2J\r\n").set).toEqual({ value: "a b[2J" })
  expect(edited([], field(name({ multiline: true })), "a\r\nb\x00").set).toEqual({ value: "a\nb" })
})

test("a typed number stays inside its limits, but may still be on its way up to the least", () => {
  const typed = (text: string, p: Record<string, unknown> = {}, done = false) => numberFrom(field(size(p)) as Field & { kind: "number" }, text, done)
  expect([typed("5"), typed("60"), typed("0.30000000000000004")]).toEqual([5, 6, 0.3])
  for (const none of ["", " ", "-", "1e", "x", "Infinity"]) expect(typed(none)).toBeUndefined()
  expect([typed("1", { min: 10, max: 50 }), typed("1", { min: 10, max: 50 }, true)]).toEqual([1, 10])
  expect(typed("-59", { min: -10 })).toBe(-10)
  expect(Object.is(typed("-0", { min: undefined }), 0)).toBe(true)
})

// Drawn

test("a field is given to the page with its path, at the size its parent gives it", () => {
  const drawn = top(n("Row", {}, [name(), n("Column", {}, [theme({ grow: 1 })])]))
  expect(all(drawn).filter((d) => d.field).map((d) => [d.class, d.field!.kind, d.path])).toEqual([
    ["view-textfield", "text", [0]],
    ["view-select", "select", [1, 0]],
  ])
  // As the root, as the chats plugin's rename is.
  expect(top(name())).toMatchObject({ path: [], field: { kind: "text", value: "Ada" } })
})

test("Form: its fields line up by the widest label, then its buttons", () => {
  const drawn = top(form([name(), n("Box", { title: "Look" }, [dark()])]))
  expect(drawn).toMatchObject({ class: "view-form", attrs: { role: "group" }, style: { "--label": "10ch" } })
  const buttons = drawn.children.at(-1)!.children
  expect(buttons.map((b) => [b.text, b.attrs, b.press, b.path])).toEqual([
    ["Save", { role: "button", tabindex: "0" }, SUBMIT, []],
    ["Cancel", { role: "button", tabindex: "0" }, ESC, [CANCEL]],
  ] as never)
  expect(top(form([], { submit_label: "", cancel: undefined })).children.at(-1)!.children.map((b) => b.text)).toEqual(["Submit"])
  expect(top(form([name({ label: "x".repeat(60) })])).style?.["--label"]).toBe("25ch")
})

// Keys

test("Form keys: ctrl+s sends it from any field, esc cancels when it can", () => {
  const tree = form([name(), dark()])
  for (const focus of [undefined, [0], [1], []]) {
    for (const key of ["ctrl+s", "cmd+s"]) expect(viewKey(tree, key, { focus })).toEqual(SUBMIT as never)
    expect(viewKey(tree, "esc", { focus })).toEqual(ESC as never)
  }
  expect(viewKey(form([name()], { cancel: undefined }), "esc", { focus: [0] })).toBeUndefined()
})

test("Form keys: enter goes on from a field of one line, last to the submit button", () => {
  const tree = form([name(), n("Row", {}, [name({ visible: false }), size()]), list])
  const next = (focus: number[]) => viewKey(tree, "enter", { focus })?.focus
  expect(next([0])).toEqual([1, 1])
  expect(next([1, 1])).toEqual([2])
  // In a List it is the List's.
  expect(viewKey(tree, "enter", { focus: [2] })?.event).toEqual({ event: "activate", value: "a" })
  expect(viewKey(form([name()]), "enter", { focus: [0] })?.focus).toEqual([])
  // A line break, or an open choice, is the control's.
  expect(viewKey(form([name({ multiline: true }), theme()]), "enter", { focus: [0] })).toBeUndefined()
  expect(viewKey(form([name({ multiline: true }), theme()]), "enter", { focus: [1] })).toBeUndefined()
})

test("Form keys: enter and space press the button that has the focus", () => {
  const tree = form([name()])
  for (const key of ["enter", "space", " "]) {
    expect(viewKey(tree, key, { focus: [] })).toEqual(SUBMIT as never)
    expect(viewKey(tree, key, { focus: [CANCEL] })).toEqual(ESC as never)
  }
  expect(viewKey(form([name()], { cancel: false }), "enter", { focus: [CANCEL] })).toBeUndefined()
  // With the focus nowhere nothing is sent off.
  expect(viewKey(tree, "enter")).toBeUndefined()
})

test("enter turns a Toggle, in a Form or not", () => {
  const did = { set: { value: true }, event: { event: "toggle", value: true } }
  expect(viewKey(form([name(), dark()]), "enter", { focus: [1] })).toEqual({ path: [1], ...did } as never)
  expect(viewKey(dark(), "enter", { focus: [] })).toEqual({ path: [], ...did } as never)
  expect(viewKey(dark(), "enter")).toBeUndefined()
})

test("what a control does with a key is left to it, also inside a List and a Tabs", () => {
  const tabs = n("Tabs", { tabs: [{ id: "a", title: "A" }, { id: "b", title: "B" }], selected: "a" }, [name()])
  const inList = n("List", { items: [{ id: "a" }, { id: "b" }] }, [name(), name()])
  for (const [tree, focus] of [[name(), []], [form([name()]), [0]], [tabs, [0]], [inList, [0]], [form([tabs]), [0, 0]]] as [ViewNode, number[]][]) {
    for (const key of ["j", "k", "x", "space", "backspace", "up", "down", "left", "right", "home", "end", "tab", "shift+tab"]) expect({ key, did: viewKey(tree, key, { focus }) }).toEqual({ key, did: undefined })
  }
})

test("in a Form left and right move a Tabs, and Tab goes on", () => {
  const tabs = n("Tabs", { tabs: [{ id: "a", title: "A" }, { id: "b", title: "B" }], selected: "a" }, [list])
  const tree = form([name(), tabs])
  for (const focus of [[1], [1, 0]]) {
    expect(viewKey(tree, "right", { focus })?.event).toEqual({ event: "select", value: "b" })
    expect(viewKey(tree, "tab", { focus })).toBeUndefined()
  }
  expect(viewKey(tree, "down", { focus: [1, 0] })?.path).toEqual([1, 0])
})
