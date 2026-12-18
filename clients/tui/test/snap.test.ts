// The TUI's `.snap` writer against devtools/h7-snap's corpus: both sides
// read and write the same bytes.

import { expect, test } from "bun:test"
import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"

import { DEFAULT_FG, type SnapFrame, letters, normalize, parseSnap, writeSnap } from "../snap/grid"
import { TextAttributes } from "@opentui/core"

const CORPUS = join(import.meta.dir, "..", "..", "..", "devtools", "h7-snap", "tests", "corpus")

test("every corpus file reads and writes back byte for byte", () => {
  const files = readdirSync(CORPUS).filter((f) => f.endsWith(".snap"))
  expect(files.length).toBeGreaterThanOrEqual(4)
  for (const f of files) {
    const text = readFileSync(join(CORPUS, f), "utf8").replace(/\r\n/g, "\n")
    const { scene, frame, masks } = parseSnap(text)
    expect(`${f}: ${writeSnap(scene, frame, masks)}`).toBe(`${f}: ${text}`)
  }
})

test("attribute letters come in one order, by name", () => {
  expect(letters(TextAttributes.UNDERLINE | TextAttributes.BOLD | TextAttributes.INVERSE)).toBe("bru")
  expect(letters(0)).toBe("")
})

const cell = (text: string, more: Partial<{ fg: string; bg: string; attrs: string }> = {}) => ({ text, fg: "#ff0000", attrs: "", ...more })

test("a masked lead leaves its second half blank, and plain spaces lose their colour", () => {
  const frame: SnapFrame = { cols: 4, rows: 1, cells: [[cell("世"), cell(""), cell(" "), cell(" ", { attrs: "u" })]] }
  const [row] = normalize(frame, [{ row: 0, col: 0, rows: 1, cols: 1 }])
  expect(row!.map((c) => c.text)).toEqual([" ", " ", " ", " "])
  expect(row!.map((c) => c.fg)).toEqual([DEFAULT_FG, DEFAULT_FG, DEFAULT_FG, "#ff0000"])
})

test("a written frame lists its wide cells, runs and cursor", () => {
  const frame: SnapFrame = {
    cols: 5,
    rows: 1,
    cursor: [0, 4],
    cells: [[cell("a", { bg: "#000000", attrs: "b" }), cell("世"), cell(""), cell("x"), cell("y")]],
  }
  expect(writeSnap("t", frame)).toBe(
    [
      "h7-snap 1",
      "scene t",
      "size 5x1",
      "cursor 0 4",
      "palette",
      "  0 fg=#ff0000 bg=#000000 a=b",
      "  1 fg=#ff0000 bg=- a=",
      "text",
      "|a世xy|",
      "wide",
      "  0: 1",
      "style",
      "  0: 0*1 1*4",
      "",
    ].join("\n"),
  )
  expect(parseSnap(writeSnap("t", frame)).frame).toEqual(frame)
})
