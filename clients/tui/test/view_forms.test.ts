// Components wave C, forms: Form, TextField, NumberField, Toggle and
// Select, drawn and edited from the keyboard. Fields are two-way: a key
// sets the value in the client's copy of the tree and sends it.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { viewKey } from "../src/view/collections"
import { COMPONENT_NAMES } from "../src/view/components"
import { formFields, formKey } from "../src/view/forms"
import { measure, renderView } from "../src/view/node"
import { type Line, plain } from "../src/view/text"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const draw = (tree: ViewNode, columns: number, more: { rows?: number; color?: "none"; focus?: number[] } = {}) =>
  renderView(tree, columns, more).lines.map((l) => plain(l).trimEnd())
const styleOf = (lines: Line[], text: string) => lines.flat().find((s) => s.text.includes(text))?.style

const name = (p: Record<string, unknown> = {}) => n("TextField", { label: "Name", value: "Ada", ...p })
const dark = (p: Record<string, unknown> = {}) => n("Toggle", { label: "Dark mode", value: false, ...p })
const THEMES = [
  { value: "ash", label: "Ash" },
  { value: "ink", label: "Ink" },
  { value: "sea", label: "Sea" },
]
const theme = (p: Record<string, unknown> = {}) => n("Select", { label: "Theme", value: "ink", options: THEMES, ...p })
const size = (p: Record<string, unknown> = {}) => n("NumberField", { label: "Size", value: 4, min: 1, max: 6, ...p })
const form = (fields: ViewNode[], p: Record<string, unknown> = {}) => n("Form", { submit_label: "Save", cancel: true, ...p }, fields)

/** `tree` with `props` set on the node at `path`, as the client does with a key's result. */
function set(tree: ViewNode, path: number[], props: Record<string, unknown>): ViewNode {
  if (path.length === 0) return { ...tree, p: { ...tree.p, ...props } }
  const [i, ...rest] = path
  return { ...tree, c: tree.c!.map((c, k) => (k === i ? set(c, rest, props) : c)) }
}

/** Presses `keys` one after another, applying each result and keeping the focus as the client does; the events sent. */
function press(tree: ViewNode, keys: string[], focus?: number[]): { tree: ViewNode; events: unknown[]; focus?: number[] } {
  const events: unknown[] = []
  for (const key of keys) {
    const out = viewKey(tree, key, { focus })
    if (!out) continue
    if (out.set) tree = set(tree, out.path, out.set)
    if (out.focus) focus = out.focus
    if (out.event) events.push({ path: out.path, ...out.event })
  }
  return { tree, events, focus }
}

// Fields, drawn

test("TextField: its label, then its value", () => {
  const { lines } = renderView(name(), 20)
  expect(lines.map((l) => plain(l))).toEqual(["  Name  Ada         "])
  expect(styleOf(lines, "Name")).toEqual({ fg: "t1" })
  expect(styleOf(lines, "Ada")).toEqual({ fg: "t0" })
  expect(measure(name())).toBe(11)
})

test("TextField: with focus, marked, its label bright and a cursor after the text", () => {
  const { lines } = renderView(name(), 20, { focus: [] })
  expect(plain(lines[0]!)).toBe("▌ Name  Ada         ")
  expect(styleOf(lines, "▌")).toEqual({ fg: "accent" })
  expect(styleOf(lines, "Name")).toEqual({ fg: "t0b", bold: true })
  expect(lines[0]!.find((s) => s.style?.bg === "cursor")?.text).toBe(" ")
  expect(draw(name(), 20, { focus: [], color: "none" })).toEqual(["▌ Name  Ada_"])
})

test("TextField: empty, its placeholder, quiet", () => {
  const { lines } = renderView(name({ value: "", placeholder: "your name" }), 24)
  expect(plain(lines[0]!).trimEnd()).toBe("  Name  your name")
  expect(styleOf(lines, "your name")).toEqual({ fg: "t3" })
})

test("TextField: too long, the end shows while it has focus, the start without", () => {
  const long = name({ value: "abcdefghijklmnop" })
  expect(draw(long, 16)).toEqual(["  Name  abcdefg…"])
  expect(draw(long, 16, { focus: [] })).toEqual(["▌ Name  …klmnop"])
})

