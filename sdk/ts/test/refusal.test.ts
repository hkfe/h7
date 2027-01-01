// A protocol version mismatch is refused (client parity, design section 4).
// The refusal's detail is data (both version ranges); the refused side's
// error names the side to upgrade and never shows the detail as its message.
import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { envelope } from "../src/envelope"
import { H7Error, serverText } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { HandshakeMsgSchema, PeerKind, type Refusal } from "../src/gen/pb/h7/wire/v1/link_pb"
import { memPair } from "../src/wire/conn"
import { FATAL_CODES, refusalText } from "../src/wire/dialer"
import { acceptHandshake, clientHello, clientVersion, dialHandshake, HANDSHAKE_ADDR, MAX_VER, MIN_VER, nodeHello, REFUSAL_TEXT_MAX, versionDetail } from "../src/wire/handshake"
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

/** Dials a server on memPair that answers the client's hello with a Refusal of `code`, `detail` and `message`. */
async function dialRefusedWith(code: string, detail: string, message = ""): Promise<H7Error> {
  const [c, s] = memPair()
  const dial = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 2000, gen)
  dial.catch(() => {})
  await s.recv()
  const msg = create(HandshakeMsgSchema, { msg: { case: "refusal", value: { code, detail, refuserLacks: false, message } } })
  await s.send(envelope("event", NODE, HANDSHAKE_ADDR, toBinary(HandshakeMsgSchema, msg), gen))
  return (await dial.catch((e) => e)) as H7Error
}

const UPGRADE_CLIENT = "upgrade this client to the server's H7 version"
const UPGRADE_SERVER = "upgrade the H7 server to this client's version"

test("the node refuses a client hello with another newest version and gives both ranges as data", async () => {
  const r = await nodeRefusal(MAX_VER + 1, MAX_VER + 1)
  expect(r.code).toBe("h7/wire_version")
  expect(r.detail).toBe(versionDetail([MIN_VER, MAX_VER], [MAX_VER + 1, MAX_VER + 1]))
  expect(r.message).toContain(UPGRADE_SERVER)
})

test("the node holds a client to its newest version instead of a common lower one", async () => {
  const r = await nodeRefusal(MIN_VER, MAX_VER + 1)
  expect([r.code, r.detail]).toEqual(["h7/wire_version", versionDetail([MIN_VER, MAX_VER], [MIN_VER, MAX_VER + 1])])
})

test("the node refuses a client range with min above max as a bad hello", async () => {
  const r = await nodeRefusal(MAX_VER + 1, MAX_VER)
  expect(r.code).toBe("h7/wire_handshake")
})

test("a client newer than the node shows the server's sentence as sent, not the detail", async () => {
  const r = await nodeRefusal(MAX_VER + 1, MAX_VER + 1)
  const err = await dialRefusedWith(r.code, r.detail, r.message)
  expect(err).toBeInstanceOf(H7Error)
  expect(err.code).toBe("h7/wire_version")
  expect(err.message).toBe(r.message)
  expect(err.next).toBe(UPGRADE_SERVER)
  expect(err.message).not.toContain(r.detail)
  expect(err.causeText).toBe(r.detail)
})

test("a Refusal.message is shown as it came, for any code", async () => {
  const err = await dialRefusedWith("h7/wire_not_admitted", "h7://you/laptop/client/tui-1", "ask the owner to pair this client")
  expect([err.code, err.message]).toEqual(["h7/wire_not_admitted", "ask the owner to pair this client"])
})

test("a Refusal.message has control characters replaced and is cut when long", async () => {
  const err = await dialRefusedWith("h7/wire_version", "ours=2-2;theirs=1-1", "line one\nline\u001b[2Jtwo")
  expect(err.message).toBe("line one line [2Jtwo")
  const long = await dialRefusedWith("h7/wire_version", "ours=2-2;theirs=1-1", "x".repeat(REFUSAL_TEXT_MAX + 5))
  expect(long.message).toBe(`${"x".repeat(REFUSAL_TEXT_MAX)}...`)
})

