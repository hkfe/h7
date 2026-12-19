import { expect, test } from "bun:test"

import { Scroll } from "../src/state/scroll"

// Unfolding a tool or a narrower window made more rows and said new messages came.
test("more rows with nothing new are not new messages; new content is", () => {
  const scroll = new Scroll()
  scroll.window(100, 20, 5)
  scroll.by(-30)
  expect(scroll.following).toBe(false)
  scroll.window(120, 20, 5)
  expect(scroll.newBelow).toBe(false)
  scroll.window(130, 20, 6)
  expect(scroll.newBelow).toBe(true)
})

test("without a change count, more rows are new messages, as before", () => {
  const scroll = new Scroll()
  scroll.window(100, 20)
  scroll.by(-30)
  scroll.window(110, 20)
  expect(scroll.newBelow).toBe(true)
})
