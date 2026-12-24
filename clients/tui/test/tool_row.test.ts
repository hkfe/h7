// A tool's row on a narrow window: what ran stays readable, and what came
// of it gives way.

import { expect, test } from "bun:test"

import { viewOf } from "../mock/view"
import { plain, width } from "../src/view/text"
import { type Tool, toolRows } from "../src/view/tools"

const done = (name: string, input: unknown, output: string, more: Partial<Tool> = {}): Tool =>
  ({ id: "t1", name, input, view: viewOf(name, input, "/w"), started: 0, finished: 2600, result: { output, isError: false }, ...more }) as Tool

const row = (tool: Tool, columns: number, waits = false) => plain(toolRows(tool, "/w", columns, false, "●", 1000, waits)[0]!)

const tests = done("Bash", { command: "bun test test/auth" }, "Ran 14 tests across 3 files. [88.00ms]")

test("a result that does not fit is cut, not drawn over what ran", () => {
  expect(row(tests, 128)).toMatch(/^● Run bun test test\/auth …+ Ran 14 tests across 3 files\. \[88\.00ms\] · 2\.6s {2}▸ $/)
  expect(row(tests, 60)).toBe("● Run bun test test/auth Ran 14 tests across 3 f… · 2.6s  ▸ ")
  expect(row(tests, 56)).toBe("● Run bun test test/a… Ran 14 tests across 3… · 2.6s  ▸ ")
  expect(row(tests, 48)).toBe("● Run bun test te… Ran 14 tests acro… · 2.6s  ▸ ")
})

test("a finished Task keeps its name beside its answer", () => {
  const task = done("Task", { description: "audit billing" }, "Billing already compares with >=; no change needed")
  expect(row(task, 56)).toMatch(/^● Task audit billing Billing already compares .*… {2}▸ $/)
})

test("a short result leaves the rest of the row to what ran, cut with an ellipsis", () => {
  const long = done("Bash", { command: `echo ${"x".repeat(200)}` }, "ok")
  expect(row(long, 60)).toMatch(/^● Run echo x+… ok · 2\.6s {2}▸ $/)
  expect(width(row(long, 60))).toBe(60)
})

test("no row is wider than the window, and the verb goes last", () => {
  const rows: [Tool, boolean][] = [
    [tests, false],
    [done("Bash", { command: "echo 日本語日本語日本語" }, "日本語の結果がここに出ます。とても長い"), false],
    [done("Bash", { command: "false" }, "Exit code 1\nit broke", { result: { output: "Exit code 1\nit broke", isError: true } } as Partial<Tool>), false],
    [{ ...tests, result: undefined, finished: undefined } as Tool, false],
    [{ ...tests, result: undefined, finished: undefined } as Tool, true],
  ]
  for (const [tool, waits] of rows) {
    for (let columns = 1; columns <= 130; columns++) {
      const text = row(tool, columns, waits)
      expect({ columns, text, fits: width(text) <= columns }).toEqual({ columns, text, fits: true })
      if (columns >= 8) expect(text.slice(1)).toStartWith(" Run")
    }
  }
})
