// The generic renderer of plugin views: each layout component drawn as
// text (the snapshots), Text styles by theme token, fallbacks for what
// this client does not draw, and the node a click lands on.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { Animator, FALLBACK_MOTION, ease, resolve } from "../src/view/motion"
import { FALLBACK, hex } from "../src/view/palette"
import { COMPONENTS, MAX_LENGTH, MAX_VIEW_ROWS, fallbackText, measure, nodeAt, renderView, textStyle, viewEvent } from "../src/view/node"
import { type Line, plain, span } from "../src/view/text"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[], k?: string): ViewNode => ({ t, p, ...(c ? { c } : {}), ...(k ? { k } : {}) })
const txt = (text: string, p: Record<string, unknown> = {}) => n("Text", { text, ...p })
const draw = (tree: ViewNode, columns: number, rows?: number) => renderView(tree, columns, rows === undefined ? {} : { rows }).lines.map((l) => plain(l))
/** The style of the span that holds `text`. */
const styleOf = (lines: Line[], text: string) => lines.flat().find((s) => s.text.includes(text))?.style

test("the renderer draws waves A, B and C", () => {
  expect([...COMPONENTS].sort()).toEqual([
    "Badge", "Box", "Code", "Column", "Diff", "Form", "KeyHint", "List", "Markdown", "NumberField", "Progress", "Row", "Select",
    "Spacer", "Spinner", "Stack", "Table", "Tabs", "Text", "TextField", "Time", "Toggle", "Tree",
  ])
})

// Text

test("Text: cut with … by default, every row exactly the width", () => {
  expect(draw(txt("main"), 6)).toEqual(["main  "])
  expect(draw(txt("feature/long-branch"), 8)).toEqual(["feature…"])
})

test("Text: overflow clip and wrap", () => {
  expect(draw(txt("feature/long-branch", { overflow: "clip" }), 8)).toEqual(["feature/"])
  expect(draw(txt("one two three", { overflow: "wrap" }), 7)).toEqual(["one two", "three  "])
})

test("Text: each line of a text is its own row; control characters never reach the terminal", () => {
  expect(draw(txt("a\nb\x1b[2Jc"), 4)).toEqual(["a   ", "b[2…"])
})

test("Text: styles by theme token", () => {
  const { lines } = renderView(txt("hi", { color: "accent", bg: "head_bg", bold: true, italic: true, underline: true }), 4)
  expect(styleOf(lines, "hi")).toEqual({ fg: "accent", bg: "head_bg", bold: true, italic: true, underline: true })
  expect(textStyle({ dim: true })).toEqual({ dim: true })
  expect(textStyle({ anim: "spinner" })).toEqual({ anim: { preset: "spinner" } })
  expect(textStyle({ anim: { kind: "pulse", ms: 800 } })).toEqual({ anim: { kind: "pulse", ms: 800 } })
  expect(textStyle({})).toBeUndefined()
})

test("Text: a colour that is not a token (a #rrggbb, a number) is ignored", () => {
  expect(textStyle({ color: "#ff0000", bg: 3, bold: "yes" })).toBeUndefined()
  expect(textStyle({ color: "Accent Red" })).toBeUndefined()
})

test("Text: a client without colour draws loud tokens bold and quiet ones dim", () => {
  expect(textStyle({ color: "accent" }, "none")).toEqual({ bold: true })
  expect(textStyle({ color: "t3" }, "none")).toEqual({ dim: true })
  expect(textStyle({ color: "ok", bg: "sel_bg" }, "none")).toBeUndefined()
  const { lines } = renderView(txt("x", { color: "err" }), 2, { color: "none" })
  expect(styleOf(lines, "x")).toEqual({ bold: true })
})

test("Text: numbers are drawn, other values are not text", () => {
  expect(draw(txt("", { text: 42 }), 3)).toEqual(["42 "])
  expect(draw(n("Text", { text: { a: 1 } }), 3)).toEqual(["   "])
})

test("Visible false draws nothing and takes no room", () => {
  expect(draw(n("Row", {}, [txt("a"), txt("b", { visible: false }), txt("c")]), 4)).toEqual(["ac  "])
  expect(renderView(txt("a", { visible: false }), 4).lines).toEqual([])
})

// Row

test("Row: children left to right, each its own width, with a gap", () => {
  expect(draw(n("Row", {}, [txt("main"), txt("●3")]), 10)).toEqual(["main●3    "])
  expect(draw(n("Row", { gap: 1 }, [txt("main"), txt("●3")]), 10)).toEqual(["main ●3   "])
})

test("Row: a Spacer pushes what follows to the right", () => {
  expect(draw(n("Row", {}, [txt("left"), n("Spacer"), txt("right")]), 14)).toEqual(["left     right"])
})

