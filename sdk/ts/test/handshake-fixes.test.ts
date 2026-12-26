// Stage 4 fixes for Task 4's review (notes task-4-review.md, Minors 1 to 6).
import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, statSync, writeFileSync } from "node:fs"
import { readFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Address } from "../src/address"
import { envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { clientKeyPath, ensureClientKey, loadClientSigner } from "../src/node/keyfile"
import { memPair } from "../src/wire/conn"
import { clientHello, dialHandshake, HANDSHAKE_ADDR } from "../src/wire/handshake"
import { HandshakeMsgSchema, PeerKind } from "../src/gen/pb/h7/wire/v1/link_pb"
import { newSeed, signerFromSeed } from "../src/wire/keys"

const gen = new MsgIdGen()
const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")

test("a Windows device name is not a client name, as in Plan 4's check_name", () => {
  for (const bad of ["con", "prn", "aux", "nul", "com0", "com9", "lpt0", "lpt9"]) {
    let err: unknown
    try {
      clientKeyPath("/h", bad)
    } catch (e) {
      err = e
    }
    expect(err).toBeInstanceOf(H7Error)
    expect((err as H7Error).code).toBe("h7/sdk_key")
  }
  // Only the exact names: a longer name that starts with one is fine.
  expect(clientKeyPath("/h", "console")).toBe(join("/h", "identity", "client", "console.key"))
  expect(clientKeyPath("/h", "com10")).toBe(join("/h", "identity", "client", "com10.key"))
})

test("a new key file is a whole 32-byte seed, owner-only on Unix", async () => {
  const home = mkdtempSync(join(tmpdir(), "h7-sdk-key-"))
  const { created } = await ensureClientKey(home, "tui-1")
  expect(created).toBe(true)
  const path = clientKeyPath(home, "tui-1")
  expect((await readFile(path)).length).toBe(32)
  if (process.platform !== "win32") expect(statSync(path).mode & 0o777).toBe(0o600)
})

test("a broken key file names the path once and says what is wrong, without repeating the message", async () => {
  const home = mkdtempSync(join(tmpdir(), "h7-sdk-key-"))
  mkdirSync(join(home, "identity", "client"), { recursive: true })
  const path = clientKeyPath(home, "tui-1")
  writeFileSync(path, new Uint8Array())
  const err = (await loadClientSigner(home, "tui-1").catch((e) => e)) as H7Error
  expect(err.code).toBe("h7/sdk_key")
  expect(err.message).toBe(`the client key could not be read: ${path}: a seed is 32 bytes, got 0`)
  expect(err.next).toContain("h7 pair")
})

/** Dials, reads the hello on the server side, and answers it with `msg`. */
async function answer(msg: MessageInitShape<typeof HandshakeMsgSchema>) {
  const [c, s] = memPair()
  const dial = dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 2000, gen)
  dial.catch(() => {})
  const hello = await s.recv()
  expect(hello).toBeDefined()
  await s.send(envelope("reply", NODE, HANDSHAKE_ADDR, toBinary(HandshakeMsgSchema, create(HandshakeMsgSchema, msg)), gen))
  return { dial, s }
}

test("a malformed welcome fails with a wire code and a next step, and the server gets the refusal", async () => {
  const { dial, s } = await answer({
    msg: {
      case: "welcome",
      value: { ver: 1, nodeKey: new Uint8Array(31), nonce: new Uint8Array(32), node: NODE.toString(), kind: PeerKind.NODE, addr: NODE.toString(), features: [], required: [] },
    },
  })
  const err = (await dial.catch((e) => e)) as H7Error
  expect(err.code).toBe("h7/wire_bad_key")
  expect(err.next).toBe("the peer broke the handshake; update it")
  const refusal = await s.recv()
  expect(refusal).toBeDefined()
  const m = fromBinary(HandshakeMsgSchema, refusal!.payload)
  expect(m.msg.case).toBe("refusal")
  if (m.msg.case === "refusal") expect(m.msg.value.code).toBe("h7/wire_bad_key")
})

test("a welcome that is not from a node has a next step too", async () => {
  const { dial } = await answer({
    msg: {
      case: "welcome",
      value: { ver: 1, nodeKey: new Uint8Array(32), nonce: new Uint8Array(32), node: NODE.toString(), kind: PeerKind.CLIENT, addr: ME.toString(), features: [], required: [] },
    },
  })
  const err = (await dial.catch((e) => e)) as H7Error
  expect(err.code).toBe("h7/wire_handshake")
  expect(err.next).not.toBe("")
})

test("a refusal with a non-wire code becomes sdk_refused, so a peer cannot fake a transient error", async () => {
  for (const code of ["h7/sdk_timeout", "h7/sdk_reconnected", "something/else"]) {
    const { dial } = await answer({ msg: { case: "refusal", value: { code, detail: "go away", refuserLacks: false } } })
    const err = (await dial.catch((e) => e)) as H7Error
    expect(err.code).toBe("h7/sdk_refused")
    expect(err.causeText).toBe(code)
    expect(err.message).toContain("go away")
    expect(err.next).toContain("h7 pair")
  }
})

test("a refusal with a wire code keeps it", async () => {
  const { dial } = await answer({ msg: { case: "refusal", value: { code: "h7/wire_version", detail: "1-1", refuserLacks: false } } })
  const err = (await dial.catch((e) => e)) as H7Error
  expect(err.code).toBe("h7/wire_version")
  expect(err.causeText).toBe("1-1")
})

test("a signer still signs with the non-extractable key it keeps", async () => {
  const s = await signerFromSeed(newSeed())
  expect(s.publicKey.length).toBe(32)
  expect((await s.sign(Uint8Array.of(1, 2, 3))).length).toBe(64)
})
