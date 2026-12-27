// Markdown, Code and Diff in a plugin's view: what the page is given to
// draw, and how a unified diff is read.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { bodyOf, type Content, contentOf, MAX_LINES } from "../src/view/content"
import { draw, MAX_VIEW_CHARS } from "../src/view/node"

const n = (t: string, p: Record<string, unknown> = {}, c?: ViewNode[]): ViewNode => ({ t, p, ...(c ? { c } : {}) })
const of = (tree: ViewNode): Content | undefined => draw(tree).children[0]!.content
/** A diff's rows as text: number, sign, line. */
const diff = (patch: string, more: Record<string, unknown> = {}) => bodyOf(contentOf("Diff", { patch, ...more }) as never).rows.map((r) => (r.note ? r.text : `${r.n} ${r.sign}${r.text}`))

test("each names what it shows, and nothing of it is an element or a link", () => {
  expect(of(n("Markdown", { text: "# Hi [x](https://example.com)" }))).toEqual({ kind: "markdown", text: "# Hi [x](https://example.com)" })
  expect(of(n("Code", { text: "let a", language: "Rust", line_numbers: true, start_line: 9 }))).toEqual({ kind: "code", text: "let a", language: "rust", start: 9 })
  expect(of(n("Code", { text: "let a", start_line: 9 }))).toEqual({ kind: "code", text: "let a" })
  expect(of(n("Diff", { patch: "+a", path: "src/x\n.ts", context: 1 }))).toEqual({ kind: "diff", patch: "+a", path: "src/x.ts", context: 1 })
  expect(of(n("Text", { text: "x" }))).toBeUndefined()
  expect(draw(n("Column", {}, [n("Code", { text: "x" })])).children[0]!.children[0]).toMatchObject({ class: "view-code", path: [0], children: [] })
})

test("what did not change is the same object, so nothing is drawn again", () => {
  const tree = n("Row", {}, [n("Diff", { patch: "+a" }), n("Time", { at_ms: 1 })])
  const at = () => draw(tree).children[0]!.children[0]!.content as Extract<Content, { kind: "diff" }>
  expect(at()).toBe(at())
  expect(bodyOf(at())).toBe(bodyOf(at()))
})

test("props of a wrong type show nothing, and a text past the view's most is cut", () => {
  expect(of(n("Markdown", { text: 3 }))).toEqual({ kind: "markdown", text: "" })
  expect(of(n("Code", { text: "x", line_numbers: true, start_line: "two" }))).toMatchObject({ start: 1 })
  const long = n("Column", {}, [n("Code", { text: "x".repeat(MAX_VIEW_CHARS) }), n("Markdown", { text: "after" })])
  expect(draw(long).children[0]!.children.map((d) => (d.content as { text: string }).text.length)).toEqual([MAX_VIEW_CHARS, 0])
})

test("Code: its lines, numbered from the first when they are", () => {
  const rows = (p: Record<string, unknown>) => bodyOf(contentOf("Code", p) as never)
  expect(rows({ text: "a\r\n\tb\x1b[31m", line_numbers: true, start_line: 9 })).toEqual({ kind: "lines", rows: [{ n: 9, text: "a" }, { n: 10, text: "    b[31m" }], hidden: 0, hiddenAt: "end" })
  expect(rows({ text: "a" }).rows).toEqual([{ text: "a" }])
  const long = rows({ text: "x\n".repeat(MAX_LINES + 4) })
  expect([long.rows.length, long.hidden]).toEqual([MAX_LINES, 5])
})

const PATCH = ["diff --git a/src/x.ts b/src/x.ts", "index 1..2 100644", "--- a/src/x.ts", "+++ b/src/x.ts", "@@ -4,3 +4,3 @@", " one", "-two", "+TWO", " three"].join("\n")

test("Diff: numbered from its hunk, without the headers of its files", () => {
  expect(diff(PATCH)).toEqual(["4  one", "5 -two", "5 +TWO", "6  three"])
  const two = [PATCH, "diff --git a/y b/y", "index 3..4 100644", "--- a/y", "+++ b/y", "@@ -1,1 +1,1 @@", "-a", "+b"].join("\n")
  expect(diff(two)).toEqual(["4  one", "5 -two", "5 +TWO", "6  three", "…", "1 -a", "1 +b"])
})

test("Diff: context past its lines from a change is left out, with a … where parts are apart", () => {
  const patch = ["@@ -1,7 +1,7 @@", " a", " b", " c", "-d", "+D", " e", " f", " g", "@@ -20,2 +20,2 @@", "-x", "+X"].join("\n")
  expect(diff(patch, { context: 1 })).toEqual(["3  c", "4 -d", "4 +D", "5  e", "…", "20 -x", "20 +X"])
  expect(diff(patch, { context: 0 })).toEqual(["4 -d", "4 +D", "…", "20 -x", "20 +X"])
  // Three by default.
  expect(diff(patch).slice(0, 4)).toEqual(["1  a", "2  b", "3  c", "4 -d"])
  const apart = ["@@ -1,5 +1,3 @@", "-a", " b", " c", " d", "-e"].join("\n")
  expect(diff(apart, { context: 1 })).toEqual(["1 -a", "1  b", "…", "3  d", "5 -e"])
})

test("Diff: `Index:` lines, trailers and what is after a hunk's count are not drawn", () => {
  expect(diff(["Index: a.txt", "=====", "--- a.txt", "+++ a.txt", "@@ -1,2 +1,2 @@", " a", "-b", "+B", ""].join("\n"))).toEqual(["1  a", "2 -b", "2 +B"])
  const two = ["--- a/x", "+++ b/x", "@@ -1 +1 @@", "-a", "+b", "--- a/y", "+++ b/y", "@@ -3,1 +3,1 @@", "-c", "+d", "-- ", "2.43.0", ""].join("\n")
  expect(diff(two)).toEqual(["1 -a", "1 +b", "…", "3 -c", "3 +d"])
})

test("Diff: without a hunk header it is numbered from 1; no newline at the end is not said", () => {
  expect(diff("-a\n+b\n\\ No newline at end of file")).toEqual(["1 -a", "1 +b"])
  expect(diff("+a\r\n")).toEqual(["1 +a"])
  expect(diff("")).toEqual([])
})