test("Row: growers share the spare room by weight; a fixed width is cut or padded", () => {
  const row = n("Row", {}, [txt("a", { grow: 1, bg: "sel_bg" }), txt("b", { grow: 2 }), txt("abcdef", { width: 3 })])
  expect(draw(row, 12)).toEqual(["a   b    ab…"])
  expect(draw(n("Row", {}, [txt("x", { width: "fill" }), txt("y")]), 5)).toEqual(["x   y"])
})

test("Row: short of room the last children shrink first", () => {
  expect(draw(n("Row", {}, [txt("first"), txt("second")]), 8)).toEqual(["firstse…"])
})

test("Row: children of different heights line up by align", () => {
  const tall = n("Column", {}, [txt("1"), txt("2"), txt("3")])
  expect(draw(n("Row", {}, [tall, txt("top")]), 4)).toEqual(["1top", "2   ", "3   "])
  expect(draw(n("Row", { align: "center" }, [tall, txt("mid")]), 4)).toEqual(["1   ", "2mid", "3   "])
  expect(draw(n("Row", { align: "end" }, [tall, txt("end")]), 4)).toEqual(["1   ", "2   ", "3end"])
})

// Column

test("Column: children top to bottom, with a gap of rows", () => {
  expect(draw(n("Column", {}, [txt("one"), txt("two")]), 5)).toEqual(["one  ", "two  "])
  expect(draw(n("Column", { gap: 1 }, [txt("one"), txt("two")]), 5)).toEqual(["one  ", "     ", "two  "])
})

test("Column: align places narrower children", () => {
  expect(draw(n("Column", { align: "center" }, [txt("ab"), txt("abcd")]), 6)).toEqual(["  ab  ", " abcd "])
  expect(draw(n("Column", { align: "end" }, [txt("ab")]), 6)).toEqual(["    ab"])
})

test("Column: with rows to fill, growers take the spare rows and too many rows are cut", () => {
  const col = n("Column", {}, [txt("head"), n("Spacer"), txt("foot")])
  expect(draw(col, 4, 4)).toEqual(["head", "    ", "    ", "foot"])
  expect(draw(n("Column", {}, [txt("1"), txt("2"), txt("3")]), 1, 2)).toEqual(["1", "2"])
  expect(draw(n("Column", {}, [txt("a", { height: 2 }), txt("b")]), 1)).toEqual(["a", " ", "b"])
})

// Stack

test("Stack: children are layers, later ones on top; what a layer leaves undrawn shows the one below", () => {
  const stack = n("Stack", {}, [txt("··········"), n("Row", {}, [n("Spacer", { width: 3 }), txt("top")])])
  expect(draw(stack, 10)).toEqual(["···top····"])
  expect(draw(n("Stack", { align: "end" }, [txt("··········"), txt("ab", { width: "fit" })]), 10)).toEqual(["········ab"])
})

test("Stack: as tall as its tallest layer", () => {
  expect(draw(n("Stack", {}, [n("Column", {}, [txt("a"), txt("b")]), txt("X")]), 2)).toEqual(["X ", "b "])
})

// Box

test("Box: a round border with title, right and footer, and one column of padding", () => {
  const box = n("Box", { title: "git", right: "3", footer: "enter open" }, [txt("main ●3")])
  expect(draw(box, 24)).toEqual([
    "╭─ git " + "─".repeat(12) + " 3 ─╮",
    "│ main ●3" + " ".repeat(13) + " │",
    "╰" + "─".repeat(9) + " enter open ─╯",
  ])
})

test("Box: single and no border, padding, and a narrow box cuts its title and drops the rest", () => {
  expect(draw(n("Box", { border: "single", padding: 0 }, [txt("ab")]), 4)).toEqual(["┌──┐", "│ab│", "└──┘"])
  expect(draw(n("Box", { border: "none" }, [txt("ab")]), 4)).toEqual(["ab  "])
  expect(draw(n("Box", { border: "none", padding: 1 }, [txt("ab")]), 4)).toEqual([" ab "])
  expect(draw(n("Box", { title: "a long title", right: "9" }, [txt("x")]), 12)).toEqual(["╭─ a lon… ─╮", "│ x        │", "╰──────────╯"])
})

test("Box: border colour by token (dim by default), and a background under everything in it", () => {
  const plainBox = renderView(n("Box", {}, [txt("x")]), 5).lines
  expect(styleOf(plainBox, "╭")).toEqual({ fg: "t3" })
  const { lines } = renderView(n("Box", { border_color: "accent", bg: "head_bg" }, [txt("x", { color: "ok" })]), 5)
  expect(styleOf(lines, "╭")).toEqual({ fg: "accent", bg: "head_bg" })
  expect(styleOf(lines, "x")).toEqual({ fg: "ok", bg: "head_bg" })
})

