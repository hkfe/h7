import { fromBinary } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"
import { readdirSync } from "node:fs"
import { mkdtemp } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Address } from "../src/address"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { clientKeyPath, ensureClientKey } from "../src/node/keyfile"
import { memPair } from "../src/wire/conn"
import { acceptHandshake, clientHello, dialHandshake, HANDSHAKE_ADDR, nodeHello, speaksFor } from "../src/wire/handshake"
import { HandshakeMsgSchema } from "../src/gen/pb/h7/wire/v1/link_pb"
import { newSeed, signerFromSeed, verify } from "../src/wire/keys"
import { fakeClock } from "../src/testing/clock"

const gen = new MsgIdGen()
const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")

test("a silent server times the dialer out and closes the connection", async () => {
  const [c, s] = memPair()
  const clock = fakeClock()
  const dial = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 50, gen, clock)
  // The hello arrived; the dial waits until the timeout's moment.
  expect((await s.recv())?.to.equals(HANDSHAKE_ADDR)).toBe(true)
  clock.advance(49)
  expect(clock.pending).toBe(1)
  clock.advance(1)
  await expect(dial).rejects.toMatchObject({ code: "h7/sdk_timeout" })
  // Then the close reached the server side.
  expect(await s.recv()).toBeUndefined()
})

test("a refusal for a missing feature carries the bare feature and who lacks it, like Plan 3", async () => {
  const [c, s] = memPair()
  const nodeKey = await signerFromSeed(newSeed())
  // The dialer requires a feature the node does not offer: the node lacks it.
  const local = { ...clientHello(ME, await signerFromSeed(newSeed())), required: ["grant_ref.v1"] }
  const server = acceptHandshake(s, nodeHello(NODE, nodeKey), 2000, () => true, gen)
  server.catch(() => {})
  const err = (await dialHandshake(c, local, 2000, gen).catch((e) => e)) as H7Error
  expect(err.code).toBe("h7/wire_feature_missing")
  expect(err.causeText).toBe("grant_ref.v1")
  await expect(server).rejects.toMatchObject({ code: "h7/wire_feature_missing" })
})

test("the refusal on the wire uses Rust's detail fields", async () => {
  const [c, s] = memPair()
  const server = acceptHandshake(s, nodeHello(NODE, await signerFromSeed(newSeed())), 2000, () => false, gen)
  server.catch(() => {})
  // The node's detail for not_admitted is the refused address.
  const dial = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 2000, gen)
  const err = (await dial.catch((e) => e)) as H7Error
  expect(err.code).toBe("h7/wire_not_admitted")
  expect(err.causeText).toBe("h7://you/laptop/client/tui-1")
  expect(err.next).toContain("h7 pair")
})

test("a server that sends garbage gets a coded error, not a hang", async () => {
  const [c, s] = memPair()
  const dial = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 2000, gen)
  const hello = await s.recv()
  expect(hello).toBeDefined()
  const msg = fromBinary(HandshakeMsgSchema, hello!.payload)
  expect(msg.msg.case).toBe("hello")
  await s.send({ ...hello!, from: NODE, payload: Uint8Array.of(0xff, 0xff, 0xff) })
  await expect(dial).rejects.toMatchObject({ code: "h7/sdk_decode" })
})

test("speaksFor: a node for its node, a client for its subtree", () => {
  const key = new Uint8Array(32)
  const node = { kind: "node" as const, addr: NODE, node: NODE, key, ver: 1, features: new Set<string>() }
  const client = { ...node, kind: "client" as const, addr: ME }
  expect(speaksFor(node, Address.parse("h7://you/laptop/thread/42"))).toBe(true)
  expect(speaksFor(node, Address.parse("h7://you/desk/thread/42"))).toBe(false)
  expect(speaksFor(client, Address.parse("h7://you/laptop/client/tui-1/draft/1"))).toBe(true)
  expect(speaksFor(client, Address.parse("h7://you/laptop/client/tui-2"))).toBe(false)
})

test("verify says false for a malformed key or signature", async () => {
  expect(await verify(new Uint8Array(31), new Uint8Array(), new Uint8Array(64))).toBe(false)
  const s = await signerFromSeed(newSeed())
  expect(await verify(s.publicKey, new Uint8Array(), new Uint8Array(63))).toBe(false)
})

test("a client name that is not a plain segment is refused before any file access", () => {
  for (const bad of ["", "../x", "a/b", "A", "x".repeat(65), "tui 1"]) {
    expect(() => clientKeyPath("/h", bad)).toThrow(H7Error)
  }
  expect(clientKeyPath("/h", "tui-1")).toBe(join("/h", "identity", "client", "tui-1.key"))
})

test("windows starting together end up with one key and no temporary files", async () => {
  const home = await mkdtemp(join(tmpdir(), "h7-sdk-key-"))
  const all = await Promise.all(Array.from({ length: 8 }, () => ensureClientKey(home, "tui-1")))
  expect(all.filter((r) => r.created).length).toBe(1)
  for (const r of all) expect(r.signer.publicKey).toEqual(all[0]!.signer.publicKey)
  expect(readdirSync(join(home, "identity", "client"))).toEqual(["tui-1.key"])
})
