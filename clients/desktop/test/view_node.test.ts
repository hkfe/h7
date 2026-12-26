// The generic renderer of plugin views: each component of wave A as
// elements, sizes in cells as CSS, colours by theme token, fallbacks for
// what it does not draw, hostile trees, and the status plugin's segment.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { SCHEMA } from "../src/view/components"
import { MAX_LENGTH, MAX_VIEW_ROWS } from "../src/view/layout"
import { DRAWN, type DrawOptions, type Drawn, MAX_VIEW_CHARS, MAX_VIEW_ELEMENTS, draw, fallbackText, textStyle } from "../src/view/node"
import { colorVar } from "../src/view/palette"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const txt = (text: string, p: Record<string, unknown> = {}) => n("Text", { text, ...p })
/** The element of the root node: the view's own holds it. */
const top = (tree: ViewNode, options?: DrawOptions): Drawn => draw(tree, options).children[0]!
const plain = (d: Drawn): string => (d.text ?? "") + d.children.map(plain).join("")
const all = (d: Drawn): Drawn[] => [d, ...d.children.flatMap(all)]
const size = (d: Drawn): number => all(d).length
/** The style of the element that holds `text`. */
const styleOf = (d: Drawn, text: string) => all(d).find((x) => x.text?.includes(text))?.style

test("what it draws is in the schemas, and each has its own class", () => {
  expect([...DRAWN].sort()).toEqual(Object.keys(SCHEMA.components).sort())
  const every = { text: "x", keys: [], items: [], at_ms: 1, progress: 0, columns: [], rows: [], tabs: [], selected: "", patch: "", label: "", value: 0, options: [] }
  for (const name of DRAWN) {
    expect(top(n(name, every)).class).toBe(`view-${name.toLowerCase()}`)
  }
})

// Text

test("Text: cut with … by default; clip and wrap", () => {
  expect(top(txt("main"))).toMatchObject({ tag: "div", text: "main", path: [], style: { "white-space": "pre", "text-overflow": "ellipsis", overflow: "hidden" } })
  expect(top(txt("main", { overflow: "clip" })).style).toMatchObject({ "white-space": "pre", "text-overflow": "clip" })
  expect(top(txt("main", { overflow: "wrap" })).style).toMatchObject({ "white-space": "pre-wrap", "overflow-wrap": "anywhere" })
  expect(top(txt("main", { overflow: 3 })).style).toMatchObject({ "text-overflow": "ellipsis" })
})

test("Text: control and bidi characters are dropped, line breaks kept", () => {
  expect(top(txt("a\nb\x1b[2Jc\td\u202e")).text).toBe("a\nb[2Jc    d")
  expect(top(txt("<b>&amp;")).text).toBe("<b>&amp;")
})

test("Text: styles by theme token; anything else is ignored", () => {
  expect(textStyle({ color: "accent", bg: "head_bg", bold: true, italic: true, underline: true })).toEqual({
    color: "var(--h7-accent, #ff8f40)",
    "background-color": "var(--h7-head_bg, #3a2214)",
    "font-weight": "bold",
    "font-style": "italic",
    "text-decoration-line": "underline",
  })
  expect(textStyle({ dim: true })).toEqual({ color: colorVar("t3")! })
  expect(textStyle({ dim: true, color: "ok" })).toEqual({ color: colorVar("ok")! })
  for (const color of ["#ff0000", "red;}", "url(x)", "constructor", "Accent Red", 3, null, "fg"]) expect(textStyle({ color, bg: color, bold: "yes" })).toEqual({})
})

test("Text: numbers are drawn, other values are not text", () => {
  expect(plain(draw(txt("", { text: 42 })))).toBe("42")
  expect(plain(draw(n("Text", { text: { a: 1 } })))).toBe("")
})

// Layout

