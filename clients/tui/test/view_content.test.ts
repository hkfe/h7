// Components wave C, content: Markdown, Code and Diff, drawn with the
// TUI's own renderers.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { markdownLines } from "../src/view/markdown"
import { measure, renderView } from "../src/view/node"
import { type Line, plain } from "../src/view/text"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const draw = (tree: ViewNode, columns: number, more: { rows?: number; color?: "none" } = {}) =>
  renderView(tree, columns, more).lines.map((l) => plain(l).trimEnd())
const styleOf = (lines: Line[], text: string) => lines.flat().find((s) => s.text.includes(text))?.style

// Markdown

test("Markdown: drawn as an answer is, to the view's width", () => {
  const text = "# Title\n\nSome **bold** text that wraps here.\n\n- one\n- two"
  const { lines } = renderView(n("Markdown", { text }), 20)
  expect(lines.map((l) => plain(l).trimEnd())).toEqual(markdownLines(text, 20).map((l) => plain(l).trimEnd()))
  expect(lines.every((l) => plain(l).length === 20)).toBe(true)
  expect(styleOf(lines, "Title")).toEqual({ fg: "heading", bold: true, underline: true })
})

test("Markdown: narrower than the renderer's least, its rows are cut to the width", () => {
  const lines = renderView(n("Markdown", { text: "a wide line of words" }), 5).lines
  expect(lines.every((l) => plain(l).length === 5)).toBe(true)
})

test("Markdown: in the rows given, the rest is cut", () => {
  expect(draw(n("Markdown", { text: "a\n\nb\n\nc" }), 10, { rows: 2 })).toEqual(["a", ""])
})

test("Markdown: wants its widest row, at most a reading width", () => {
  expect(measure(n("Markdown", { text: "# Hi\n\nshort" }))).toBe(5)
  const wide = measure(n("Markdown", { text: "word ".repeat(100) }))
  expect(wide).toBeGreaterThan(70)
  expect(wide).toBeLessThanOrEqual(80)
})

test("Markdown: without colour, headings stay bold", () => {
  const { lines } = renderView(n("Markdown", { text: "# Title" }), 10, { color: "none" })
  expect(styleOf(lines, "Title")).toEqual({ bold: true, underline: true })
})

// Code

test("Code: each line with syntax colours", () => {
  const { lines } = renderView(n("Code", { text: "let a = 1\nfn b()", language: "rust" }), 12)
  expect(lines.map((l) => plain(l))).toEqual(["let a = 1   ", "fn b()      "])
  expect(styleOf(lines, "let")).toEqual({ fg: "code_kw" })
})

test("Code: line numbers from the start line, right-aligned", () => {
  const tree = n("Code", { text: "a\nb\nc", line_numbers: true, start_line: 9 })
  const { lines } = renderView(tree, 10)
  expect(lines.map((l) => plain(l).trimEnd())).toEqual([" 9  a", "10  b", "11  c"])
  expect(styleOf(lines, "10")).toEqual({ fg: "lnum" })
  expect(measure(tree)).toBe(5)
})

test("Code: a line wider than the view ends in …", () => {
  expect(draw(n("Code", { text: "abcdefghij" }), 6)).toEqual(["abcde…"])
  expect(measure(n("Code", { text: "abc\nabcdefghij" }))).toBe(10)
})

test("Code: tabs are spaces and control characters never reach the terminal", () => {
  expect(draw(n("Code", { text: "\tx\u001b[31m" }), 12)).toEqual(["    x[31m"])
})

// Diff

const PATCH = [
  "diff --git a/src/x.ts b/src/x.ts",
  "index 1..2 100644",
  "--- a/src/x.ts",
  "+++ b/src/x.ts",
  "@@ -4,3 +4,3 @@",
  " one",
  "-two",
  "+TWO",
  " three",
].join("\n")