test("TextField: its error under it; its help too while it has focus", () => {
  const field = name({ error: "taken", help: "As others see it." })
  expect(draw(field, 30)).toEqual(["  Name  Ada", "        taken"])
  expect(styleOf(renderView(field, 30).lines, "taken")).toEqual({ fg: "err" })
  expect(draw(field, 30, { focus: [] })).toEqual(["▌ Name  Ada", "        taken", "        As others see it."])
})

test("TextField: multiline, each line on its own row under the first", () => {
  expect(draw(name({ label: "Note", value: "one\ntwo", multiline: true }), 20)).toEqual(["  Note  one", "        two"])
  // One line only: the newlines go.
  expect(draw(name({ label: "Note", value: "one\ntwo" }), 20)).toEqual(["  Note  onetwo"])
})

test("TextField: multiline with focus, the cursor after the last line, also an empty one", () => {
  const note = (value: string) => draw(name({ label: "Note", value, multiline: true }), 20, { focus: [], color: "none" })
  expect(note("a\n")).toEqual(["▌ Note  a", "        _"])
  expect(note("a\nbc")).toEqual(["▌ Note  a", "        bc_"])
})

test("Toggle: on or off, in words", () => {
  const on = renderView(dark({ value: true }), 20).lines
  expect(plain(on[0]!).trimEnd()).toBe("  Dark mode  on")
  expect(styleOf(on, "on")).toEqual({ fg: "ok" })
  expect(draw(dark(), 20)).toEqual(["  Dark mode  off"])
})

test("Select: its option's label; a value with no option as it is", () => {
  expect(draw(theme(), 20)).toEqual(["  Theme  Ink"])
  expect(draw(theme({ value: "lime" }), 20)).toEqual(["  Theme  lime"])
  expect(draw(theme({ value: "" }), 20)).toEqual(["  Theme  none"])
})

test("NumberField: its number, without float noise", () => {
  expect(draw(size({ value: 0.1 + 0.2 }), 20)).toEqual(["  Size  0.3"])
})

test("A field with no value is drawn as its fallback", () => {
  expect(draw(n("Toggle", { label: "Dark", fallback: "Dark: on" }), 20)).toEqual(["Dark: on"])
})

// Form, drawn

test("Form: its fields with their labels lined up, then the submit button and its keys", () => {
  const tree = form([name(), dark()])
  expect(draw(tree, 40)).toEqual(["▌ Name       Ada", "  Dark mode  off", "", "   Save   ctrl+s submit · esc cancel"])
  const { lines } = renderView(tree, 40)
  expect(styleOf(lines, "Save")).toEqual({ fg: "t1", bg: "head_bg", bold: true })
})

test("Form: the focus is drawn where it is; on the form itself, on the button", () => {
  const tree = form([name(), dark()])
  expect(draw(tree, 40, { focus: [1] }).slice(0, 2)).toEqual(["  Name       Ada", "▌ Dark mode  off"])
  const { lines } = renderView(tree, 40, { focus: [] })
  expect(plain(lines[3]!).trimEnd()).toBe("▌  Save   ctrl+s submit · esc cancel")
  expect(styleOf(lines, "Save")).toEqual({ fg: "t0b", bg: "sel_bg", bold: true })
})

test("Form: narrow, the key hints go before the button does", () => {
  expect(draw(form([name()]), 12).at(-1)).toBe("   Save")
})

test("Form: fields inside layout nodes are its fields too", () => {
  const tree = form([n("Box", { title: "Who" }, [name()]), dark()])
  expect(draw(tree, 30, { focus: [1] })).toEqual([
    "╭─ Who ──────────────────────╮",
    "│   Name       Ada           │",
    "╰────────────────────────────╯",
    "▌ Dark mode  off",
    "",
    "   Save   ctrl+s submit",
  ])
})

test("Form: without colour, the button is bracketed", () => {
  expect(draw(form([name()]), 40, { color: "none" }).at(-1)).toBe("  [Save]  ctrl+s submit · esc cancel")
})

test("Form: wants its widest field or its footer", () => {
  expect(measure(form([name()]))).toBe(36)
  expect(measure(form([name({ value: "x".repeat(50) })]))).toBe(58)
})