test("Box: with rows to fill, its children get the rows inside the border", () => {
  expect(draw(n("Box", { padding: 0 }, [txt("a"), n("Spacer"), txt("z")]), 3, 5)).toEqual(["╭─╮", "│a│", "│ │", "│z│", "╰─╯"])
})

// Measuring

test("measure: the width a tree wants", () => {
  expect(measure(txt("main"))).toBe(4)
  expect(measure(n("Row", { gap: 1 }, [txt("main"), txt("●3")]))).toBe(7)
  expect(measure(n("Column", {}, [txt("ab"), txt("abcd")]))).toBe(4)
  expect(measure(n("Box", {}, [txt("ab")]))).toBe(6)
  expect(measure(n("Box", { title: "longer title" }, [txt("ab")]))).toBe(18)
  expect(measure(txt("abc", { width: 10 }))).toBe(10)
  expect(measure(n("Spacer"))).toBe(0)
})

test("measure: in one row a Box has no border or title, only its padding", () => {
  expect(measure(n("Box", {}, [txt("main")]), { rows: 1 })).toBe(6)
  expect(measure(n("Box", { title: "branch" }, [txt("main")]), { rows: 1 })).toBe(6)
  expect(measure(n("Box", { height: 1 }, [txt("main")]))).toBe(6)
  expect(measure(n("Box", {}, [txt("main")]), { rows: 2 })).toBe(8)
  // A Row claims that width, so the gap after the Box is one cell.
  expect(draw(n("Row", { gap: 1 }, [n("Box", {}, [txt("main")]), txt("x")]), 20, 1)[0]).toBe(" main  x" + " ".repeat(12))
})

test("measure and Row: a huge width or gap is capped, so a Row still draws", () => {
  const huge = n("Row", {}, [txt("left", { width: 1e308 }), txt("right", { width: 1e308 })])
  expect(measure(huge)).toBe(2 * MAX_LENGTH)
  expect(draw(huge, 20)[0]).toBe("left" + " ".repeat(16))
  expect(measure(n("Row", { gap: 1e308 }, [txt("a"), txt("b")]))).toBe(MAX_LENGTH + 2)
})

test("measure: a Box is wide enough for its notes, so they draw at that width", () => {
  const box = n("Box", { title: "git", right: "3 ahead", footer: "main" }, [txt("ok")])
  expect(measure(box)).toBe(19)
  const at = draw(box, measure(box))
  expect(at[0]).toContain("3 ahead")
  expect(at[2]).toContain("main")
  expect(draw(box, measure(box) - 1)[0]).not.toContain("3 ahead")
  expect(measure(n("Box", { right: "3 ahead" }, [txt("ok")]))).toBe(13)
  expect(draw(n("Box", { right: "3 ahead" }, [txt("ok")]), 13)[0]).toContain("3 ahead")
  expect(measure(n("Box", { footer: "a long footer" }, [txt("ok")]))).toBe(19)
  // Without a border there is nowhere to draw a title or notes.
  expect(measure(n("Box", { border: "none", title: "a long title here", right: "note", footer: "foot" }, [txt("ok")]))).toBe(2)
  expect(draw(n("Box", { footer: "a long footer" }, [txt("ok")]), 19)[2]).toContain("a long footer")
})

// Fallbacks

test("a component this client does not draw shows its Fallback text", () => {
  expect(draw(n("Sparkline", { fallback: "▁▃▅▇" }), 6)).toEqual(["▁▃▅▇  "])
})

test("without a Fallback: its own text, or its children's text", () => {
  expect(fallbackText(n("Badge", { text: "3" }))).toBe("3")
  expect(fallbackText(n("Fancy", {}, [txt("main"), n("Row", {}, [txt("●3"), txt("")])]))).toBe("main ●3")
  expect(draw(n("Fancy", { color: "accent" }, [txt("main")]), 5)).toEqual(["main "])
  expect(fallbackText(n("Fancy"))).toBe("")
})

test("a component the client did not declare falls back, even one this renderer knows", () => {
  const tree = n("Row", {}, [n("Box", { fallback: "[box]" }, [txt("inside")])])
  expect(renderView(tree, 8, { components: ["Row", "Text"] }).lines.map((l) => plain(l))).toEqual(["[box]   "])
})

