import { expect, test } from "bun:test"

import { compareIds, idFromHex, idHex, MsgIdGen, NIL_ID, unixMs } from "../src/msgid"

test("ids are UUIDv7: time, version 7, variant 10", () => {
  const id = new MsgIdGen().next(1_766_620_800_000)
  expect(id.length).toBe(16)
  expect(unixMs(id)).toBe(1_766_620_800_000)
  expect(id[6]! >> 4).toBe(7)
  expect(id[8]! >> 6).toBe(2)
})

test("one generator's ids strictly increase, in one millisecond and when the clock goes back", () => {
  const gen = new MsgIdGen()
  let last = gen.next(5_000)
  for (let i = 0; i < 10_000; i++) {
    const now = i % 3 === 0 ? 4_000 : 5_000
    const id = gen.next(now)
    expect(compareIds(id, last)).toBe(1)
    last = id
  }
  expect(unixMs(last)).toBe(5_000)
})

test("a full counter moves to the next millisecond", () => {
  // A 2-bit counter (tests only): seeds at most 1, so 3 more ids in ms 7 overflow it.
  const gen = new MsgIdGen(() => new Uint8Array(10).fill(0xff), 4n)
  const first = gen.next(7)
  expect(unixMs(first)).toBe(7)
  let id = first
  for (let i = 0; i < 3; i++) id = gen.next(7)
  expect(unixMs(id)).toBe(8)
  expect(compareIds(id, first)).toBe(1)
})

test("hex is 32 lowercase digits and round-trips", () => {
  const id = new MsgIdGen().next()
  const hex = idHex(id)
  expect(hex).toMatch(/^[0-9a-f]{32}$/)
  expect(idFromHex(hex)).toEqual(id)
  expect(idHex(NIL_ID)).toBe("0".repeat(32))
  expect(() => idFromHex("xyz")).toThrow()
  expect(() => idFromHex("A".repeat(32))).toThrow()
})
