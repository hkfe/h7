// A client signs only for the node it expects (ConnectOptions.server): the
// welcome must name that node and carry its key, and the server's proof
// must verify with that key. Anything else fails the dial with a coded
// error, and the client's own proof is never sent.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Address } from "../src/address"
import { H7Client } from "../src/client/client"
import { envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { loadNodeKey, nodeKeyIn } from "../src/node/keyring"
import { HandshakeMsgSchema, PeerKind } from "../src/gen/pb/h7/wire/v1/link_pb"
import { FakeGateway } from "../src/testing/fake_gateway"
import { type Conn, memPair } from "../src/wire/conn"
import { FATAL_CODES } from "../src/wire/dialer"
import { acceptHandshake, CLIENT_FEATURES, clientHello, dialHandshake, type ExpectedServer, HANDSHAKE_ADDR, MAX_VER, nodeHello, transcript } from "../src/wire/handshake"
import { newSeed, type Signer, signerFromSeed, toHex } from "../src/wire/keys"

const gen = new MsgIdGen()
const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")

/** A dial of `server` (node NODE, proving with `proofKey`) by a client that expects `want`. */
async function dial(opts: { server: Signer; proofKey?: Signer; want?: ExpectedServer }) {
  const [c, s] = memPair()
  const accepted = acceptHandshake(s, nodeHello(NODE, opts.server), 2000, () => true, gen, opts.proofKey ?? opts.server)
  accepted.catch(() => {})
  const client = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed()), opts.want), 2000, gen)
  return { client: await client.catch((e: unknown) => e), accepted: await accepted.then(() => "linked", (e: H7Error) => e.code) }
}

test("a server that names the node and proves the node's key links", async () => {
  const node = await signerFromSeed(newSeed())
  const { client, accepted } = await dial({ server: node, want: { node: NODE, key: node.publicKey } })
  expect((client as { key: Uint8Array }).key).toEqual(node.publicKey)
  expect(accepted).toBe("linked")
})

test("a server that is not the expected node fails h7/sdk_wrong_server and gets no client proof", async () => {
  const node = await signerFromSeed(newSeed())
  const other = await signerFromSeed(newSeed())
  const cases: [string, Parameters<typeof dial>[0], string][] = [
    ["another key that proves itself", { server: other, want: { node: NODE, key: node.publicKey } }, "identity/known.toml"],
    ["the node's key in the welcome, a proof by another key", { server: node, proofKey: other, want: { node: NODE, key: node.publicKey } }, "proof does not verify"],
  ]
  for (const [what, opts, said] of cases) {
    const { client, accepted } = await dial(opts)
    const err = client as H7Error
    expect([what, err.code]).toEqual([what, "h7/sdk_wrong_server"])
    expect(err.message).toContain(said)
    expect(err.next).toContain("h7 stop")
    // The server got a refusal (or a close), never the client's proof.
    expect([what, accepted]).not.toEqual([what, "linked"])
  }
})

/**
 * A scripted server: welcomes as `name` with `key`, whatever the client's
 * node, then does `then` (hello and welcome bytes given). The client
 * expects `want` (by default NODE with `key`).
 */
async function scripted(key: Uint8Array, then: (s: Conn, hello: Uint8Array, welcome: Uint8Array) => Promise<void>, name: Address = NODE, want: ExpectedServer | undefined = { node: NODE, key }) {
  const [c, s] = memPair()
  const client = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed()), want), 2000, gen).catch((e: unknown) => e as H7Error)
  const helloEnv = await s.recv()
  const welcome = toBinary(
    HandshakeMsgSchema,
    create(HandshakeMsgSchema, {
      msg: { case: "welcome", value: { ver: MAX_VER, nodeKey: key, features: [...CLIENT_FEATURES], nonce: new Uint8Array(32), node: name.toString(), kind: PeerKind.NODE, addr: name.toString() } },
    }),
  )
  await s.send(envelope("call", name, HANDSHAKE_ADDR, welcome, gen, { cause: helloEnv!.id }))
  await then(s, helloEnv!.payload, welcome)
  // Everything the client sent after its hello: no proof among it.
  const after: string[] = []
  for (;;) {
    const env = await s.recv()
    if (!env) break
    after.push(fromBinary(HandshakeMsgSchema, env.payload).msg.case ?? "")
  }
  return { err: (await client) as H7Error, after }
}

/** A then that sends `by`'s proof of the handshake, as the acceptor. */
const proves = (by: Signer) => async (s: Conn, hello: Uint8Array, welcome: Uint8Array) => {
  const sig = await by.sign(transcript("/acceptor", hello, welcome))
  const proof = toBinary(HandshakeMsgSchema, create(HandshakeMsgSchema, { msg: { case: "proof", value: { proof: sig } } }))
  // A client that already refused the welcome has closed the link.
  await s.send(envelope("event", NODE, HANDSHAKE_ADDR, proof, gen)).catch(() => {})
}

