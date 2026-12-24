// The cell grid plugin views are drawn on: sharing room, layering, wide
// characters, and turning cells back into lines.

import { expect, test } from "bun:test"

import { align, blit, distribute, fromLines, grid, toLines, under } from "../src/view/layout"
import { plain, span } from "../src/view/text"

const text = (lines: ReturnType<typeof toLines>) => lines.map((l) => plain(l))

test("distribute: a weight or size that is not finite never overflows", () => {
  expect(distribute([{ base: 0, grow: 1e308 }, { base: 1, grow: 0 }], 20)).toEqual([19, 1])
  expect(distribute([{ base: 0, grow: 1e308 }, { base: 0, grow: 1e308 }], 20)).toEqual([10, 10])
  expect(distribute([{ base: 0, grow: Infinity }, { base: 0, grow: Number.NaN }], 6)).toEqual([0, 0])
  expect(distribute([{ base: Infinity, grow: 1 }, { base: Number.NaN, grow: 1 }], 6)).toEqual([3, 3])
  expect(distribute([{ base: 0, grow: 1 }], Infinity)).toEqual([0])
})

test("distribute: bases first, spare room to growers by weight, the rest of it to the first", () => {
  expect(distribute([{ base: 3, grow: 0 }, { base: 0, grow: 1 }, { base: 2, grow: 0 }], 10)).toEqual([3, 5, 2])
  expect(distribute([{ base: 0, grow: 1 }, { base: 0, grow: 2 }], 10)).toEqual([4, 6])
  expect(distribute([{ base: 0, grow: 1 }, { base: 0, grow: 1 }], 5)).toEqual([3, 2])
  // No grower: the spare room stays unused.
  expect(distribute([{ base: 2, grow: 0 }], 10)).toEqual([2])
})

test("distribute: short of room, the last items shrink first, down to nothing", () => {
  expect(distribute([{ base: 4, grow: 0 }, { base: 4, grow: 0 }, { base: 4, grow: 0 }], 9)).toEqual([4, 4, 1])
  expect(distribute([{ base: 4, grow: 0 }, { base: 4, grow: 0 }], 3)).toEqual([3, 0])
  expect(distribute([{ base: 4, grow: 0 }], 0)).toEqual([0])
  expect(distribute([], 5)).toEqual([])
})

test("align: where a size sits in its room", () => {
  expect(align("start", 10, 4)).toBe(0)
  expect(align(undefined, 10, 4)).toBe(0)
  expect(align("center", 10, 4)).toBe(3)
  expect(align("end", 10, 4)).toBe(6)
  expect(align("end", 3, 4)).toBe(0)
})

test("a grid from lines is cut to its width; undrawn cells come out as spaces", () => {
  const g = fromLines([[span("hello world")], [span("hi")]], 5)
  expect(g.w).toBe(5)
  expect(text(toLines(g))).toEqual(["hello", "hi   "])
})

test("toLines joins cells of one style into one span", () => {
  const style = { fg: "accent" }
  const g = fromLines([[span("ab", style), span("cd", style), span("e")]], 5)
  const [line] = toLines(g)
  expect(line).toEqual([span("abcd", style), span("e")])
})

test("blit draws what the top grid drew; its undrawn cells let the bottom show", () => {
  const bottom = fromLines([[span("..........")]], 10)
  const top = grid(4, 1)
  top.rows[0]![1] = { c: "X" }
  blit(bottom, top, 2, 0)
  expect(text(toLines(bottom))).toEqual(["...X......"])
})

test("blit clips to the bottom grid", () => {
  const bottom = grid(4, 2)
  blit(bottom, fromLines([[span("abcdef")], [span("gh")], [span("ij")]], 6), 2, 1)
  expect(text(toLines(bottom))).toEqual(["    ", "  ab"])
})

test("wide characters take two cells, and one cut in half becomes a space", () => {
  const g = fromLines([[span("a日本")]], 4)
  expect(text(toLines(g))).toEqual(["a日 "])
  const bottom = fromLines([[span("日本語")]], 6)
  // Over the right half of 本: its left half goes too.
  blit(bottom, fromLines([[span("x")]], 1), 3, 0)
  expect(text(toLines(bottom))).toEqual(["日 x語"])
})

test("under puts a style below every cell's own, drawing the undrawn ones", () => {
  const g = fromLines([[span("ab", { fg: "accent" })]], 4)
  under(g, { bg: "head_bg" })
  const [line] = toLines(g)
  expect(line).toEqual([span("ab", { bg: "head_bg", fg: "accent" }), span("  ", { bg: "head_bg" })])
})
