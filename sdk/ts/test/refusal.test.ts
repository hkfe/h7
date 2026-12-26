// A protocol version mismatch is refused (client parity, design section 4).
// The refusal's detail is data (both version ranges); the refused side's
// error names the side to upgrade and never shows the detail as its message.
import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { HandshakeMsgSchema, PeerKind, type Refusal } from "../src/gen/pb/h7/wire/v1/link_pb"
import { memPair } from "../src/wire/conn"
import { acceptHandshake, clientHello, dialHandshake, HANDSHAKE_ADDR, MAX_VER, MIN_VER, nodeHello, versionDetail } from "../src/wire/handshake"
import { newSeed, signerFromSeed } from "../src/wire/keys"

const gen = new MsgIdGen()
const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")

/** The Refusal the SDK's own node side sends to a client hello for ProtoWire `min..max`. */
async function nodeRefusal(min: number, max: number): Promise<Refusal> {
  const [c, s] = memPair()
  const server = acceptHandshake(s, nodeHello(NODE, await signerFromSeed(newSeed())), 2000, () => true, gen)
  server.catch(() => {})
  const signer = await signerFromSeed(newSeed())
  const hello = create(HandshakeMsgSchema, {
    msg: {
      case: "hello",
      value: { minVer: min, maxVer: max, nodeKey: signer.publicKey, nonce: new Uint8Array(32), node: NODE.toString(), kind: PeerKind.CLIENT, addr: ME.toString(), features: [], required: [] },
    },
  })
  await c.send(envelope("call", ME, HANDSHAKE_ADDR, toBinary(HandshakeMsgSchema, hello), gen))
  const got = await c.recv()
  const msg = got && fromBinary(HandshakeMsgSchema, got.payload).msg
  if (msg?.case !== "refusal") throw new Error(`expected a refusal, got ${msg?.case}`)
  return msg.value
}

/** Dials a server on memPair that answers the client's hello with a Refusal of `code` and `detail`. */
async function dialRefusedWith(code: string, detail: string): Promise<H7Error> {
  const [c, s] = memPair()
  const dial = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 2000, gen)
  dial.catch(() => {})
  await s.recv()
  const msg = create(HandshakeMsgSchema, { msg: { case: "refusal", value: { code, detail, refuserLacks: false } } })
  await s.send(envelope("event", NODE, HANDSHAKE_ADDR, toBinary(HandshakeMsgSchema, msg), gen))
  return (await dial.catch((e) => e)) as H7Error
}

test("the node refuses a hello with no common version and gives both ranges as data", async () => {
  const r = await nodeRefusal(MAX_VER + 1, MAX_VER + 1)
  expect(r.code).toBe("h7/wire_version")
  expect(r.detail).toBe(versionDetail([MIN_VER, MAX_VER], [MAX_VER + 1, MAX_VER + 1]))
})

test("a client newer than the node is told to upgrade the server, not shown the detail", async () => {
  const r = await nodeRefusal(MAX_VER + 1, MAX_VER + 1)
  const err = await dialRefusedWith(r.code, r.detail)
  expect(err).toBeInstanceOf(H7Error)
  expect(err.code).toBe("h7/wire_version")
  expect(err.next).toBe("upgrade the server")
  expect(err.message).not.toContain(r.detail)
  expect(err.causeText).toBe(r.detail)
})

test("a version refusal names the side with the older newest version", async () => {
  const cases: [string, string][] = [
    ["ours=2-2;theirs=1-1", "upgrade this client"],
    ["ours=1-3;theirs=1-2", "upgrade this client"],
    ["ours=1-1;theirs=2-2", "upgrade the server"],
  ]
  for (const [detail, want] of cases) {
    const err = await dialRefusedWith("h7/wire_version", detail)
    expect([detail, err.code, err.next]).toEqual([detail, "h7/wire_version", want])
  }
})

test("a version refusal without both ranges keeps the refused-the-link wording", async () => {
  const err = await dialRefusedWith("h7/wire_version", "1-1")
  expect(err.code).toBe("h7/wire_version")
  expect(err.message).toBe("the server refused the link: 1-1")
})