test("Row: a gap in columns, growers by weight, and only the last child shrinks", () => {
  const row = top(n("Row", { gap: 1, align: "center" }, [txt("a", { grow: 2 }), n("Spacer"), txt("b", { width: "fill" }), txt("c", { width: 3 })]))
  expect(row.style).toMatchObject({ display: "flex", "column-gap": "1ch", "align-items": "center" })
  expect(row.children.map((c) => c.style?.flex)).toEqual(["2000 0 auto", "1000 0 auto", "1000 0 0%", "0 1 auto"])
  // Under a sum of 1 the browser would leave spare room unused.
  const half = top(n("Row", {}, [txt("L"), n("Spacer", { grow: 0.5 }), txt("R")]))
  expect(half.children[1]!.style?.flex).toBe("500 0 auto")
  expect(row.children[3]!.style?.width).toBe("3ch")
})

test("Column: a gap in rows, children across all of it unless aligned", () => {
  const kids = [txt("a"), txt("b", { width: "fit" }), txt("c", { width: 4 }), txt("d", { width: "fill" })]
  const across = (p: Record<string, unknown>) => top(n("Column", p, kids)).children.map((c) => c.style?.["align-self"])
  expect(top(n("Column", { gap: 2 }, kids)).style).toMatchObject({ "flex-direction": "column", "row-gap": "2lh" })
  expect(across({})).toEqual(["stretch", "start", "start", "stretch"])
  expect(across({ align: "end" })).toEqual(["end", "end", "end", "stretch"])
  const tall = top(n("Column", {}, [txt("a", { height: 2 }), txt("b", { height: "fill" })])).children
  expect(tall[0]!.style).toMatchObject({ height: "2lh", flex: "0 0 auto" })
  expect(tall[1]!.style).toMatchObject({ flex: "1000 0 0%" })
})

test("Stack: every layer is in the same cell, later ones on top", () => {
  const stack = top(n("Stack", { align: "end" }, [txt("under"), txt("top", { width: "fit", height: "fill" })]))
  expect(stack.style?.display).toBe("grid")
  expect(stack.children.map((c) => c.style?.["grid-area"])).toEqual(["1 / 1", "1 / 1"])
  expect(stack.children[1]!.style).toMatchObject({ "justify-self": "end", "align-self": "stretch" })
})

test("Stack: text in an upper layer hides what is under it, no wider than the text", () => {
  const bg = colorVar("bg")!
  const badge = n("Badge", { text: "3" })
  const stack = top(n("Stack", {}, [txt("aaaaaaaa"), n("Row", {}, [txt("bb"), n("KeyHint", { keys: [["esc"]] }), badge, txt("")])]))
  expect(stack.children[0]).toMatchObject({ text: "aaaaaaaa", children: [] })
  expect(styleOf(stack, "bb")).toEqual({ "background-color": bg })
  expect(styleOf(stack, "esc")?.["background-color"]).toBe(bg)
  expect(styleOf(stack, "3")?.["background-color"]).toBe(colorVar("badge_bg"))
  const [text, , , empty] = stack.children[1]!.children
  expect(text!.style?.["background-color"]).toBeUndefined()
  expect(empty!.children).toEqual([])
  // On a Box with a background it is that one, and after the Stack nothing covers.
  const box = top(n("Column", {}, [n("Box", { bg: "head_bg" }, [n("Stack", {}, [txt("a"), txt("b")]), txt("after")]), n("Stack", {}, [txt("c"), txt("d")])]))
  expect(styleOf(box, "b")).toEqual({ "background-color": colorVar("head_bg")! })
  expect(styleOf(box, "after")?.["background-color"]).toBeUndefined()
  expect(styleOf(box, "d")).toEqual({ "background-color": bg })
})

test("Box: a border by token, its titles, a background and padding", () => {
  const box = top(n("Box", { title: "git", right: "3", footer: "enter open", border_color: "accent", bg: "head_bg" }, [txt("main")]))
  expect(box.style).toMatchObject({ border: `1px solid ${colorVar("accent")}`, "border-radius": "1ch", padding: "0 1ch", "background-color": colorVar("head_bg")! })
  expect(box.children.map(plain)).toEqual(["git3", "main", "enter open"])
  // The frame is the Box's; the child keeps its own path.
  expect(box.children.map((c) => c.path)).toEqual([[], [], []])
  expect(box.children[1]!.children[0]!.path).toEqual([0])
  expect(top(n("Box", { border: "single" })).style?.["border-radius"]).toBeUndefined()
  expect(top(n("Box", { border: "none", title: "gone" }, [txt("x")]))).toMatchObject({ style: { padding: "0 0ch" }, children: [{ children: [{ text: "x" }] }] })
})

