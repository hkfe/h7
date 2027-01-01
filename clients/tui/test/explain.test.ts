import { expect, test } from "bun:test"

import { runExplain } from "../src/explain"

test("h7 explain runs h7-server explain with its words and exits with its status", () => {
  const calls: Array<{ command: string; argv: string[] }> = []
  const run = (command: string, argv: string[]) => {
    calls.push({ command, argv })
    return 2
  }
  expect(runExplain(["h7/bsy", "--json"], {}, run)).toBe(2)
  expect(calls).toEqual([{ command: "explain", argv: ["h7/bsy", "--json"] }])
})

test("a known code passes 0 through", () => {
  expect(runExplain(["h7/busy"], {}, () => 0)).toBe(0)
})
