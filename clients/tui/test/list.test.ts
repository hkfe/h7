// The list piece laid out: columns, drops, cuts, the tree, ago times, the
// selection and what does not fit.

import { expect, test } from "bun:test"

import type { Column, Row } from "../src/protocol"
import { type ListPiece, type ListView, adopt, move } from "../src/state/list"
import { ago, barSpans, listBody, listScreen, placeColumns } from "../src/ui/list"
import { plain } from "../src/view/text"

const NOW = 1_700_000_000_000

const columns: Column[] = [
  { key: "name", min: 12, max: 40, flex: true },
  { key: "where", min: 10, max: 14, drop: 1 },
  { key: "now", min: 10, flex: true },
  { key: "time", kind: "ago", align: "right", min: 3 },
]

const row = (id: string, name: string, more: Partial<Row> = {}, cells: Row["cells"] = {}): Row => ({
  id,
  glyph: { text: "⠋" },
  cells: { name: [{ text: name }], ...cells },
  ...more,
})

const rows: Row[] = [
  row("t:1", "fix the resize crash", { mark: { text: "▶" } }, { where: [{ text: "here" }], now: [{ text: "Edit tui/src/ui/screen.ts" }], time: { ago_ms: NOW - 120_000 } }),
  row("a:1", "trace the render path", { depth: 1 }, { now: [{ text: "Grep onResize" }], time: { ago_ms: NOW - 41_000 } }),
  row("a:2", "check the e2e suite", { depth: 1 }, { time: { ago_ms: NOW - 3_600_000 } }),
  row("h", "other threads", { heading: true, glyph: undefined }),
  row("t:2", "old refactor of the hub", { dim: true }, { where: [{ text: "h7" }], time: { ago_ms: NOW - 86_400_000 * 2 } }),
]

const piece = (more: Partial<ListPiece> = {}): ListPiece => ({ kind: "list", key: "threads", title: "threads", columns, rows, ...more })
const text = (view: ListView, w: number, h: number) => listBody(view, w, h, NOW).map((l) => plain(l))

test("ago prints seconds, minutes, hours and days, and nothing for no time", () => {
  expect(ago(NOW - 41_000, NOW)).toBe("41s")
  expect(ago(NOW - 9 * 60_000, NOW)).toBe("9m")
  expect(ago(NOW - 2 * 3_600_000, NOW)).toBe("2h")
  expect(ago(NOW - 86_400_000, NOW)).toBe("1d")
  expect(ago(0, NOW)).toBe("")
  expect(ago(undefined, NOW)).toBe("")
})

test("columns fill the width: fixed ones their min, flex ones share the rest up to their max", () => {
  const placed = placeColumns(columns, 100)
  expect(placed.map((p) => p.column.key)).toEqual(["name", "where", "now", "time"])
  const total = 3 + 2 + 1 + 2 * 3 + placed.reduce((n, p) => n + p.width, 0)
  expect(total).toBe(100)
  expect(placed[1]!.width).toBe(10)
  expect(placed[3]!.width).toBe(3)
})

test("a narrow window drops the column with the highest drop first", () => {
  expect(placeColumns(columns, 60).map((p) => p.column.key)).toEqual(["name", "now", "time"])
  expect(placeColumns(columns, 100).map((p) => p.column.key)).toContain("where")
})

test("rows: the mark, the glyph, tree connectors under a thread, cut text with …, times at the right", () => {
  const view = adopt(undefined, piece())
  const out = text(view, 80, 20)
  expect(out).toHaveLength(5)
  out.forEach((l) => expect(l.length).toBe(80))
  expect(out[0]).toStartWith("▌▶ ⠋ fix the resize crash")
  expect(out[0]).toEndWith(" 2m ")
  expect(out[1]).toStartWith("   ├ ⠋ trace the render path")
  expect(out[1]).toEndWith("41s ")
  expect(out[2]).toStartWith("   └ ⠋ check the e2e suite")
  expect(out[2]).toEndWith(" 1h ")
  expect(out[3]).toStartWith("   other threads")
  expect(out[4]).toEndWith(" 2d ")
  // Too long for its column: cut with …
  const narrow = text(adopt(undefined, piece({ rows: [row("x", "a very long thread name that will not fit at all")] })), 40, 5)
  expect(narrow[0]).toContain("…")
  expect(narrow[0]!.length).toBe(40)
})