test("Text: a plugin anim is kept field by field; a colour that is not a token or a wrong type is dropped, a bad kind drops it all", () => {
  expect(textStyle({ anim: { kind: "boom", ms: 200 } })?.anim).toBeUndefined()
  expect(textStyle({ anim: { kind: "pulse", to: "#ff0000", from: "gold" } })?.anim).toEqual({ kind: "pulse", from: "gold" })
  expect(textStyle({ anim: { ms: Number.NaN, loop: "yes", frames: ["a", 1], strength: 0.5 } })?.anim).toEqual({ strength: 0.5 })
  expect(textStyle({ anim: { frames: ["a\x1b[2J", "b"] } })?.anim).toEqual({ frames: ["a[2J", "b"] })
  expect(textStyle({ anim: { kind: "boom" } })).toBeUndefined()
  expect(textStyle({ anim: "pulse" })?.anim).toEqual({ preset: "pulse" })
  expect(textStyle({ anim: "__proto__" })).toBeUndefined()
})

test("rows is exact: a bordered Box under two rows drops its border; a hidden root still fills its rows", () => {
  const box = n("Box", {}, [txt("x")])
  expect(draw(box, 6, 1)).toEqual([" x    "])
  expect(draw(box, 6, 0)).toEqual([])
  expect(draw(txt("x", { visible: false }), 3, 2)).toEqual(["   ", "   "])
  expect(draw(n("Column", {}, [txt("a"), txt("b"), txt("c")]), 2, 2)).toEqual(["a ", "b "])
})

test("deep nesting renders in time: each node is drawn once per size", () => {
  let tree = txt("leaf")
  for (let i = 0; i < 40; i++) tree = n(i % 2 ? "Box" : "Column", { height: 40 }, [tree])
  const start = performance.now()
  const lines = draw(tree, 120, 40)
  expect(performance.now() - start).toBeLessThan(500)
  expect(lines.length).toBe(40)
})

test("heights and gaps are capped: at the rows given, or MAX_VIEW_ROWS without them", () => {
  const start = performance.now()
  expect(draw(n("Column", {}, [txt("a", { height: 1e6 })]), 3, 1)).toEqual(["a  "])
  expect(draw(n("Row", {}, [txt("a", { height: 1e6 })]), 3, 1)).toEqual(["a  "])
  expect(draw(n("Stack", {}, [n("Spacer", { height: 1e6 }), txt("b")]), 3, 2)).toEqual(["b  ", "   "])
  // The first child keeps its row; the gap after it takes the rest, so b gets none.
  expect(draw(n("Column", { gap: 1e6 }, [txt("a"), txt("b")]), 3, 2)).toEqual(["a  ", "   "])
  expect(draw(n("Column", { gap: 1e6 }, []), 3).length).toBe(0)
  expect(draw(n("Column", { gap: 1e6 }, [txt("a"), txt("b")]), 3).length).toBe(MAX_VIEW_ROWS)
  expect(draw(n("Stack", {}, [txt("a", { height: 1e6 })]), 3).length).toBe(MAX_VIEW_ROWS)
  expect(draw(n("Row", {}, [n("Spacer", { height: 1e6 })]), 3).length).toBe(MAX_VIEW_ROWS)
  expect(draw(n("Column", {}, [txt("a", { height: 1e6 }), txt("b", { height: 1e6 })]), 3).length).toBe(MAX_VIEW_ROWS)
  expect(performance.now() - start).toBeLessThan(500)
})

test("the row cap is one budget for the whole view: many tall children draw in time", () => {
  const tall = "x\n".repeat(2000)
  const kids = (make: () => ViewNode) => Array.from({ length: 400 }, make)
  // The trees (160k nodes in the last) are built before the clock starts:
  // the budget is the renderer's, not the allocator's.
  const trees = [
    n("Column", {}, kids(() => txt(tall))),
    n("Column", {}, kids(() => n("Spacer", { height: 1e6 }))),
    n("Column", {}, kids(() => n("Column", {}, [txt(tall)]))),
    n("Stack", {}, kids(() => n("Spacer", { height: 1e6 }))),
    n("Row", {}, kids(() => n("Spacer", { height: 1e6 }))),
    // Wider than the Row: most get no columns, and still cost their rows.
    n("Row", {}, kids(() => txt(tall, { width: 80 }))),
    n("Stack", {}, kids(() => n("Column", {}, kids(() => txt(tall))))),
  ]
  // A budget met once in three tries: a loaded machine (the suite runs a
  // worker per core) slows one try, while drawing rows past the cap is
  // many times over the budget on every try.
  let best = Infinity
  for (let i = 0; i < 3 && best >= 1000; i++) {
    const start = performance.now()
    for (const tree of trees) expect(draw(tree, 80).length).toBe(MAX_VIEW_ROWS)
    best = Math.min(best, performance.now() - start)
  }
  expect(best).toBeLessThan(1000)
})

