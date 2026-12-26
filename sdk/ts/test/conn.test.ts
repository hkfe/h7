import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { envelope } from "../src/envelope"
import { MsgIdGen } from "../src/msgid"
import { AsyncQueue } from "../src/queue"
import { memPair } from "../src/wire/conn"

const gen = new MsgIdGen()
const a = Address.parse("h7://o/n/client/c")
const b = Address.parse("h7://o/n")

test("a mem pair carries envelopes in order both ways and ends on close", async () => {
  const [x, y] = memPair()
  for (let i = 0; i < 3; i++) await x.send(envelope("event", a, b, Uint8Array.of(i), gen))
  await y.send(envelope("event", b, a, Uint8Array.of(9), gen))
  expect((await y.recv())?.payload).toEqual(Uint8Array.of(0))
  expect((await y.recv())?.payload).toEqual(Uint8Array.of(1))
  expect((await y.recv())?.payload).toEqual(Uint8Array.of(2))
  expect((await x.recv())?.payload).toEqual(Uint8Array.of(9))
  await x.close()
  expect(await y.recv()).toBeUndefined()
  await expect(x.send(envelope("event", a, b, new Uint8Array(), gen))).rejects.toThrow()
})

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
