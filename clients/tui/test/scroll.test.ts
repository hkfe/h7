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

test("a position put back at another width follows the bottom", () => {
  const scroll = new Scroll()
  scroll.window(100, 20, 1, 80)
  scroll.by(-30)
  const spot = scroll.save()
  scroll.toBottom()
  scroll.restore(spot)
  expect(scroll.window(140, 20, 1, 60)).toBe(120)
  expect(scroll.following).toBe(true)
  expect(scroll.newBelow).toBe(false)
})

test("a position put back at the same width keeps its row; new messages below stay flagged", () => {
  const scroll = new Scroll()
  scroll.window(100, 20, 1, 80)
  scroll.by(-30)
  scroll.window(110, 20, 2, 80)
  expect(scroll.newBelow).toBe(true)
  const spot = scroll.save()
  scroll.toBottom()
  scroll.restore(spot)
  expect(scroll.window(110, 20, 7, 80)).toBe(50)
  expect(scroll.newBelow).toBe(true)
})

test("wheel movement still easing does not move a position put back", () => {
  const scroll = new Scroll()
  scroll.window(100, 20)
  scroll.by(-40)
  const spot = scroll.save()
  scroll.ease(-10)
  expect(scroll.easing).toBe(true)
  scroll.restore(spot)
  expect(scroll.easing).toBe(false)
  expect(scroll.step()).toBe(false)
  expect(scroll.window(100, 20)).toBe(40)
})

test("a change after the count a position was put back at is new", () => {
  const scroll = new Scroll()
  scroll.window(100, 20, 1, 80)
  scroll.by(-30)
  const spot = scroll.save()
  scroll.toBottom()
  scroll.restore(spot, false, 5)
  scroll.window(102, 20, 6, 80)
  expect(scroll.newBelow).toBe(true)
})

test("a view a selection held is put back held: the selection gone, it follows again", () => {
  const scroll = new Scroll()
  scroll.window(100, 20, 1, 80)
  scroll.hold()
  const spot = scroll.save()
  scroll.reset()
  scroll.restore(spot)
  expect(scroll.window(100, 20, 1, 80)).toBe(80)
  scroll.release()
  expect(scroll.following).toBe(true)
})

test("a view a selection held follows again when the selection ended while another chat was shown", () => {
  const scroll = new Scroll()
  scroll.window(100, 20, 1, 80)
  scroll.hold()
  const spot = scroll.save()
  scroll.reset()
  scroll.release()
  scroll.restore(spot)
  expect(scroll.following).toBe(true)
})

test("a change since the last paint is new below in a position saved", () => {
  const scroll = new Scroll()
  scroll.window(100, 20, 1, 80)
  scroll.by(-30)
  expect(scroll.save(1).newBelow).toBe(false)
  expect(scroll.save(2).newBelow).toBe(true)
})

test("a position put back and saved again before a paint has nothing new", () => {
  const scroll = new Scroll()
  scroll.window(100, 20, 1, 80)
  scroll.by(-30)
  const spot = scroll.save(1)
  scroll.reset()
  scroll.window(50, 20, 40, 80)
  scroll.restore(spot, false, 3)
  expect(scroll.save(3).newBelow).toBe(false)
})