test("Box: its titles are in the border's colour, but for one meant for lines", () => {
  const frame = (border_color: string) => top(n("Box", { title: "Task", border_color }, [])).children[0]!.style?.color
  expect([frame("accent"), frame("agent_rail"), frame("hair")]).toEqual([colorVar("accent"), colorVar("t3"), colorVar("t3")])
})

test("Box: under two rows it has no border or titles, only its padding", () => {
  const box = n("Box", { title: "branch" }, [txt("main")])
  for (const one of [top(box, { rows: 1 }), top({ ...box, p: { ...box.p, height: 1 } }), top(n("Box", { height: 3 }, [box])).children[0]!.children[0]!]) {
    expect(one.style?.border).toBeUndefined()
    expect(one.style?.padding).toBe("0 1ch")
    expect(plain(one)).toBe("main")
  }
})

test("the root: its own size, or exactly the rows given", () => {
  expect(draw(txt("a")).style).toMatchObject({ "max-height": `${MAX_VIEW_ROWS}lh` })
  expect(draw(txt("a"), { rows: 1 }).style).toMatchObject({ height: "1lh", overflow: "hidden" })
  expect(top(txt("a", { width: 5, height: 2 })).style).toMatchObject({ width: "5ch", height: "2lh" })
  expect(top(txt("a"), { rows: 4 }).style?.flex).toBe("1000 0 0%")
})

test("Visible false draws nothing, and the paths after it still count it", () => {
  const row = top(n("Row", {}, [txt("a"), txt("b", { visible: false }), txt("c")]))
  expect(plain(row)).toBe("ac")
  expect(row.children.map((c) => c.path)).toEqual([[0], [2]])
  expect(draw(txt("a", { visible: false }))).toMatchObject({ path: [], children: [] })
})

// Badge, KeyHint, Time, Spinner, Progress

test("Badge: its text in the badge colours, or its own", () => {
  expect(styleOf(draw(n("Badge", { text: "dev" })), "dev")).toMatchObject({ color: colorVar("badge_fg")!, "background-color": colorVar("badge_bg")!, "font-weight": "bold" })
  expect(styleOf(draw(n("Badge", { text: "dev", color: "ok", bg: "#fff" })), "dev")).toMatchObject({ color: colorVar("ok")!, "background-color": colorVar("badge_bg")! })
})

test("KeyHint: keys and what they do; a bad entry is skipped", () => {
  const hint = draw(n("KeyHint", { keys: [["enter", "open"], ["esc"], "x", ["a", 2], [], ["b", "back", "more"]] }))
  expect(plain(hint)).toBe("enter open · esc")
  expect(styleOf(hint, "enter")).toEqual(textStyle({ color: "t1", bold: true }))
  expect(plain(draw(n("KeyHint", { keys: "enter" })))).toBe("")
})

test("Time: ago, elapsed and clock, and when it next changes", () => {
  const now = 1_000_000_000
  const at = (at_ms: unknown, format?: string) => {
    const d = draw(n("Time", { at_ms, ...(format ? { format } : {}) }), { now })
    return [plain(d), d.next && d.next - now]
  }
  expect(at(now - 41_500)).toEqual(["41s", 500])
  expect(at(now - 9 * 60_000)).toEqual(["9m", 60_000])
  expect(at(now - 2 * 3_600_000)).toEqual(["2h", 3_600_000])
  expect(at(now - 3_661_000, "elapsed")).toEqual(["1:01:01", 1000])
  expect(at(now + 5000, "elapsed")).toEqual(["0:00", 5000])
  expect(at(new Date(2026, 0, 2, 14, 5).getTime(), "clock")).toEqual(["14:05", undefined])
  for (const bad of [0, -1, "soon", 1e300]) expect(at(bad, "clock")).toEqual(["", undefined])
  // The soonest of several.
  expect(draw(n("Row", {}, [n("Time", { at_ms: now - 60_000 }), n("Time", { at_ms: now - 1_700 })]), { now }).next).toBe(now + 300)
})

