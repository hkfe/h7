import { afterEach, expect, test } from "bun:test"

import { Signal } from "../src/signal"

const report = Signal.onError
afterEach(() => {
  Signal.onError = report
})

test("a signal survives a throwing handler, reports the error, and next() waits for a match", async () => {
  const errors: unknown[] = []
  Signal.onError = (e) => errors.push(e)
  const s = new Signal<number>()
  const got: number[] = []
  s.connect(() => {
    throw new Error("boom")
  })
  s.connect((v) => got.push(v))
  const later = s.next((v) => v > 1)
  s.fire(1)
  s.fire(2)
  expect(await later).toBe(2)
  expect(got).toEqual([1, 2])
  expect(errors.map((e) => (e as Error).message)).toEqual(["boom", "boom"])
  expect(s.size).toBe(2)
})