test("a Box's borders come out of the row budget: it never draws more than MAX_VIEW_ROWS", () => {
  expect(draw(n("Box", {}, [txt("a", { height: 5000 })]), 6).length).toBe(MAX_VIEW_ROWS)
  expect(draw(n("Box", {}, [txt("x\n".repeat(5000))]), 6).length).toBe(MAX_VIEW_ROWS)
  const lines = draw(n("Box", {}, Array.from({ length: 300 }, () => n("Spacer", { height: 1e6 }))), 6)
  expect(lines.length).toBe(MAX_VIEW_ROWS)
  expect(lines.at(-1)).toBe("╰────╯")
})

test("in a one-row view, a Box in a Row or Stack keeps its content, not its top border", () => {
  expect(draw(n("Row", {}, [txt("main "), n("Box", { width: "fit" }, [txt("3")])]), 12, 1)).toEqual(["main  3     "])
  expect(draw(n("Stack", {}, [n("Box", {}, [txt("3")])]), 12, 1)).toEqual([" 3          "])
  // Each layer is two million lines: cutting them all would take many seconds
  // on any machine; reading only the one row drawn takes a few milliseconds.
  const huge = "x\n".repeat(2_000_000)
  const start = performance.now()
  expect(draw(n("Stack", {}, Array.from({ length: 400 }, () => txt(huge))), 80, 1)).toEqual(["x".padEnd(80)])
  expect(performance.now() - start).toBeLessThan(2000)
})

test("with no rows given, the root's own Height sets its rows", () => {
  expect(draw(n("Column", { height: 3 }, [txt("a")]), 2)).toEqual(["a ", "  ", "  "])
  expect(draw(n("Spacer", { height: 2 }), 2)).toEqual(["  ", "  "])
  expect(draw(txt("a\nb\nc", { height: 1 }), 2)).toEqual(["a "])
  expect(draw(n("Row", { height: 2 }, [txt("a\nb\nc")]), 2)).toEqual(["a ", "b "])
  expect(draw(n("Spacer", { height: 1e9 }), 1).length).toBe(MAX_VIEW_ROWS)
  // With rows given, the view has exactly those rows; the root keeps its Height.
  expect(draw(n("Spacer", { height: 2 }), 1, 4).length).toBe(4)
  const box = n("Box", { height: 3 }, [])
  expect(draw(box, 8, 6)).toEqual(draw(n("Column", {}, [box]), 8, 6))
  expect(draw(box, 8, 6)).toEqual(["╭──────╮", "│      │", "╰──────╯", "        ", "        ", "        "])
  expect(draw(n("Box", { height: 3, width: 5 }, []), 8, 6)).toEqual(["╭───╮   ", "│   │   ", "╰───╯   ", "        ", "        ", "        "])
  // A Height taller than the rows given is cut to them.
  expect(draw(txt("a\nb\nc", { height: 3 }), 1, 2)).toEqual(["a", "b"])
})

test("the root's own Width sets its columns, at the left of the view", () => {
  expect(draw(n("Box", { width: 12, title: "t" }, [txt("hi")]), 30)).toEqual(draw(n("Column", {}, [n("Box", { width: 12, title: "t" }, [txt("hi")])]), 30))
  expect(draw(n("Box", { width: 12 }, [txt("hi")]), 30)[0]).toBe("╭" + "─".repeat(10) + "╮" + " ".repeat(18))
  expect(draw(txt("hello world", { width: 5 }), 20)).toEqual(["hell…".padEnd(20)])
  expect(draw(txt("hi", { width: "fit" }), 6)).toEqual(["hi    "])
  // A Width wider than the view is cut to it.
  expect(draw(txt("hello world", { width: 50 }), 8)).toEqual(["hello w…"])
  // A click right of the root lands on nothing.
  const view = renderView(txt("hello world", { width: 5 }), 20)
  expect(nodeAt(view, 2, 0)).toEqual([])
  expect(nodeAt(view, 10, 0)).toBeUndefined()
})

test("a Column with rows given keeps no gap before a child that gets no rows", () => {
  expect(draw(n("Column", { gap: 1 }, [txt("a"), txt("b"), txt("c")]), 1, 3)).toEqual(["a", " ", "b"])
  expect(draw(n("Column", { gap: 1 }, [txt("a"), txt("b"), txt("c")]), 1, 5)).toEqual(["a", " ", "b", " ", "c"])
  expect(draw(n("Column", { gap: 1 }, [txt("a"), txt("b")]), 1, 2)).toEqual(["a", " "])
})

test("in a Row or Stack with no rows given, a fill child takes the rows the others take", () => {
  const five = "1\n2\n3\n4\n5"
  expect(draw(n("Row", {}, [txt("a\nb\nc"), txt(five, { height: "fill", width: 1 }), txt("x")]), 3)).toEqual(["a1x", "b2 ", "c3 "])
  expect(draw(n("Stack", {}, [txt("a\nb"), txt(five, { height: "fill", width: 1 })]), 1)).toEqual(["1", "2"])
  // A fill child alone is as high as it needs.
  expect(draw(n("Row", {}, [txt(five, { height: "fill" })]), 1).length).toBe(5)
})

