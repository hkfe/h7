import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Address } from "../src/address"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { ensureClientKey, loadClientSigner } from "../src/node/keyfile"
import { memPair } from "../src/wire/conn"
import { acceptHandshake, checkFeatures, clientHello, dialHandshake, nodeHello, pickVersion, transcript } from "../src/wire/handshake"
import { fromHex, newSeed, signerFromSeed, toHex, verify } from "../src/wire/keys"

const gen = new MsgIdGen()
const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")

test("a seed signs as RFC 8032 test 1 says", async () => {
  const s = await signerFromSeed(fromHex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"))
  expect(toHex(s.publicKey)).toBe("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
  const sig = await s.sign(new Uint8Array())
  expect(toHex(sig)).toBe(
    "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
  )
  expect(await verify(s.publicKey, new Uint8Array(), sig)).toBe(true)
  expect(await verify(s.publicKey, Uint8Array.of(1), sig)).toBe(false)
  await expect(signerFromSeed(new Uint8Array(31))).rejects.toThrow(H7Error)
})

test("the transcript is context, role, then each message with its u64 big-endian length, then 32 binding bytes", () => {
  const t = transcript("/dialer", Uint8Array.of(1, 2), Uint8Array.of(3))
  const context = new TextEncoder().encode("h7 ProtoWire v1 handshake transcript/dialer")
  expect(t.slice(0, context.length)).toEqual(context)
  const rest = t.slice(context.length)
  expect(Array.from(rest.slice(0, 8))).toEqual([0, 0, 0, 0, 0, 0, 0, 2])
  expect(Array.from(rest.slice(8, 10))).toEqual([1, 2])
  expect(Array.from(rest.slice(10, 18))).toEqual([0, 0, 0, 0, 0, 0, 0, 1])
  expect(rest[18]).toBe(3)
  expect(rest.length).toBe(19 + 32)
})

test("versions and features follow Plan 3", () => {
  expect(pickVersion([1, 3], [2, 5])).toBe(3)
  expect(() => pickVersion([1, 1], [2, 2])).toThrow(H7Error)
  expect([...checkFeatures({ offer: ["a", "b"], required: [] }, { offer: ["b", "c"], required: [] })]).toEqual(["b"])
  try {
    checkFeatures({ offer: ["a"], required: ["z"] }, { offer: ["a"], required: [] })
    throw new Error("accepted a missing feature")
  } catch (e) {
    expect((e as H7Error).code).toBe("h7/wire_feature_missing")
  }
})

async function pair(opts: { admit?: boolean; forge?: boolean; clientAddr?: Address; required?: string[] } = {}) {
  const nodeKey = await signerFromSeed(newSeed())
  const proofKey = opts.forge ? await signerFromSeed(newSeed()) : nodeKey
  const clientKey = await signerFromSeed(newSeed())
  const [c, s] = memPair()
  const server = acceptHandshake(s, { ...nodeHello(NODE, nodeKey), required: opts.required ?? [] }, 2000, () => opts.admit ?? true, gen, proofKey)
  const client = dialHandshake(c, clientHello(opts.clientAddr ?? ME, clientKey), 2000, gen)
  return { client, server, nodeKey, clientKey }
}

test("a client and a node prove their keys to each other", async () => {
  const { client, server, nodeKey, clientKey } = await pair()
  const [peerOfClient, peerOfServer] = await Promise.all([client, server])
  expect(peerOfClient.kind).toBe("node")
  expect(peerOfClient.addr.toString()).toBe("h7://you/laptop")
  expect(peerOfClient.key).toEqual(nodeKey.publicKey)
  expect(peerOfClient.ver).toBe(1)
  expect([...peerOfClient.features].sort()).toEqual(["busy.v1", "dedupe.v1", "lane.v1"])
  expect(peerOfServer.kind).toBe("client")
  expect(peerOfServer.addr.toString()).toBe("h7://you/laptop/client/tui-1")
  expect(peerOfServer.key).toEqual(clientKey.publicKey)
})

test("an unadmitted key, a forged proof, a foreign address and a missing feature all fail with codes", async () => {
  const cases: [Parameters<typeof pair>[0], string][] = [
    [{ admit: false }, "h7/wire_not_admitted"],
    [{ forge: true }, "h7/sdk_handshake"],
    [{ clientAddr: Address.parse("h7://you/desk/client/tui-1") }, "h7/wire_handshake"],
    [{ required: ["grant_ref.v1"] }, "h7/wire_feature_missing"],
  ]
  for (const [opts, code] of cases) {
    const { client, server } = await pair(opts)
    server.catch(() => {})
    try {
      await client
      throw new Error(`no failure for ${code}`)
    } catch (e) {
      expect(e).toBeInstanceOf(H7Error)
      expect((e as H7Error).code).toBe(code)
    }
  }
})

test("the client key file is 32 raw seed bytes under identity/client", async () => {
  const home = mkdtempSync(join(tmpdir(), "h7-sdk-key-"))
  const seed = newSeed()
  mkdirSync(join(home, "identity", "client"), { recursive: true })
  writeFileSync(join(home, "identity", "client", "tui-1.key"), seed)
  const s = await loadClientSigner(home, "tui-1")
  expect(s.publicKey).toEqual((await signerFromSeed(seed)).publicKey)
  try {
    await loadClientSigner(home, "nope")
    throw new Error("loaded a missing key")
  } catch (e) {
    expect((e as H7Error).code).toBe("h7/sdk_key")
  }
})

test("a window with no key makes one once, then keeps it", async () => {
  const home = mkdtempSync(join(tmpdir(), "h7-sdk-key-"))
  const first = await ensureClientKey(home, "tui-1")
  expect(first.created).toBe(true)
  const again = await ensureClientKey(home, "tui-1")
  expect(again.created).toBe(false)
  expect(again.signer.publicKey).toEqual(first.signer.publicKey)
  expect((await loadClientSigner(home, "tui-1")).publicKey).toEqual(first.signer.publicKey)
})
