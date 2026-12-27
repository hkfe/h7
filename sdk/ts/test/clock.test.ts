import { expect, test } from "bun:test"

import { fakeClock } from "../src/testing/clock"

test("a fake clock runs due timers in due order, then set order, and only in advance", () => {
  const clock = fakeClock(0)
  const ran: string[] = []
  clock.setTimer(() => ran.push("b@20"), 20)
  clock.setTimer(() => ran.push("a@10"), 10)
  clock.setTimer(() => ran.push("c@20"), 20)
  const gone = clock.setTimer(() => ran.push("cancelled"), 5)
  gone.cancel()
  // A timer set by a callback runs in the same advance when it falls due in it.
  clock.setTimer(() => clock.setTimer(() => ran.push(`nested@${clock.now()}`), 5), 12)
  clock.setTimer(() => ran.push("late@40"), 40)
  expect(ran).toEqual([])
  clock.advance(30)
  expect(ran).toEqual(["a@10", "nested@17", "b@20", "c@20"])
  expect(clock.now()).toBe(30)
  expect(clock.pending).toBe(1)
})

test("skew moves a fake clock without running the timers it passes", () => {
  const clock = fakeClock(0)
  const ran: number[] = []
  clock.setTimer(() => ran.push(clock.now()), 10)
  clock.skew(25)
  expect(clock.now()).toBe(25)
  expect(ran).toEqual([])
  // The late timer runs at the next advance, at the current time.
  clock.advance(0)
  expect(ran).toEqual([25])
})