test("a fill child gets only the rows the others leave: the siblings after it still show", () => {
  const items = Array.from({ length: 50 }, (_, i) => `item${i}`).join("\n")
  expect(draw(n("Column", {}, [txt(items, { height: "fill" }), txt("FOOTER")]), 8, 5)).toEqual(["item0   ", "item1   ", "item2   ", "item3   ", "FOOTER  "])
  expect(draw(n("Box", {}, [txt(items, { height: "fill" }), txt("FOOTER")]), 10, 5)).toEqual([
    "╭────────╮",
    "│ item0  │",
    "│ item1  │",
    "│ FOOTER │",
    "╰────────╯",
  ])
})

test("the cell budget charges each cell once, not again at every level it is nested in", () => {
  const body = Array.from({ length: 900 }, () => "x").join("\n")
  const nested = draw(n("Column", {}, [n("Box", {}, [n("Column", {}, [txt(body)])]), txt("TAIL")]), 200)
  expect(nested.length).toBe(903)
  expect(nested.at(-1)!.trimEnd()).toBe("TAIL")
})

test("the cell budget bounds a view with no rows, even with a background on every cell", () => {
  const layers = (make: () => ViewNode) => n("Stack", {}, Array.from({ length: 400 }, make))
  for (const tree of [layers(() => txt("x", { bg: "head_bg", height: 1e6 })), layers(() => n("Box", { bg: "head_bg" }, [txt("x\n".repeat(2000))]))]) {
    Bun.gc(true)
    const heap = process.memoryUsage().heapUsed
    const view = renderView(tree, 200)
    expect(process.memoryUsage().heapUsed - heap).toBeLessThan(150e6)
    expect(view.lines.length).toBe(MAX_VIEW_ROWS)
  }
})

test("a huge grow is capped: the view is drawn, never thrown", () => {
  for (const tree of [
    n("Row", {}, [txt("a", { grow: 1e308 }), txt("b")]),
    n("Row", {}, [txt("a", { grow: 1e308 }), txt("b", { grow: 1e308 })]),
    n("Column", {}, [txt("a", { grow: 1e308 }), txt("b", { grow: 1e308 })]),
  ]) {
    const { lines } = renderView(tree, 20, { rows: 4 })
    for (const line of lines) expect(Bun.stringWidth(plain(line))).toBe(20)
  }
  // Equal huge weights still share the room evenly.
  expect(plain(renderView(n("Row", {}, [txt("a", { grow: 1e308 }), txt("b", { grow: 1e308 })]), 20).lines[0]!)).toBe(`a${" ".repeat(9)}b${" ".repeat(9)}`)
})

test("a malformed tree draws what it can and never throws", () => {
  const bad = { t: "Row", p: { gap: "wide", align: 7 }, c: [{ t: "Text", p: null }, { t: 5 }, txt("ok")] } as unknown as ViewNode
  expect(draw(bad, 4)).toEqual(["ok  "])
  expect(draw(n("Row", {}, [txt("a")]), 0)).toEqual([""])
})

// Events back

test("nodeAt: the deepest node under a cell, by child index as the server counts them", () => {
  const tree = n("Box", { padding: 0 }, [n("Row", {}, [txt("hidden", { visible: false }), txt("ab"), txt("cd")])])
  const view = renderView(tree, 8)
  expect(nodeAt(view, 1, 1)).toEqual([0, 1])
  expect(nodeAt(view, 3, 1)).toEqual([0, 2])
  expect(nodeAt(view, 5, 1)).toEqual([0])
  expect(nodeAt(view, 0, 0)).toEqual([])
  expect(nodeAt(view, 8, 0)).toBeUndefined()
  expect(nodeAt(view, 0, 3)).toBeUndefined()
})

test("nodeAt: a Box's bg on a child's empty cells still names the child", () => {
  const column = n("Column", {}, [txt("one"), txt("two")])
  expect(nodeAt(renderView(n("Box", {}, [column]), 12), 8, 1)).toEqual([0, 0])
  expect(nodeAt(renderView(n("Box", { bg: "user_bg" }, [column]), 12), 8, 1)).toEqual([0, 0])
  const row = n("Box", { bg: "user_bg", border: "none" }, [n("Row", {}, [txt("a", { width: 4 }), txt("b")])])
  const view = renderView(row, 12)
  expect(nodeAt(view, 0, 0)).toEqual([0, 0])
  expect(nodeAt(view, 2, 0)).toEqual([0, 0])
})