// Keys: a field outside a Form takes them with the focus.

test("TextField: typed keys add to its value, backspace takes the last off; each change is sent", () => {
  const out = press(name(), ["!", "space", "j", "backspace"], [])
  expect(out.tree.p?.value).toBe("Ada! ")
  expect(out.events).toEqual([
    { path: [], event: "change", value: "Ada!" },
    { path: [], event: "change", value: "Ada! " },
    { path: [], event: "change", value: "Ada! j" },
    { path: [], event: "change", value: "Ada! " },
  ])
})

test("TextField: enter adds a line only when multiline; ctrl keys are not typed", () => {
  expect(press(name({ multiline: true }), ["enter", "x"], []).tree.p?.value).toBe("Ada\nx")
  expect(viewKey(name(), "enter", { focus: [] })).toBeUndefined()
  expect(viewKey(name(), "ctrl+x", { focus: [] })).toBeUndefined()
  expect(viewKey(name(), "up", { focus: [] })).toBeUndefined()
  // Backspace on nothing is still taken, so it does not go on to something else.
  expect(viewKey(name({ value: "" }), "backspace", { focus: [] })).toEqual({ path: [] })
})

test("Toggle: space or enter flips it and sends the toggle", () => {
  const out = press(dark(), ["space", "enter", " "], [])
  expect(out.tree.p?.value).toBe(true)
  expect(out.events).toEqual([
    { path: [], event: "toggle", value: true },
    { path: [], event: "toggle", value: false },
    { path: [], event: "toggle", value: true },
  ])
})

test("Select: left and right move through the options, wrapping; space moves on", () => {
  expect(press(theme(), ["right"], []).events).toEqual([{ path: [], event: "change", value: "sea" }])
  expect(press(theme(), ["right", "right"], []).tree.p?.value).toBe("ash")
  expect(press(theme(), ["left", "left"], []).tree.p?.value).toBe("sea")
  expect(press(theme(), ["space"], []).tree.p?.value).toBe("sea")
  // A value with no option starts from the first.
  expect(press(theme({ value: "lime" }), ["right"], []).tree.p?.value).toBe("ash")
  expect(viewKey(theme({ options: [] }), "right", { focus: [] })).toBeUndefined()
})

test("NumberField: left and right step within min and max; digits are typed; - turns the sign", () => {
  expect(press(size(), ["right", "right", "right"], []).events).toEqual([
    { path: [], event: "change", value: 5 },
    { path: [], event: "change", value: 6 },
  ])
  expect(press(size(), ["left", "left", "left", "left"], []).tree.p?.value).toBe(1)
  expect(press(size({ value: 0.1, step: 0.2, min: undefined, max: undefined }), ["right"], []).tree.p?.value).toBe(0.3)
  expect(press(size({ value: 0, max: undefined }), ["1", "2"], []).tree.p?.value).toBe(12)
  expect(press(size({ value: 12 }), ["backspace", "backspace"], []).tree.p?.value).toBe(0)
  expect(press(size({ value: 3, min: undefined }), ["-"], []).tree.p?.value).toBe(-3)
  expect(viewKey(size(), "x", { focus: [] })).toBeUndefined()
})

test("NumberField: typed digits stop at max; - stays within min and is no change on 0; . changes nothing", () => {
  expect(press(size({ value: 5, max: 10 }), ["9"], []).tree.p?.value).toBe(10)
  expect(press(size({ value: -5, min: -10, max: undefined }), ["9"], []).tree.p?.value).toBe(-10)
  // On its way up to min, a typed number is let be.
  expect(press(size({ value: 0, min: 10, max: undefined }), ["1", "5"], []).tree.p?.value).toBe(15)
  expect(press(size({ value: 3 }), ["-"], []).tree.p?.value).toBe(1)
  expect(viewKey(size({ value: 0, min: undefined }), "-", { focus: [] })).toEqual({ path: [] })
  expect(viewKey(size(), ".", { focus: [] })).toEqual({ path: [] })
})

