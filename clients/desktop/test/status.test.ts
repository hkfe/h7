// The status plugin's line without its model.

import { expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { shortened, withoutModel } from "../src/view/status"

const text = (words: string): ViewNode => ({ t: "Text", p: { text: words } })
const row = (...words: string[]): ViewNode => ({ t: "Row", p: {}, c: words.map(text) })
const said = (tree: ViewNode, model?: string, effort?: string) => withoutModel(tree, model, effort)?.c?.map((node) => node.p.text).join("")

test("the model, its effort and the dot after them go", () => {
  const opus = "claude-opus-5-5[1m]"
  expect(said(row("opus 5.5", " high", " · ", "──", " 33%", " · ", "$1.84"), opus, "high")).toBe("── 33% · $1.84")
  expect(said(row("opus 5.5", " · ", " 33%"), opus)).toBe(" 33%")
  expect(said(row("opus 5.5", "   │   ", "2"), opus)).toBe("2")
  expect(said(row("GPT-6 Codex", " · ", " 33%"), "gpt-6-codex")).toBe(" 33%")
})

test("nothing is left of a line that says only the model", () => {
  expect(withoutModel(row("opus 5.5", " high"), "claude-opus-5-5", "high")).toBeUndefined()
})

test("a line that begins with anything else is left as it is", () => {
  for (const tree of [row(" 33%", " · ", "$1.84"), row("sonnet 5", " · ", "$1"), row(), text("opus 5.5")]) {
    expect(withoutModel(tree, "claude-opus-5-5", undefined)).toBe(tree)
    expect(withoutModel(tree, undefined, undefined)).toBe(tree)
  }
})

test("with little room its bar goes, then its last parts, each whole", () => {
  const line = row("──", "────", " 33%", " · ", "$1.84", " · ", "2/14", " tasks", "   │   ", "3")
  const short = (most: number) => shortened(line, most).c!.map((node) => node.p.text).join("")
  expect([9, 3, 2, 1].map(short)).toEqual([" 33% · $1.84 · 2/14 tasks   │   3", " 33% · $1.84 · 2/14 tasks", " 33% · $1.84", " 33%"])
  expect(shortened(text("mine"), 1)).toEqual(text("mine"))
})