test("Spinner: its preset's first frame", () => {
  expect(plain(draw(n("Spinner", { color: "agent" })))).toBe("⠋")
  expect(plain(draw(n("Spinner", { preset: "spinner_line" })))).toBe("-")
  for (const preset of ["constructor", "pulse", 3]) expect(plain(draw(n("Spinner", { preset })))).toBe("⠋")
})

test("Spinner and Progress to a screen reader: nothing, and how far it is", () => {
  expect(top(n("Spinner")).attrs).toEqual({ "aria-hidden": "true" })
  expect(top(n("Progress", { progress: 0.286, label: "2/7" })).attrs).toEqual({ role: "progressbar", "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": "29", "aria-label": "2/7" })
})

test("Progress: filled to its share, then its label", () => {
  const bar = (p: Record<string, unknown>) => top(n("Progress", p)).children
  expect(bar({ progress: 0.28, label: "28%" })[0]!.children[0]!.style).toMatchObject({ width: "28%", "background-color": colorVar("meter_on")! })
  expect(bar({ progress: 0.28, label: "28%" })[1]!.text).toBe("28%")
  expect([-1, 7, Number.NaN, "half"].map((progress) => bar({ progress })[0]!.children[0]!.style?.width)).toEqual(["0%", "100%", "0%", "0%"])
  expect(bar({ progress: 1, color: "ok", track: "t4" })[0]!.style?.["background-color"]).toBe(colorVar("t4"))
})

// Fallbacks

test("what it does not draw shows its fallback, its own text, or its children's", () => {
  expect(plain(draw(n("Sparkline", { fallback: "▁▃▅▇" })))).toBe("▁▃▅▇")
  expect(plain(draw(n("Markdown", { text: "# hi" }), { components: ["Text"] }))).toBe("# hi")
  expect(fallbackText(n("Fancy", {}, [txt("main"), n("Row", {}, [txt("●3"), txt(""), txt("no", { visible: false })])]))).toBe("main ●3")
  expect(styleOf(draw(n("Fancy", { color: "accent" }, [txt("main")])), "main")).toMatchObject({ color: colorVar("accent")! })
  // A required prop is missing.
  expect(plain(draw(n("Progress", { fallback: "half" })))).toBe("half")
})

test("a component the client did not declare falls back; declaring one it cannot draw changes nothing", () => {
  const tree = n("Row", {}, [n("Box", { fallback: "[box]" }, [txt("inside")]), n("Gizmo", { items: [], fallback: "[list]" })])
  expect(plain(draw(tree, { components: ["Row", "Text", "Gizmo"] }))).toBe("[box][list]")
})

// Hostile trees

test("a malformed tree draws what it can and never throws", () => {
  const bad = { t: "Row", p: { gap: "wide", align: 7 }, c: [{ t: "Text", p: null }, { t: 5 }, null, 3, txt("ok"), { t: "constructor", p: [] }] } as unknown as ViewNode
  expect(plain(draw(bad))).toBe("ok")
  expect(draw({ t: "Row", p: {}, c: "no" } as unknown as ViewNode).children).toHaveLength(1)
})

test("sizes, gaps and weights are capped, and never less than nothing", () => {
  const row = top(n("Row", { gap: 1e308 }, [txt("a", { width: 1e308, height: 1e308 }), txt("b", { grow: 1e308 }), txt("c", { width: -4, grow: -1 })]))
  expect(row.style?.["column-gap"]).toBe(`${MAX_LENGTH}ch`)
  expect(row.children[0]!.style).toMatchObject({ width: `${MAX_LENGTH}ch`, height: `${MAX_VIEW_ROWS}lh` })
  expect(row.children[1]!.style?.flex).toBe(`${MAX_LENGTH * 1000} 0 auto`)
  expect(row.children[2]!.style?.width).toBe("0ch")
})

