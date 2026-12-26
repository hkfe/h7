// An old client on a newer server is refused (client parity, design section 4):
// the user sees the server's own text, unchanged.
import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { HandshakeMsgSchema } from "../src/gen/pb/h7/wire/v1/link_pb"
import { memPair } from "../src/wire/conn"
import { clientHello, dialHandshake, HANDSHAKE_ADDR } from "../src/wire/handshake"
import { newSeed, signerFromSeed } from "../src/wire/keys"

const gen = new MsgIdGen()
const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")
const UPGRADE = "This H7 client is older than the server (ProtoWire 2). Upgrade it with `h7 upgrade`."

/** A server on memPair that reads the client's hello and refuses it with `code` and `detail`. */
async function refusedBy(code: string, detail: string): Promise<H7Error> {
  const [c, s] = memPair()
  const dial = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 2000, gen)
  dial.catch(() => {})
  const hello = await s.recv()
  expect(hello && fromBinary(HandshakeMsgSchema, hello.payload).msg.case).toBe("hello")
  const refusal = create(HandshakeMsgSchema, { msg: { case: "refusal", value: { code, detail, refuserLacks: false } } })
  await s.send(envelope("event", NODE, HANDSHAKE_ADDR, toBinary(HandshakeMsgSchema, refusal), gen))
  return (await dial.catch((e) => e)) as H7Error
}

test("a version refusal shows the server's text unchanged and keeps its code", async () => {
  const err = await refusedBy("h7/wire_version", UPGRADE)
  expect(err).toBeInstanceOf(H7Error)
  expect(err.code).toBe("h7/wire_version")
  expect(err.message).toBe(UPGRADE)
  expect(err.next).not.toBe("")
})

test("other refusals keep the refused-the-link wording", async () => {
  const err = await refusedBy("h7/wire_not_admitted", "h7://you/laptop/client/tui-1")
  expect(err.code).toBe("h7/wire_not_admitted")
  expect(err.message).toBe("the server refused the link: h7://you/laptop/client/tui-1")
})
