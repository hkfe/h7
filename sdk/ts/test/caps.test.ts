import { expect, test } from "bun:test"

import { Capabilities } from "../src/client/caps"
import { MsgIdGen } from "../src/msgid"
import { Address } from "../src/address"
import { memPair } from "../src/wire/conn"
import { acceptHandshake, CLIENT_FEATURES, clientHello, dialHandshake, nodeHello } from "../src/wire/handshake"
import { newSeed, signerFromSeed } from "../src/wire/keys"

test("has answers only for ids the server listed", () => {
  const caps = Capabilities.from(["lane.v1", "busy.v1"])
  const cases: [string, boolean][] = [
    ["lane.v1", true],
    ["busy.v1", true],
    ["dedupe.v1", false],
  ]
  for (const [id, want] of cases) expect([id, caps.has(id)]).toEqual([id, want])
})

test("filter keeps listed and ungated items, in their order, and drops unlisted ones", () => {
  type Item = { name: string; cap: string | null }
  const items: Item[] = [
    { name: "a", cap: "x" },
    { name: "b", cap: null },
    { name: "c", cap: "y" },
    { name: "d", cap: "x" },
  ]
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

test("filter hides an item whose id is undefined, so a broken idOf never shows a gated feature", () => {
  const items = [{ name: "a" }]
  const idOf = (i: { name: string }) => (i as { cap?: string }).cap as unknown as string
  expect(Capabilities.from(["x"]).filter(items, idOf)).toEqual([])
})

test("ids keep the server's order with each id once", () => {
  expect(Capabilities.from(["b", "a", "b"]).ids).toEqual(["b", "a"])
})

test("a capability only the server offers reaches the client after the handshake", async () => {
  const gen = new MsgIdGen()
  const node = Address.parse("h7://you/laptop")
  const [c, s] = memPair()
  const server = acceptHandshake(s, nodeHello(node, await signerFromSeed(newSeed()), [...CLIENT_FEATURES, "catalog.v1"]), 2000, () => true, gen)
  const client = dialHandshake(c, clientHello(Address.parse("h7://you/laptop/client/tui-1"), await signerFromSeed(newSeed())), 2000, gen)
  const [peer] = await Promise.all([client, server])
  expect(Capabilities.from(peer.offered).has("catalog.v1")).toBe(true)
  expect(peer.features.has("catalog.v1")).toBe(false)
})