test("nodeAt: in a Stack the top layer wins", () => {
  const view = renderView(n("Stack", {}, [txt("under"), txt("top", { width: "fit" })]), 5)
  expect(nodeAt(view, 1, 0)).toEqual([1])
  expect(nodeAt(view, 4, 0)).toEqual([0])
})

test("nodeAt: a top layer wins over a deeper node in a lower one", () => {
  const view = renderView(n("Stack", {}, [n("Column", {}, [txt("under")]), txt("top", { width: "fit" })]), 5)
  expect(plain(view.lines[0]!)).toBe("toper")
  expect(nodeAt(view, 1, 0)).toEqual([1])
  expect(nodeAt(view, 4, 0)).toEqual([0, 0])
})

test("nodeAt: a cell a top layer left undrawn belongs to the layer that drew it", () => {
  const view = renderView(n("Stack", {}, [txt("click me"), txt("!")]), 10)
  expect(plain(view.lines[0]!)).toBe("!lick me  ")
  expect(nodeAt(view, 0, 0)).toEqual([1])
  expect(nodeAt(view, 3, 0)).toEqual([0])
  // Drawn by neither: the top layer, as before.
  expect(nodeAt(view, 9, 0)).toEqual([1])
})

test("an anim named after an Object.prototype key is dropped, and motion never looks one up", () => {
  expect(textStyle({ anim: { ease: "constructor", preset: "constructor", kind: "spin" } })).toEqual({ anim: { kind: "spin" } })
  expect(textStyle({ anim: "constructor" })).toBeUndefined()
  expect(textStyle({ color: "constructor" })).toBeUndefined()
  // Even when one gets past the gate: the defaults, never a throw.
  const r = resolve(FALLBACK_MOTION, { preset: "constructor", ease: "constructor", kind: "constructor" as never })
  expect(r.kind).toBe("constructor" as never)
  expect(r.ms).toBeGreaterThan(0)
  expect(ease(FALLBACK_MOTION, "constructor", 0.5)).toBeCloseTo(ease(FALLBACK_MOTION, "standard", 0.5), 5)
  expect(ease(FALLBACK_MOTION, "toString", 0.5)).toBeCloseTo(ease(FALLBACK_MOTION, "standard", 0.5), 5)
  expect(hex("constructor")).toBeUndefined()
  expect(hex("toString")).toBeUndefined()
})

test("viewEvent: the view.event request for a node, at the rev it was drawn from", () => {
  expect(viewEvent("git/branch#w3", 7, [0, 2], "activate")).toEqual({ type: "view.event", view: "git/branch#w3", node: [0, 2], event: "activate", rev: 7 })
  expect(viewEvent("x/y#w1", 2, [], "change", "abc")).toEqual({ type: "view.event", view: "x/y#w1", node: [], event: "change", value: "abc", rev: 2 })
})

test("every row of a view is exactly its width, with wide characters", () => {
  const tree = n("Box", { title: "日本" }, [n("Row", {}, [txt("語"), n("Spacer"), txt("🙂x")])])
  for (const w of [3, 4, 7, 12]) for (const line of renderView(tree, w).lines) expect(Bun.stringWidth(plain(line))).toBe(w)
})

test("a view a span at a time: one style per run", () => {
  const { lines } = renderView(n("Row", {}, [txt("a", { color: "ok" }), txt("b", { color: "ok" }), txt("c")]), 3)
  expect(lines[0]).toEqual([span("ab", { fg: "ok" }), span("c")])
})

test("animated, a view keeps its width: each spinner its own span, each frame its Text's width", () => {
  const spin = { anim: { kind: "spin", frames: ["X", "Y"] } }
  const tree = n("Row", {}, [txt("a", spin), txt("b", spin), txt("cd"), txt("e", { width: 1, anim: { kind: "spin", frames: ["W".repeat(20)] } }), txt("fg", spin)])
  const { lines } = renderView(tree, 10)
  // Two spinners side by side, same style: two spans, not one.
  expect(lines[0]!.slice(0, 2).map((s) => s.text)).toEqual(["a", "b"])
  const animator = new Animator()
  for (const now of [0, 100, 200]) {
    animator.begin(now)
    const shown = animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)
    for (const line of shown) expect(plain(line).length).toBe(10)
    expect(plain(shown[0]!).slice(0, 2)).toMatch(/^(XX|YY)$/)
    // A frame too wide is cut to its cell; one too narrow is padded.
    expect(plain(shown[0]!).slice(4, 5)).toBe("W")
    expect(plain(shown[0]!).slice(5, 7)).toMatch(/^(X|Y) $/)
  }
})

