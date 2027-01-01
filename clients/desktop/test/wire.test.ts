// The page's link (src/connection/wire.ts) over a fake core: the
// core's four commands passed to an SDK FakeGateway, as the Rust relay
// passes them to the server's pipe.

import { afterEach, expect, test } from "bun:test"
import { create, toBinary } from "@bufbuild/protobuf"
import { Address, type Conn, decodeEnvelope, encodeEnvelope, type Envelope, newSeed, signerFromSeed } from "@h7/client"
import { CommandSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { FakeGateway } from "@h7/client/testing"

import { OpenError } from "../src/connection/errors"
import type { ServerLink } from "../src/connection/link"
import { connectWire, type Core, type FromCore, fromBase64, openConn, toBase64 } from "../src/connection/wire"
import { waitFor } from "./helpers"

const NODE = Address.parse("h7://you/laptop")
const CATALOG = `${NODE}/catalog/main`

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

const hex = (bytes: Uint8Array) => [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("")

/** The core's commands over `gw`: each open is a new connection to it, its envelopes in base64 as the relay passes them. */
async function fake_core(gw: FakeGateway, paired = false) {
  const signer = await signerFromSeed(newSeed())
  const conns = new Map<number, Conn>()
  const sent: Envelope[] = []
  const signed: number[] = []
  let next = 0
  const core: Core = {
    async open(_start, on: (message: FromCore) => void) {
      const conn = await gw.dial("mem:", { maxFrame: 1 << 24, laneWindow: 64, ackTimeoutMs: 30_000 } as never)
      const link = ++next
      conns.set(link, conn)
      void (async () => {
        for (;;) {
          const env = await conn.recv()
          if (!env) return on({ type: "closed" })
          on({ type: "frame", data: toBase64(encodeEnvelope(env)) })
        }
      })()
      return { link, node: NODE.toString(), client: NODE.child("client", "desktop").toString(), key: hex(signer.publicKey), paired }
    },
    async send(link, data) {
      const env = decodeEnvelope(fromBase64(data))
      sent.push(env)
      await conns.get(link)!.send(env)
    },
    async sign(link, msg) {
      signed.push(link)
      return toBase64(await signer.sign(fromBase64(msg)))
    },
    async close(link) {
      await conns.get(link)?.close()
    },
  }
  return { core, sent, signed, conns }
}

async function linked(gw: FakeGateway): Promise<{ link: ServerLink; signed: number[] }> {
  const { core, signed } = await fake_core(gw)
  const link = await connectWire(core)
  closers.push(() => link.close())
  return { link, signed }
}

test("bytes go to base64 and back whole, past the size one call converts", () => {
  const bytes = Uint8Array.from({ length: 0x8000 * 2 + 5 }, (_, i) => (i * 7) & 0xff)
  expect(fromBase64(toBase64(bytes))).toEqual(bytes)
  expect(toBase64(new Uint8Array())).toBe("")
})

test("the link is up through the core: the core signs the handshake of the link it opened, once", async () => {
  const gw = await FakeGateway.create(NODE)
  const { link, signed } = await linked(gw)
  expect(link.up).toBe(true)
  expect(signed).toEqual([1])
  expect(await link.request({ type: "sessions.list" })).toEqual({ sessions: [] })
})

test("the / menu lists the catalog's commands in its order; one of each name runs, a built-in first", async () => {
  const gw = await FakeGateway.create(NODE)
  const command = (name: string, source: string, argsHint = "") => toBinary(CommandSchema, create(CommandSchema, { name, description: `${name} it`, source, argsHint }))
  gw.set(CATALOG, "Catalog", "commands", [
    command("clear", "builtin"),
    command("review", "skill:claude", "[file]"),
    command("ship", "plugin:ship"),
    command("init", "claude"),
    command("review", "claude"),
    command("log", "claude"),
    command("log", "builtin"),
  ])
  const { link } = await linked(gw)
  await waitFor(() => link.catalog?.commands().length === 7, "the catalog")
  expect((await link.request({ type: "commands.list", cwd: "/work" })).commands).toEqual([
    { name: "clear", description: "clear it", source: "h7", runs: true },
    { name: "review", description: "review it", source: "skill", detail: "[file]", runs: true },
    { name: "ship", description: "ship it", source: "plugin", runs: true },
    { name: "init", description: "init it", source: "claude", runs: true },
    { name: "review", description: "review it", source: "claude", runs: false },
    { name: "log", description: "log it", source: "claude", runs: false },
    { name: "log", description: "log it", source: "h7", runs: true },
    // The page's own (state/sends.ts runs them), but for one the server has.
    { name: "resume", description: "Open another chat", source: "h7", runs: true },
    { name: "quit", description: "Close the window: the server keeps running", source: "h7", runs: true },
    { name: "model", description: "Choose the thread's model and effort", source: "h7", runs: true },
    { name: "effort", description: "Choose how hard the model thinks", source: "h7", runs: true },
    { name: "backend", description: "Carry on in this chat with another coding agent", source: "h7", runs: true },
    { name: "account", description: "Carry on in this chat with another account of the same agent", source: "h7", runs: true },
    { name: "mode", description: "Choose what is asked before it is done", source: "h7", runs: true },
    { name: "rename", description: "Rename this chat", source: "h7", runs: true },
    { name: "pin", description: "Pin this chat to the top of the lists", source: "h7", runs: true },
    { name: "unpin", description: "Unpin this chat", source: "h7", runs: true },
    { name: "fork", description: "Go on in a new chat with the conversation so far", source: "h7", runs: true },
  ])
})

test("the page's own commands take the place of a plugin's or the user's of that name, as in the terminal", async () => {
  const gw = await FakeGateway.create(NODE)
  const command = (name: string, source: string) => toBinary(CommandSchema, create(CommandSchema, { name, description: `${name} it`, source }))
  gw.set(CATALOG, "Catalog", "commands", [command("rename", "plugin:chats"), command("fork", "plugin:fork"), command("pin", "claude"), command("ship", "plugin:ship")])
  const { link } = await linked(gw)
  await waitFor(() => link.catalog?.commands().length === 4, "the catalog")
  const { commands } = await link.request({ type: "commands.list", cwd: "/work" })
  expect(commands[0]!.name).toBe("ship")
  for (const name of ["rename", "fork", "pin"]) expect(commands.filter((c) => c.name === name)).toMatchObject([{ source: "h7", runs: true }])
})

test("no server to link to: the core's refusal comes as an OpenError of its kind, in its words", async () => {
  const core: Core = {
    open: async () => {
      throw new OpenError("nothing_listens", "no h7-server runs, and none was found to start")
    },
    send: async () => {},
    sign: async () => "",
    close: async () => {},
  }
  const error = await connectWire(core).catch((e: unknown) => e)
  expect(error).toBeInstanceOf(OpenError)
  expect((error as OpenError).kind).toBe("nothing_listens")
  expect((error as OpenError).message).toBe("no h7-server runs, and none was found to start")
})

test("a frame that is no envelope ends the link, and says why", async () => {
  let on: (message: FromCore) => void = () => {}
  const core: Core = {
    open: async (_start, take) => {
      on = take
      return { link: 1, node: NODE.toString(), client: "", key: "", paired: false }
    },
    send: async () => {},
    sign: async () => "",
    close: async () => {},
  }
  const { conn } = await openConn(core, true)
  on({ type: "frame", data: toBase64(Uint8Array.of(0xff, 0xff, 0xff)) })
  expect(await conn.recv()).toBeUndefined()
  expect(conn.closedBy?.code).toMatch(/^h7\/sdk_/)
})

test("envelopes reach the core in the order they were sent, whichever call answers first", async () => {
  const order: string[] = []
  const answers: (() => void)[] = []
  const core: Core = {
    open: async () => ({ link: 1, node: NODE.toString(), client: "", key: "", paired: false }),
    send: (_link, data) =>
      new Promise<void>((resolve) => {
        order.push(data)
        answers.push(resolve)
      }),
    sign: async () => "",
    close: async () => {},
  }
  const { conn } = await openConn(core, true)
  const env = (n: number): Envelope => ({ ver: 1, kind: "ack", id: Uint8Array.from({ length: 16 }, () => n), from: NODE, to: NODE, grant: { kind: "none" }, payload: new Uint8Array() })
  const first = conn.send(env(1))
  const second = conn.send(env(2))
  await waitFor(() => answers.length === 1)
  // The second waits for the first.
  expect(order.length).toBe(1)
  answers[0]!()
  await first
  await waitFor(() => answers.length === 2)
  answers[1]!()
  await second
  expect(order.map((data) => decodeEnvelope(fromBase64(data)).id[0])).toEqual([1, 2])
})

test("what a server the core started will not find is heard; nothing is when it started none", async () => {
  const { core, conns } = await fake_core(await FakeGateway.create(NODE))
  const heard: string[][] = []
  let lacks: string[] | undefined = ["claude"]
  const link = await connectWire({ ...core, open: async (...args) => ({ ...(await core.open(...args)), ...(lacks && { lacks }) }) }, (programs) => heard.push(programs))
  closers.push(() => link.close())
  expect(heard).toEqual([["claude"]])
  lacks = undefined
  await conns.get(1)!.close()
  await waitFor(() => conns.has(2) && link.up, "the next link")
  expect(heard).toEqual([["claude"]])
})

test("the core's link dropped: the window hears it lost, then back on a new link", async () => {
  const gw = await FakeGateway.create(NODE)
  const { core, conns } = await fake_core(gw)
  const link = await connectWire(core)
  closers.push(() => link.close())
  let lost = 0
  let back = 0
  link.onLost(() => lost++)
  link.onBack(() => back++)
  const epoch = link.epoch
  await conns.get(1)!.close()
  await waitFor(() => back === 1)
  expect(lost).toBe(1)
  expect(link.epoch).toBe(epoch + 1)
  expect(conns.has(2)).toBe(true)
})
