// The rows drawn of a long collection, by how far it is scrolled.

import { expect, test } from "bun:test"

import { sliceOf } from "../src/ui/slices"

test("what is in sight is drawn, with room above and below, wherever it is scrolled", () => {
  for (let above = -500; above < 30_000; above += 77) {
    const { first, end } = sliceOf(above, 480, 24, 1000)
    expect(first).toBeLessThanOrEqual(Math.max(0, above / 24))
    expect(end).toBeGreaterThanOrEqual(Math.min(1000, (above + 480) / 24))
    expect(first).toBeLessThanOrEqual(end)
    expect(end).toBeLessThanOrEqual(1000)
    expect(end - first).toBeLessThan(180)
  }
})

test("a few pixels more draw the same rows", () => {
  const same = new Set(Array.from({ length: 100 }, (_, i) => JSON.stringify(sliceOf(5000 + i, 480, 24, 1000))))
  expect(same.size).toBeLessThanOrEqual(2)
})

test("scrolled away from it, a collection draws none, and never an end before its start", () => {
  expect(sliceOf(100_000, 480, 24, 100)).toEqual({ first: 100, end: 100 })
  expect(sliceOf(-100_000, 480, 24, 100)).toEqual({ first: 0, end: 0 })
})
