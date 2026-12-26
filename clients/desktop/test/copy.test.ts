import { describe, expect, test } from "bun:test"

import { choices, copied, menuAt, type Node } from "../src/ui/copy"

type Child = Node | string

const text = (value: string): Node => ({ nodeType: 3, nodeName: "#text", nodeValue: value, childNodes: [] })
const was = (of: string): Node => ({ nodeType: 1, nodeName: "SPAN", nodeValue: null, childNodes: [text("<U+....>")], getAttribute: (key) => (key === "data-was" ? of : null) })
function el(name: string, copy: string | undefined, ...children: Child[]): Node {
  return {
    nodeType: 1,
    nodeName: name.toUpperCase(),
    nodeValue: null,
    childNodes: children.map((child) => (typeof child === "string" ? text(child) : child)),
    getAttribute: (key) => (key === "data-copy" ? (copy ?? null) : null),
  }
}
const div = (...children: Child[]) => el("div", undefined, ...children)
const p = (...children: Child[]) => el("p", undefined, ...children)

const tool = (verb: string, target: string, result: string) =>
  el("div", "line", el("span", "none", "mark"), el("span", undefined, verb), el("bdi", undefined, target), el("span", "none"), el("span", undefined, result))
const row = (n: string, sign: string, line: string) => el("div", undefined, el("span", "none", n), el("span", "none", sign), el("span", "pre", ...(line === "" ? [] : [line])))

describe("what a selection copies", () => {
  test("a tool is one line, without what is only drawn", () => {
    expect(copied(div(tool("Read", "src/a.ts", "14 lines"), tool("Run", "bun test", "")))).toBe("Read src/a.ts 14 lines\nRun bun test")
  })

  test("rows of code are as they were, without their numbers and signs", () => {
    expect(copied(div(row("9", "+", "if (a) {"), row("10", "+", "  b()"), row("11", "+", ""), row("12", "+", "}")))).toBe("if (a) {\n  b()\n\n}")
  })

  test("paragraphs stand apart, and white space is as it is drawn", () => {
    expect(copied(div(p("one\n  two ", el("strong", undefined, "three"), " four"), p("five")))).toBe("one two three four\n\nfive")
  })

  test("space between inline pieces is kept, and none is made up", () => {
    expect(copied(p("a ", el("code", undefined, "b"), ", c"))).toBe("a b, c")
    expect(copied(p(el("em", undefined, "a"), " ", el("em", undefined, "b")))).toBe("a b")
  })

  test("a list has its marks, a table its tabs, code its lines", () => {
    expect(copied(div(el("ul", undefined, el("li", undefined, p("one")), el("li", undefined, "two"))))).toBe("- one\n\n- two")
    const task = (mark: string, said: string) => el("li", undefined, el("span", "mark", mark), p(said))
    expect(copied(el("ul", undefined, task("✓", "one"), task("□", "two")))).toBe("- ✓ one\n\n- □ two")
    const cells = (...of: string[]) => el("tr", undefined, ...of.map((c) => el("td", undefined, c)))
    expect(copied(el("table", undefined, cells("a", "b"), cells("c", "d")))).toBe("a\tb\nc\td")
    expect(copied(div(p("see"), el("pre", undefined, el("code", undefined, "x\n  y\n")), p("end")))).toBe("see\n\nx\n  y\n\nend")
  })

  test("an ordered list has its numbers", () => {
    const item = (n: string, said: string): Node => ({ ...el("li", undefined, said), getAttribute: (key) => (key === "data-n" ? n : null) })
    expect(copied(el("ol", undefined, item("9", "nine"), item("10", "ten")))).toBe("9. nine\n10. ten")
  })

  test("what was written out is as it was, white space at the end too", () => {
    expect(copied(el("pre", undefined, "rm", was("\u202e"), " x", was("\t"), "y", was("  ")))).toBe("rm\u202e x\ty  ")
    expect(copied(div("a ", was("\u200b"), " b  "))).toBe("a \u200b b")
    expect(copied(div(el("div", "line", el("span", undefined, "Run"), el("bdi", undefined, "a", was("\t"))), p("next")))).toBe("Run a\t\n\nnext")
    expect(copied(div(el("div", "line", el("span", undefined, "Run"), el("bdi", undefined, "a", was(" ")))))).toBe("Run a ")
  })

  test("ten thousand rows take no time", () => {
    const start = performance.now()
    const all = copied(div(...Array.from({ length: 10_000 }, (_, i) => row(String(i), "+", `line ${i}`))))
    expect(all.split("\n")).toHaveLength(10_000)
    expect(performance.now() - start).toBeLessThan(1000)
  })
})

describe("the context menu", () => {
  test("it offers what works where it was asked for, and nothing where nothing does", () => {
    expect(choices({ selected: true, url: "https://x.dev", chat: true })).toEqual(["copy", "link", "all"])
    expect(choices({ selected: false, chat: true })).toEqual(["all"])
    expect(choices({ selected: true, chat: false })).toEqual(["copy"])
    expect(choices({ selected: false, chat: false })).toEqual([])
  })

  test("it stays in the window", () => {
    expect(menuAt(100, 160, 800)).toBe(100)
    expect(menuAt(700, 160, 800)).toBe(540)
    expect(menuAt(20, 160, 100)).toBe(0)
    expect(menuAt(900, 160, 800)).toBe(640)
  })
})