test("Form: tab and shift+tab move the focus through its fields and its button, wrapping", () => {
  const tree = form([name(), dark(), theme()])
  expect(press(tree, ["tab"]).focus).toEqual([1])
  expect(press(tree, ["tab", "tab", "tab"]).focus).toEqual([])
  expect(press(tree, ["tab", "tab", "tab", "tab"]).focus).toEqual([0])
  expect(press(tree, ["shift+tab"]).focus).toEqual([])
  expect(press(tree, ["down", "down", "down", "down"]).focus).toEqual([])
  expect(press(tree, ["up"], [1]).focus).toEqual([0])
  // At the top, up is still taken.
  expect(viewKey(tree, "up")).toEqual({ path: [] })
})

test("Form: keys go to the field with focus; typed j and k are text, not moves", () => {
  const tree = form([name(), dark()])
  const out = press(tree, ["j", "tab", "space"])
  expect(out.events).toEqual([
    { path: [0], event: "change", value: "Adaj" },
    { path: [1], event: "toggle", value: true },
  ])
  expect(out.tree.c![0]!.p?.value).toBe("Adaj")
})

test("Form: enter in a one-line field moves on; on the button it submits", () => {
  const tree = form([name(), dark()])
  expect(press(tree, ["enter"]).focus).toEqual([1])
  expect(press(tree, ["enter"], []).events).toEqual([{ path: [], event: "submit" }])
  expect(press(tree, ["space"], []).events).toEqual([{ path: [], event: "submit" }])
})

test("Form: ctrl+s submits and esc cancels, from any field", () => {
  const tree = form([name(), dark()])
  expect(press(tree, ["ctrl+s"], [1]).events).toEqual([{ path: [], event: "submit" }])
  expect(press(tree, ["esc"], [0]).events).toEqual([{ path: [], event: "key", value: "esc" }])
})

test("Form: a field inside a layout node takes its keys; a hidden one is skipped", () => {
  const tree = form([n("Row", {}, [name(), dark({ visible: false })]), theme()])
  expect(press(tree, ["tab"]).focus).toEqual([1])
  expect(press(tree, ["x"]).events).toEqual([{ path: [0, 0], event: "change", value: "Adax" }])
})

test("Form: a field the last draw did not show is not a stop", () => {
  const tree = form([name(), dark(), theme()])
  expect(viewKey(tree, "tab", { drawn: [[], [0], [2]] })?.focus).toEqual([2])
})

test("Form: a List inside it with the focus takes its own keys", () => {
  const list = n("List", { items: [{ id: "a" }, { id: "b" }] }, [n("Text", { text: "a" }), n("Text", { text: "b" })])
  const tree = form([name(), list])
  expect(viewKey(tree, "down", { focus: [1] })).toEqual({ path: [1], set: { selected: "b" }, event: { event: "select", value: "b" } })
  expect(viewKey(tree, "down", { focus: [0] })?.focus).toEqual([1])
})

test("Form: a field under a Tabs in it takes its own keys; the Form's fields are not touched", () => {
  const tabs = n("Tabs", { tabs: [{ id: "a", title: "A" }], selected: "a" }, [name({ label: "Inner", value: "x" })])
  const tree = form([name(), tabs])
  const inner = [1, 0]
  const out = viewKey(tree, "y", { focus: inner })
  expect(out).toEqual({ path: inner, set: { value: "xy" }, event: { event: "change", value: "xy" } })
  // The Form takes no edit for its first field, and with the focus on
  // none of its fields tab goes to its first stop; ctrl+s still submits.
  const fields = formFields(tree, [], new Set(COMPONENT_NAMES))
  expect(formKey([], fields, inner, "y")).toBeUndefined()
  expect(formKey([], fields, inner, "tab")).toEqual({ path: [], focus: [0] })
  expect(viewKey(tree, "ctrl+s", { focus: inner })).toEqual({ path: [], event: { event: "submit" } })
  // Drawn, the focus is on the inner field, not the Form's first.
  expect(draw(tree, 40, { focus: inner }).filter((r) => r.includes("Name") || r.includes("Inner"))).toEqual(["  Name  Ada", "▌ Inner  x"])
})