test("Diff: a unified diff as the transcript draws one, numbered from its hunk", () => {
  const { lines } = renderView(n("Diff", { patch: PATCH }), 16)
  expect(lines.map((l) => plain(l).trimEnd())).toEqual(["  4    one", "  5 -  two", "  5 +  TWO", "  6    three"])
  expect(lines[1]!.every((s) => s.style?.bg === "del_bg")).toBe(true)
  expect(lines[2]!.every((s) => s.style?.bg === "add_bg")).toBe(true)
  expect(lines[0]!.some((s) => s.style?.bg)).toBe(false)
  expect(styleOf(lines, "+")).toEqual({ bg: "add_bg", fg: "add_fg" })
})

test("Diff: its path over it", () => {
  const { lines } = renderView(n("Diff", { patch: PATCH, path: "src/x.ts" }), 16)
  expect(plain(lines[0]!).trimEnd()).toBe("src/x.ts")
  expect(styleOf(lines, "src/x.ts")).toEqual({ fg: "t1", bold: true })
})

test("Diff: context past `context` lines from a change is cut, a … row between what is kept; hunks too", () => {
  const patch = ["@@ -1,7 +1,7 @@", " a", " b", " c", "-d", "+D", " e", " f", " g", "@@ -20,2 +20,2 @@", "-x", "+X"].join("\n")
  expect(draw(n("Diff", { patch, context: 1 }), 16)).toEqual([
    "  3    c",
    "  4 -  d",
    "  4 +  D",
    "  5    e",
    "  …",
    " 20 -  x",
    " 20 +  X",
  ])
  // Three lines by default.
  expect(draw(n("Diff", { patch }), 16).slice(0, 4)).toEqual(["  1    a", "  2    b", "  3    c", "  4 -  d"])
})

test("Diff: a multi-file patch draws no file headers, only each file's hunks with a … row between", () => {
  const patch = [PATCH, "diff --git a/y b/y", "index 3..4 100644", "--- a/y", "+++ b/y", "@@ -1,1 +1,1 @@", "-a", "+b"].join("\n")
  expect(draw(n("Diff", { patch }), 16)).toEqual(["  4    one", "  5 -  two", "  5 +  TWO", "  6    three", "  …", "  1 -  a", "  1 +  b"])
})

test("Diff: a jsdiff patch draws no `Index:`, `====` or file header rows", () => {
  const patch = ["Index: a.txt", "===================================================================", "--- a.txt", "+++ a.txt", "@@ -1,2 +1,2 @@", " a", "-b", "+B", ""].join("\n")
  expect(draw(n("Diff", { patch }), 12)).toEqual(["  1    a", "  2 -  b", "  2 +  B"])
})

test("Diff: two files with no `diff ` line, and a format-patch trailer, draw only hunk rows", () => {
  const patch = ["--- a/x", "+++ b/x", "@@ -1 +1 @@", "-a", "+b", "--- a/y", "+++ b/y", "@@ -3,1 +3,1 @@", "-c", "+d", "-- ", "2.43.0", ""].join("\n")
  expect(draw(n("Diff", { patch }), 12)).toEqual(["  1 -  a", "  1 +  b", "  …", "  3 -  c", "  3 +  d"])
})

test("Diff: lines with no hunk header are numbered from 1; `\\ No newline` is not drawn", () => {
  expect(draw(n("Diff", { patch: "-a\n+b\n\\ No newline at end of file" }), 12)).toEqual(["  1 -  a", "  1 +  b"])
})

test("Diff: wants its widest line and the gutter", () => {
  expect(measure(n("Diff", { patch: PATCH }))).toBe(12)
})

test("Diff: without colour the signs still show", () => {
  const { lines } = renderView(n("Diff", { patch: PATCH }), 16, { color: "none" })
  expect(plain(lines[1]!).trimEnd()).toBe("  5 -  two")
  expect(lines.flat().some((s) => s.style?.bg)).toBe(false)
})

test("Diff: in the rows given, the rest is cut", () => {
  expect(draw(n("Diff", { patch: PATCH }), 16, { rows: 2 })).toEqual(["  4    one", "  5 -  two"])
})
