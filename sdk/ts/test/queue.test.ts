import { expect, test } from "bun:test"

import { AsyncQueue } from "../src/queue"

test("an async queue is bounded, waits for items and drains after close", async () => {
  const q = new AsyncQueue<number>(2)
  expect(q.push(1)).toBe(true)
  expect(q.push(2)).toBe(true)
  expect(q.push(3)).toBe(false)
  expect(await q.next()).toBe(1)
  const later = q.next()
  const third = q.next()
  q.close()
  expect(await later).toBe(2)
  expect(await third).toBeUndefined()
  expect(q.push(4)).toBe(false)
})
