import { expect, test } from "bun:test"

import { Capabilities } from "../src/client/caps"

test("has answers only for ids the server listed", () => {
  const caps = Capabilities.from(["lane.v1", "busy.v1"])
  const cases: [string, boolean][] = [
    ["lane.v1", true],
    ["busy.v1", true],
    ["dedupe.v1", false],
    ["", false],
    ["LANE.V1", false],
  ]
  for (const [id, want] of cases) expect([id, caps.has(id)]).toEqual([id, want])
})

test("filter keeps listed and ungated items, in their order, and drops unlisted ones", () => {
  type Item = { name: string; cap?: string }
  const items: Item[] = [{ name: "a", cap: "x" }, { name: "b" }, { name: "c", cap: "y" }, { name: "d", cap: "x" }]
  const cases: [string[], string[]][] = [
    [[], ["b"]],
    [["x"], ["a", "b", "d"]],
    [["y"], ["b", "c"]],
    [["x", "y"], ["a", "b", "c", "d"]],
  ]
  for (const [listed, want] of cases) {
    const got = Capabilities.from(listed).filter(items, (i) => i.cap).map((i) => i.name)
    expect([listed, got]).toEqual([listed, want])
  }
})

test("ids keep the server's order with each id once", () => {
  expect(Capabilities.from(["b", "a", "b"]).ids).toEqual(["b", "a"])
})
