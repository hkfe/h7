import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { H7Error } from "../src/errors"

test("addresses round-trip and expose their parts", () => {
  const a = Address.parse("h7://you/laptop/thread/42/agent/7")
  expect(a.toString()).toBe("h7://you/laptop/thread/42/agent/7")
  expect(a.owner).toBe("you")
  expect(a.node).toBe("laptop")
  expect(a.kind).toBe("agent")
  expect(a.id).toBe("7")
  expect(a.parent()?.toString()).toBe("h7://you/laptop/thread/42")
  expect(a.nodeAddress().toString()).toBe("h7://you/laptop")
  expect(a.nodeAddress().isNode()).toBe(true)
  expect(a.nodeAddress().parent()).toBeUndefined()
  expect(Address.node("you", "laptop").child("client", "tui-1").toString()).toBe("h7://you/laptop/client/tui-1")
  expect(Address.parse("h7://_/_/wire/handshake").kind).toBe("wire")
})

test("isWithin is equal or below, on the same owner and node", () => {
  const t = Address.parse("h7://you/laptop/thread/42")
  expect(Address.parse("h7://you/laptop/thread/42/agent/7").isWithin(t)).toBe(true)
  expect(t.isWithin(t)).toBe(true)
  expect(Address.parse("h7://you/laptop/thread/4").isWithin(t)).toBe(false)
  expect(Address.parse("h7://you/desk/thread/42").isWithin(t)).toBe(false)
  expect(t.isWithin(t.nodeAddress())).toBe(true)
  expect(t.equals(Address.parse("h7://you/laptop/thread/42"))).toBe(true)
})

test("bad addresses are refused with a coded error", () => {
  for (const bad of ["you/laptop", "h7://you", "h7://you/laptop/thread", "h7://you/laptop/node/x", "h7://you/./thread/1",
    "h7://you/../thread/1", "h7://you/lap top", `h7://you/${"x".repeat(129)}`, "h7://you//thread/1"]) {
    expect(Address.tryParse(bad)).toBeUndefined()
    try {
      Address.parse(bad)
      throw new Error(`parsed ${bad}`)
    } catch (e) {
      expect(e).toBeInstanceOf(H7Error)
      expect((e as H7Error).code).toBe("h7/sdk_bad_address")
    }
  }
  expect(() => Address.node("you", "laptop").child("node", "x")).toThrow(H7Error)
})