test("a dim row is drawn in t4; the selected row on sel_bg with ▌", () => {
  const view = adopt(undefined, piece({ selected: "t:2" }))
  const lines = listBody(view, 80, 20, NOW)
  expect(lines[4]![0]!.text).toBe("▌")
  expect(lines[4]!.every((s) => s.style?.bg === "sel_bg")).toBe(true)
  expect(lines[4]!.find((s) => s.text.includes("old refactor"))?.style?.fg).toBe("t4")
})

test("the selection skips headings, stays on its row by id across redraws, and moves to a neighbour when its row goes", () => {
  const view = adopt(undefined, piece())
  expect(view.selected).toBe("t:1")
  move(view, 2)
  expect(view.selected).toBe("a:2")
  move(view, 1)
  expect(view.selected).toBe("t:2")
  move(view, "first")
  expect(view.selected).toBe("t:1")
  move(view, -1)
  expect(view.selected).toBe("t:1")
  move(view, 1)
  // A redraw keeps it, whatever the piece's `selected` says.
  const again = adopt(view, piece({ selected: "t:2" }))
  expect(again.selected).toBe("a:1")
  // Its row gone: the row now at its place.
  const gone = adopt(again, piece({ rows: rows.filter((r) => r.id !== "a:1") }))
  expect(gone.selected).toBe("a:2")
  // `selected` counts on the first show.
  expect(adopt(undefined, piece({ selected: "t:2" })).selected).toBe("t:2")
  expect(adopt(undefined, piece({ selected: "h" })).selected).toBe("t:1")
})

test("rows that do not fit: ↑ N more and ↓ N more, scrolled to the selection", () => {
  const many = Array.from({ length: 20 }, (_, i) => row(`r${i}`, `thread ${i}`))
  const view = adopt(undefined, piece({ rows: many }))
  let out = text(view, 60, 6)
  expect(out).toHaveLength(6)
  expect(out[0]).toContain("thread 0")
  expect(out[5]).toBe("   ↓ 15 more")
  move(view, 10)
  out = text(view, 60, 6)
  expect(out[0]).toMatch(/↑ \d+ more/)
  expect(out[5]).toMatch(/↓ \d+ more/)
  expect(out.some((l) => l.includes("thread 10"))).toBe(true)
  const up = Number(out[0]!.match(/↑ (\d+)/)![1])
  const down = Number(out[5]!.match(/↓ (\d+)/)![1])
  expect(up + 4 + down).toBe(20)
  move(view, "last")
  out = text(view, 60, 6)
  expect(out[5]).toContain("thread 19")
})

test("no rows: the list's empty text; a screen has its title, a rule and its keys", () => {
  expect(text(adopt(undefined, piece({ rows: [], empty: "no threads yet" })), 40, 5)).toEqual([" no threads yet"])
  const view = adopt(undefined, piece({ keys: [{ key: "enter", label: "open" }, { key: "esc", label: "back" }] }))
  const { lines, hint } = listScreen(view, 80, 12, NOW)
  expect(plain(lines[0]!)).toBe(" threads")
  expect(plain(lines[1]!)).toBe("─".repeat(80))
  expect(plain(hint[1]!)).toBe(" enter open  esc back  ")
})

test("a heading with a glyph keeps the glyph column (a plan's todo); the selection still skips it", () => {
  const plan: Row[] = [
    { id: "todo:1", heading: true, glyph: { text: "◆" }, cells: { name: [{ text: "fix the layout math" }] } },
    { id: "a:1", depth: 1, glyph: { text: "⠋" }, cells: { name: [{ text: "trace the render path" }] } },
    { id: "h", heading: true, cells: { name: [{ text: "other agents" }] } },
  ]
  const view = adopt(undefined, piece({ rows: plan }))
  expect(view.selected).toBe("a:1")
  const out = text(view, 100, 5)
  expect(out[0]).toStartWith("   ◆ fix the layout math")
  expect(out[1]).toStartWith("▌  └ ⠋ trace the render path")
  expect(out[2]).toStartWith("   other agents")
})