test("a view's elements, characters, rows and depth are bounded", () => {
  const many = (count: number, make: () => ViewNode) => n("Column", {}, Array.from({ length: count }, make))
  // The view's own element is over the budget of its nodes.
  expect(size(draw(many(50_000, () => txt("x"))))).toBeLessThanOrEqual(MAX_VIEW_ELEMENTS + 1)
  expect(size(draw(many(3000, () => n("Box", { title: "t", right: "r", footer: "f" }, [n("KeyHint", { keys: [["a", "b"], ["c", "d"]] })]))))).toBeLessThanOrEqual(MAX_VIEW_ELEMENTS + 1)
  expect(size(draw(n("KeyHint", { keys: Array.from({ length: 50_000 }, () => ["k", "l"]) })))).toBeLessThanOrEqual(MAX_VIEW_ELEMENTS + 1)
  expect(plain(draw(many(10, () => txt("x".repeat(200_000))))).length).toBeLessThanOrEqual(MAX_VIEW_CHARS)
  expect(plain(draw(many(4000, () => txt("\n".repeat(5000))))).length).toBeLessThanOrEqual(MAX_VIEW_CHARS)
  expect(plain(draw(txt("x\n".repeat(5000)))).split("\n")).toHaveLength(MAX_VIEW_ROWS)
  let deep = txt("leaf")
  for (let i = 0; i < 5000; i++) deep = n(i % 2 ? "Box" : "Fancy", {}, [deep])
  expect(size(draw(deep))).toBeLessThan(200)
  expect(fallbackText(deep)).toBe("")
})

// Colours

test("a colour is a CSS variable with the built-in colour behind it: palette names and aliases only", () => {
  expect(colorVar("green")).toBe(colorVar("ok"))
  expect(colorVar("warn")).toBe("var(--h7-warn, #f2c14e)")
  expect(colorVar("constructor")).toBeUndefined()
  expect(colorVar("#aabbcc")).toBeUndefined()
})

// The status plugin's segment

const part = (color: string, text: string, more: Record<string, unknown> = {}) => txt(text, { color, ...more })
const status = (...c: ViewNode[]) => n("Row", { gap: 0 }, c)

// As h7-server sent them, with fake-claude playing server/h7-claude's
// `subagents_background` and `goal_met`.
const RUNNING = status(
  part("t2", "haiku 5.5"),
  part("t4", " · "),
  part("t2", "3 context"),
  part("t4", " · "),
  part("t2", "$0.00"),
  part("t4", "   │   "),
  n("Spinner", { color: "agent", preset: "spinner" }),
  part("t1", " "),
  part("agent", "1"),
  part("t2", " running"),
  part("t3", "  ctrl+b"),
)
const GOAL_MET = status(
  part("t2", "haiku 5.5"),
  part("t4", " · "),
  part("meter_on", "─"),
  part("meter_off", "─────"),
  part("t2", " 3%"),
  part("t4", " · "),
  part("t2", "$0.01"),
  part("t4", " · "),
  part("ok", "✓", { anim: "fade_out" }),
  part("t2", " goal met", { anim: "fade_out" }),
)

test("the status plugin's segment, as the server sends it", () => {
  const running = draw(RUNNING, { rows: 1 })
  expect(plain(running)).toBe("haiku 5.5 · 3 context · $0.00   │   ⠋ 1 running  ctrl+b")
  expect(styleOf(running, "⠋")).toMatchObject({ color: colorVar("agent")! })
  const met = draw(GOAL_MET, { rows: 1 })
  expect(plain(met)).toBe("haiku 5.5 · ────── 3% · $0.01 · ✓ goal met")
  expect(styleOf(met, "✓")).toMatchObject({ color: colorVar("ok")! })
  // Every colour it names is one the page has.
  for (const d of [...all(running), ...all(met)]) if (d.text) expect(d.style?.color).toStartWith("var(--h7-")
})

test("the status plugin's limit: a clock in its line (as plugins/status/src/init.luau makes it)", () => {
  const at_ms = new Date(2026, 0, 2, 14, 5).getTime()
  const limited = draw(status(part("t2", "opus 5.5"), part("t4", " · "), part("warn", "limited · resets "), n("Time", { at_ms, format: "clock", color: "warn" })), { rows: 1 })
  expect(plain(limited)).toBe("opus 5.5 · limited · resets 14:05")
  expect(styleOf(limited, "14:05")).toMatchObject({ color: colorVar("warn")! })
  expect(limited.next).toBeUndefined()
})