test("Form: with no focus set, keys go to the first field drawn with it, before a List in the Form", () => {
  const list = n("List", { items: [{ id: "a" }, { id: "b" }] }, [n("Text", { text: "a" }), n("Text", { text: "b" })])
  const tree = form([name(), list])
  expect(viewKey(tree, "j")).toEqual({ path: [0], set: { value: "Adaj" }, event: { event: "change", value: "Adaj" } })
})

test("Form: with no focus set and a List first, keys go to the field drawn with the focus", () => {
  const list = n("List", { items: [{ id: "a" }, { id: "b" }] }, [n("Text", { text: "a" }), n("Text", { text: "b" })])
  const tree = form([list, name()])
  expect(draw(tree, 40).slice(2, 3)).toEqual(["▌ Name  Ada"])
  expect(viewKey(tree, "a")).toEqual({ path: [1], set: { value: "Adaa" }, event: { event: "change", value: "Adaa" } })
  expect(viewKey(tree, "j")?.path).toEqual([1])
  expect(press(tree, ["tab"]).focus).toEqual([])
})

test("Form: with no focus set and no field of its own, the button has it", () => {
  const list = n("List", { items: [{ id: "a" }] }, [name()])
  const tree = form([list])
  expect(viewKey(tree, "enter")).toEqual({ path: [], event: { event: "submit" } })
})

test("Form: without cancel, esc is not its own and no esc hint is shown", () => {
  const tree = form([name()], { cancel: undefined })
  expect(viewKey(tree, "esc")).toBeUndefined()
  expect(draw(tree, 40).at(-1)).toBe("   Save   ctrl+s submit")
})

test("A field outside a form takes keys only with the focus, as only then is it drawn with it", () => {
  const tree = n("Column", {}, [name(), dark()])
  expect(viewKey(tree, "space", { focus: [1] })).toEqual({ path: [1], set: { value: true }, event: { event: "toggle", value: true } })
  expect(viewKey(tree, "space", { focus: [0] })?.path).toEqual([0])
  expect(viewKey(tree, "space")).toBeUndefined()
  expect(draw(tree, 40)).toEqual(["  Name  Ada", "  Dark mode  off"])
})

test("With no focus set, a List goes before a field in its items", () => {
  const list = n("List", { items: [{ id: "a" }, { id: "b" }] }, [name(), name()])
  expect(viewKey(list, "j")).toEqual({ path: [], set: { selected: "b" }, event: { event: "select", value: "b" } })
})

test("Form: tab moves in and out of a Tabs in it and the fields it shows; the Tabs switches with left and right", () => {
  const tabs = n("Tabs", { tabs: [{ id: "a", title: "A" }, { id: "b", title: "B" }], selected: "a" }, [name({ label: "Inner", value: "x" })])
  const tree = form([name(), tabs])
  expect(press(tree, ["tab"]).focus).toEqual([1])
  expect(press(tree, ["tab", "tab"]).focus).toEqual([1, 0])
  expect(press(tree, ["tab", "tab", "tab"]).focus).toEqual([])
  expect(press(tree, ["tab", "tab", "tab", "tab"]).focus).toEqual([0])
  expect(press(tree, ["shift+tab"], [1, 0]).focus).toEqual([1])
  expect(press(tree, ["shift+tab", "shift+tab"], [1, 0]).focus).toEqual([0])
  // Typed in the inner field, its own; left and right switch the tab.
  expect(press(tree, ["tab", "tab", "y"]).tree.c?.[1]?.c?.[0]?.p?.value).toBe("xy")
  const switched = press(tree, ["right"], [1, 0])
  expect(switched.events).toEqual([{ path: [1], event: "select", value: "b" }])
  expect(switched.focus).toEqual([1, 0])
  expect(press(tree, ["left"], [1]).events).toEqual([{ path: [1], event: "select", value: "b" }])
})

test("Form: a List in it is a stop; tab leaves it", () => {
  const list = n("List", { items: [{ id: "a" }, { id: "b" }] }, [n("Text", { text: "a" }), n("Text", { text: "b" })])
  const tree = form([name(), list, dark()])
  expect(press(tree, ["tab"]).focus).toEqual([1])
  expect(press(tree, ["tab", "j"]).events).toEqual([{ path: [1], event: "select", value: "b" }])
  expect(press(tree, ["tab", "tab"]).focus).toEqual([2])
})