test("a bar fills its fraction of the cell in half cells, and stops at the cell's edge", () => {
  expect(plain(barSpans({ start: 0, len: 0.5 }, 10))).toBe("█████     ")
  expect(plain(barSpans({ start: 0.25, len: 0.5 }, 10))).toBe("  ▐████▌  ")
  expect(plain(barSpans({ start: 0.5, len: 0.9 }, 10))).toBe("     █████")
  expect(plain(barSpans({ start: -1, len: 3 }, 4))).toBe("████")
  // Any length shows at least half a cell; none, or not a number, nothing.
  expect(plain(barSpans({ start: 0, len: 0.001 }, 10))).toBe("▌         ")
  expect(plain(barSpans({ start: 1, len: 0.5 }, 10))).toBe("")
  expect(plain(barSpans({ start: 0, len: 0 }, 10))).toBe("")
  expect(plain(barSpans({ start: Number.NaN, len: Number.NaN }, 10))).toBe("")
  expect(barSpans({ start: 0, len: 1 }, 0)).toEqual([])
  // Accent unless the plugin gives a colour.
  expect(barSpans({ start: 0, len: 1 }, 2)[0]!.style?.fg).toBe("accent")
  expect(barSpans({ start: 0, len: 1, style: { fg: "ok" } }, 2)[0]!.style?.fg).toBe("ok")
  // Only the colour: a spinner would make it wider than its cell.
  expect(plain(barSpans({ start: 0, len: 0.5, style: { fg: "ok", spin: true } }, 4))).toBe("██  ")
  expect(barSpans({ start: 0, len: 0.5, style: { fg: "ok", spin: true } }, 4)[0]!.style).toEqual({ fg: "ok" })
})

test("a bar keeps its place in a right-aligned column, and dims with its row", () => {
  const cols: Column[] = [{ key: "bar", min: 10, align: "right" }]
  const two: Row[] = [
    { id: "a", cells: { bar: [{ text: "x" }] } },
    { id: "b", dim: true, cells: { bar: { start: 0, len: 0.05 } } },
  ]
  const view = adopt(undefined, piece({ columns: cols, rows: two }))
  const [, dim] = listBody(view, 20, 5, NOW)
  // The bar is at the column's left, where start 0 puts it.
  expect(plain(dim!).slice(5, 6)).toBe("▌")
  const half = dim!.find((s) => s.text === "▌")
  expect(half?.style?.fg).toBe("t4")
})

test("a bar column keeps to its width at 60, 100 and 160 columns", () => {
  const cols: Column[] = [
    { key: "day", min: 10 },
    { key: "bar", min: 10, flex: true },
    { key: "n", min: 6, align: "right" },
  ]
  const bars: Row[] = [
    { id: "a", cells: { day: [{ text: "2026-12-17" }], bar: { start: 0, len: 1 }, n: [{ text: "1.2M" }] } },
    { id: "b", cells: { day: [{ text: "2026-12-18" }], bar: { start: 0, len: 0.5 }, n: [{ text: "600k" }] } },
    { id: "c", cells: { day: [{ text: "later" }], bar: { start: 0.75, len: 0.5 }, n: [{ text: "1" }] } },
  ]
  for (const w of [60, 100, 160]) {
    const view = adopt(undefined, piece({ columns: cols, rows: bars }))
    const lines = text(view, w, 10)
    const barWidth = placeColumns(cols, w).find((p) => p.column.key === "bar")!.width
    expect(lines.length).toBe(3)
    for (const line of lines) expect(line.length).toBe(w)
    // In half cells; row a is selected, so its line starts with the ▌ mark.
    const halves = (line: string) => [...line].reduce((n, c) => n + (c === "█" ? 2 : c === "▌" || c === "▐" ? 1 : 0), 0)
    expect(lines[0]!.split("█").length - 1).toBe(barWidth)
    expect(halves(lines[1]!)).toBe(barWidth)
    // The one past the end stops at the cell's edge, before the next column.
    expect(lines[2]!.trimEnd().endsWith("1")).toBe(true)
    expect(halves(lines[2]!)).toBe(2 * barWidth - Math.round(1.5 * barWidth))
  }
})