test("animated, a view keeps its width: a counted tween keeps its Text's width", () => {
  const tween = (from: number) => ({ anim: { kind: "tween", ms: 200, from_value: from } })
  for (const tree of [
    n("Row", {}, [txt("42 files", tween(0)), txt("|next")]),
    n("Row", {}, [txt("5", { width: 1, ...tween(1e15) }), txt("|next")]),
  ]) {
    const { lines } = renderView(tree, 20, { rows: 1 })
    const animator = new Animator()
    for (const now of [0, 100, 300]) {
      animator.begin(now)
      const shown = animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)
      for (const line of shown) expect(plain(line).length).toBe(20)
    }
  }
  // Numbers stay right-aligned while they count up.
  const { lines } = renderView(n("Row", {}, [txt("42 files", tween(0))]), 20, { rows: 1 })
  const animator = new Animator()
  animator.begin(0)
  expect(plain(animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)[0]!)).toStartWith(" 0 files")
})

test("animated, a counted tween ends on the plugin's text; leading zeros stay while it counts", () => {
  const tween = (from: number) => ({ anim: { kind: "tween", ms: 200, from_value: from } })
  const at = (text: string, from: number, now: number) => {
    const { lines } = renderView(txt(text, tween(from)), 20, { rows: 1 })
    const animator = new Animator()
    animator.begin(0)
    animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)
    animator.begin(now)
    return plain(animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)[0]!).trimEnd()
  }
  for (const text of ["09:05", "007 left", "12345678901234567890", "-3.50 C"]) expect(at(text, 0, 5000)).toBe(text)
  expect(at("09:05", 0, 0)).toBe("00:05")
  expect(at("007 left", 1, 0)).toBe("001 left")
  expect(at("-07", 0, 0)).toBe(" 00")
  // A count wider than its number is held at what fits; the rest of the text is never cut.
  expect(at("5 left", -20, 0)).toBe("0 left")
  expect(at("5 left", -20, 160)).toBe("4 left")
  expect(at("00:05", -5, 0)).toBe("00:05")
  expect(at("5", 1e15, 0)).toBe("9")
  expect(at("2.5 s", 100, 0)).toBe("9.9 s")
  // A count too big for toFixed is held at what fits; a number too big to count stays as it is.
  expect(at("123456 files", 1e25, 0)).toBe("999999 files")
  for (const big of [`${"9".repeat(30)} x`, `${"9".repeat(400)} x`]) {
    const { lines } = renderView(txt(big, tween(0)), 500, { rows: 1 })
    const animator = new Animator()
    for (const now of [0, 100]) {
      animator.begin(now)
      expect(plain(animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)[0]!).trimEnd()).toBe(big)
    }
  }
  // More decimals than a count can show: the number stays as it is, and the frame still draws.
  const long = `0.${"1".repeat(120)} s`
  const { lines } = renderView(txt(long, tween(5)), 200, { rows: 1 })
  const animator = new Animator()
  for (const now of [0, 100]) {
    animator.begin(now)
    expect(plain(animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)[0]!).trimEnd()).toBe(long)
  }
})

test("animated, a Text with an unknown preset or kind is drawn still", () => {
  for (const anim of ["sparkle_text", "no_such", { preset: "no_such" }, { kind: "wobble", ms: 200 }, { kind: "wobble" }]) {
    const { lines } = renderView(txt("build ok", { anim }), 20, { rows: 1 })
    const animator = new Animator()
    for (const now of [0, 100, 300]) {
      animator.begin(now)
      expect(plain(animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)[0]!).trimEnd()).toBe("build ok")
    }
  }
})

test("animated, without colour a Text only spins or counts, and gets no colour", () => {
  const tree = n("Row", {}, [
    txt("build", { color: "accent", anim: { kind: "pulse" } }),
    txt(" ok", { anim: { kind: "fade" } }),
    txt(" 42", { anim: { kind: "tween", ms: 200, from_value: 0, to: "gold" } }),
    txt(" sweep", { anim: { kind: "sweep" } }),
    txt(" x", { anim: { kind: "spin", frames: ["Y"] } }),
  ])
  const { lines } = renderView(tree, 40, { color: "none", rows: 1 })
  expect(styleOf(lines, "build")).toMatchObject({ bold: true })
  const animator = new Animator()
  for (const now of [0, 100, 300]) {
    animator.begin(now)
    const shown = animator.lines(lines, "view", { ...FALLBACK_MOTION, reduced: false }, FALLBACK)
    for (const s of shown[0]!) {
      expect(s.style?.fg).toBeUndefined()
      expect(s.style?.bg).toBeUndefined()
    }
    if (now === 0) expect(plain(shown[0]!)).toStartWith("build ok  0 sweepY ")
  }
})