test("a server that names another node fails h7/sdk_wrong_server, with or without an expected key", async () => {
  const node = await signerFromSeed(newSeed())
  const cases: [string, Address, ExpectedServer | undefined][] = [
    ["the node's key, another node's name", Address.parse("h7://you/desk"), { node: NODE, key: node.publicKey }],
    ["another owner's node, no key expected", Address.parse("h7://ann/laptop"), undefined],
  ]
  for (const [what, name, want] of cases) {
    const { err, after } = await scripted(node.publicKey, proves(node), name, want)
    expect([what, err.code]).toEqual([what, "h7/sdk_wrong_server"])
    expect(err.message).toContain(name.toString())
    expect([what, after]).toEqual([what, ["refusal"]])
  }
})

test("a server that sends no proof fails with a coded error, and the client signs nothing", async () => {
  const node = await signerFromSeed(newSeed())
  const hello = toBinary(HandshakeMsgSchema, create(HandshakeMsgSchema, { msg: { case: "hello", value: {} } }))
  const cases: [string, (s: Conn) => Promise<void>, string][] = [
    ["closes", (s) => s.close(), "h7/sdk_handshake"],
    ["sends another message", (s) => s.send(envelope("event", NODE, HANDSHAKE_ADDR, hello, gen)), "h7/wire_handshake"],
  ]
  for (const [what, then, code] of cases) {
    const { err, after } = await scripted(node.publicKey, then)
    expect([what, err.code]).toEqual([what, code])
    expect(err.next).not.toBe("")
    expect([what, after.includes("proof")]).toEqual([what, false])
  }
})

test("the proof is checked against the dialer's own transcript", async () => {
  // A proof of the right key over another transcript does not pass.
  const node = await signerFromSeed(newSeed())
  const { err, after } = await scripted(node.publicKey, (s, hello) => proves(node)(s, hello, Uint8Array.of(1)))
  expect(err.code).toBe("h7/sdk_wrong_server")
  expect(after).toEqual(["refusal"])
})

test("H7Client.connect with server set refuses another node's key before it attaches, for good", async () => {
  const gw = await FakeGateway.create(NODE)
  const opts = { endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial }
  const err = (await H7Client.connect({ ...opts, server: { node: NODE, key: new Uint8Array(32).fill(1) } }).catch((e: unknown) => e)) as H7Error
  expect(err.code).toBe("h7/sdk_wrong_server")
  expect(FATAL_CODES.has(err.code)).toBe(true)
  expect(gw.attaches).toBe(0)
  const ok = await H7Client.connect({ ...opts, server: { node: NODE, key: gw.peer.publicKey } })
  expect(gw.attaches).toBe(1)
  await ok.close()
})

test("the node's key is the keyring's [[key]] of kind node named after the node", () => {
  const key = (n: number) => n.toString(16).padStart(2, "0").repeat(32)
  const text = [
    `[[key]]\npetname = "laptop"\nkind = "client"\npublic = "${key(1)}"\n`,
    `[[key]]\npetname = "desk"\nkind = "node"\npublic = "${key(2)}"\n`,
    `[[key]] # ours\npetname = 'laptop' # by hand\nkind = "node"\npublic = "${key(10).toUpperCase()}"\n`,
  ].join("\n")
  expect(toHex(nodeKeyIn(text, NODE))).toBe(key(10))
  expect(toHex(nodeKeyIn(text, Address.parse("h7://you/desk")))).toBe(key(2))
  const bad: [string, string][] = [
    ["no entry", text.replace(/'laptop'/, '"other"')],
    ["a short key", `[[key]]\npetname = "laptop"\nkind = "node"\npublic = "abcd"\n`],
    ["a key in another table", `[other]\npetname = "laptop"\nkind = "node"\npublic = "${key(3)}"\n`],
  ]
  for (const [what, t] of bad) {
    const err = (() => {
      try {
        nodeKeyIn(t, NODE)
      } catch (e) {
        return e as H7Error
      }
    })()
    expect([what, err?.code]).toEqual([what, "h7/sdk_node_key"])
  }
})

test("loadNodeKey reads <home>/identity/known.toml, and a missing file is h7/sdk_node_key with its ENOENT", async () => {
  const home = mkdtempSync(join(tmpdir(), "h7-sdk-known-"))
  const missing = (await loadNodeKey(home, NODE).catch((e: unknown) => e)) as H7Error
  expect([missing.code, missing.causeText]).toEqual(["h7/sdk_node_key", "ENOENT"])
  mkdirSync(join(home, "identity"))
  writeFileSync(join(home, "identity", "known.toml"), `[[key]]\npetname = "laptop"\nkind = "node"\npublic = "${"0a".repeat(32)}"\n`)
  expect(await loadNodeKey(home, NODE)).toEqual(new Uint8Array(32).fill(10))
})