test("a version refusal names the side with the older newest version", async () => {
  const cases: [string, string][] = [
    ["ours=2-2;theirs=1-1", UPGRADE_CLIENT],
    ["ours=1-3;theirs=1-2", UPGRADE_CLIENT],
    ["ours=1-1;theirs=2-2", UPGRADE_SERVER],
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

test("a client refuses a welcome below its newest version and tells the server to upgrade", async () => {
  const [c, s] = memPair()
  const dial = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 2000, gen)
  dial.catch(() => {})
  const hello = await s.recv()
  if (!hello) throw new Error("no hello")
  const node = await signerFromSeed(newSeed())
  const welcome = create(HandshakeMsgSchema, {
    msg: { case: "welcome", value: { ver: MAX_VER - 1, nodeKey: node.publicKey, nonce: new Uint8Array(32), node: NODE.toString(), kind: PeerKind.NODE, addr: NODE.toString(), features: [], required: [] } },
  })
  await s.send(envelope("reply", NODE, HANDSHAKE_ADDR, toBinary(HandshakeMsgSchema, welcome), gen, { cause: hello.id }))
  const sent = await s.recv()
  const msg = sent && fromBinary(HandshakeMsgSchema, sent.payload).msg
  if (msg?.case !== "refusal") throw new Error(`expected a refusal, got ${msg?.case}`)
  expect([msg.value.code, msg.value.detail]).toEqual(["h7/wire_version", versionDetail([MIN_VER, MAX_VER], [MAX_VER - 1, MAX_VER - 1])])
  expect(msg.value.message).toContain(UPGRADE_SERVER)
  const err = (await dial.catch((e) => e)) as H7Error
  expect([err.code, err.next]).toEqual(["h7/wire_version", UPGRADE_SERVER])
})

/** How many times `part` occurs in `text`. */
function count(text: string, part: string): number {
  return text.split(part).length - 1
}

test("a fatal code's refusal text is its message and next as the SDK gives them", () => {
  expect(FATAL_CODES.size).toBeGreaterThan(0)
  for (const code of FATAL_CODES) {
    expect(refusalText(new H7Error(code, "the message", { next: "the next step" }))).toBe("the message\nthe next step")
    expect(refusalText(new H7Error(code, "the message"))).toBe("the message")
  }
})

test("a code that is not fatal has no refusal text", () => {
  // A corrupt frame redials; a denied attach ends the attach, not the link (error codes spec 6.5).
  for (const code of ["h7/sdk_closed", "h7/sdk_timeout", "h7/sdk_reconnected", "h7/busy", "h7/sdk_bad_frame", "h7/denied"]) {
    expect(FATAL_CODES.has(code)).toBe(false)
    expect(refusalText(new H7Error(code, "the message", { next: "the next step" }))).toBeUndefined()
  }
})

test("a version refusal's refusal text holds the upgrade step once", async () => {
  const fromNode = await nodeRefusal(MAX_VER + 1, MAX_VER + 1)
  let local: H7Error | undefined
  try {
    clientVersion([MIN_VER, MAX_VER], [MAX_VER + 1, MAX_VER + 1])
  } catch (e) {
    local = e as H7Error
  }
  const errors: [string, H7Error | undefined][] = [
    ["server sentence", await dialRefusedWith(fromNode.code, fromNode.detail, fromNode.message)],
    ["built from the detail", await dialRefusedWith("h7/wire_version", "ours=2-2;theirs=1-1")],
    ["local check", local],
  ]
  for (const [row, err] of errors) {
    if (!err) throw new Error(`${row}: no error`)
    const text = refusalText(err) ?? ""
    expect([row, err.next.length > 0, count(text, err.next)]).toEqual([row, true, 1])
  }
})

test("server text is the message, then the next step once, and empty when the server sent no words", () => {
  const rows: [string, string, string][] = [
    ["the message", "the next step", "the message\nthe next step"],
    ["the message", "", "the message"],
    ["the message: the next step", "the next step", "the message: the next step"],
    ["", "the next step", "the next step"],
    ["", "", ""],
    ["  ", " ", ""],
  ]
  for (const [message, next, text] of rows) expect([message, next, serverText({ message, next })]).toEqual([message, next, text])
})
