import { expect, test } from "bun:test"
import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { DEFAULT_WIRE, H7Error } from "@h7/sdk"
import { dialEndpoint } from "@h7/sdk/node"

import { ServerError } from "../src/connection/port"
import { clientName, clientsFile, endpointFor, isPaired, loadIdentity, nodeFile, openSdk, prepareClient, readNode, UNBOUND } from "../src/connection/sdk/identity"
import { servicePorts } from "../src/connection/sdk/ports"
import { connectOrStart, nothingListens, serverPath06 } from "../src/connection/start"
import { stopAny } from "../src/connection/stop"
import { freshAddress } from "./helpers"

const temp = () => mkdtempSync(join(tmpdir(), "h7-tui-sdk-"))
const hex = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("")
const noPair = async () => {}

test("the endpoint and the name need no file; a throwaway home gets its own endpoint", () => {
  const a = temp()
  const b = temp()
  expect(endpointFor(a, {}).startsWith("pipe:")).toBe(true)
  expect(endpointFor(a, {})).not.toBe(endpointFor(b, {}))
  expect(endpointFor(a, { H7_ENDPOINT: "ws:127.0.0.1:9" })).toBe("ws:127.0.0.1:9")
  expect(clientName({})).toBe("tui-1")
  expect(clientName({ H7_CLIENT_NAME: "win-2" })).toBe("win-2")
  expect(serverPath06({ H7_SERVER: "/x/h7-server-06" })).toBe("/x/h7-server-06")
  expect(serverPath06({}, "/opt/h7/h7").endsWith(process.platform === "win32" ? "h7-server-06.exe" : "h7-server-06")).toBe(true)
})

test("before a server wrote node.toml the identity is 'nothing listens'; after, it is the node's", async () => {
  const h = temp()
  const early = await loadIdentity(h, {}).catch((e: unknown) => e)
  expect(nothingListens(early)).toBe(true)
  writeFileSync(nodeFile(h), 'owner = "you"\nnode = "laptop"\n')
  await prepareClient(h, "win-2", noPair)
  const id = await loadIdentity(h, { H7_CLIENT_NAME: "win-2" })
  expect(id.node.toString()).toBe("h7://you/laptop")
  expect(id.client.toString()).toBe("h7://you/laptop/client/win-2")
  expect(id.signer.publicKey.length).toBe(32)
})

test("a node.toml that names no owner and node is an error, not 'nothing listens'", async () => {
  const h = temp()
  writeFileSync(nodeFile(h), 'node = "laptop"\n')
  const e = await readNode(h).catch((x: unknown) => x)
  expect(e).toBeInstanceOf(Error)
  expect(nothingListens(e)).toBe(false)
})

test("first run makes the key and pairs it once; a paired key is not paired again", async () => {
  const h = temp()
  const pairs: string[] = []
  const pair = async (name: string, key: string) => void pairs.push(`${name} ${key}`)
  const first = await prepareClient(h, "tui-1", pair)
  expect(first.created).toBe(true)
  expect(first.paired).toBe(true)
  expect(pairs).toEqual([`tui-1 ${hex(first.signer.publicKey)}`])
  writeFileSync(clientsFile(h), `[[client]]\nname = "tui-1"\nkey = "${hex(first.signer.publicKey)}"\n`)
  const again = await prepareClient(h, "tui-1", pair)
  expect(again.created).toBe(false)
  expect(again.paired).toBe(false)
  expect(pairs.length).toBe(1)
})

test("a key listed under another name, or only in a comment, is not paired", async () => {
  const h = temp()
  const { signer } = await prepareClient(h, "tui-1", noPair)
  const key = hex(signer.publicKey)
  writeFileSync(clientsFile(h), `# ${key}\n[[client]]\nname = "other"\nkey = "${key}"\n`)
  expect(await isPaired(h, "tui-1", key)).toBe(false)
  writeFileSync(clientsFile(h), `[[client]]\nname = "other"\nkey = "00"\n\n[[client]]\nname = "tui-1"\nkey = "${key.toUpperCase()}"\ntools = "*"\n`)
  expect(await isPaired(h, "tui-1", key)).toBe(true)
  expect(await isPaired(temp(), "tui-1", key)).toBe(false)
})

test("a pipe nobody listens on counts as no server, through the SDK too", () => {
  expect(nothingListens(H7Error.sdk("h7/sdk_closed", "/x/h7.sock: connect ENOENT /x/h7.sock"))).toBe(true)
  expect(nothingListens(H7Error.sdk("h7/sdk_closed", "handshake"))).toBe(false)
  expect(nothingListens(Object.assign(new Error("x"), { code: "ECONNREFUSED" }))).toBe(true)
})

test("dialing the default endpoint of a home no server uses is 'nothing listens'", async () => {
  const e = await dialEndpoint(endpointFor(temp(), {}), DEFAULT_WIRE).catch((x: unknown) => x)
  expect(e).toBeInstanceOf(H7Error)
  expect(nothingListens(e)).toBe(true)
})

test("connectOrStart uses the connect it is given, and starts a server when nothing listens", async () => {
  let tries = 0
  let started = false
  const got = await connectOrStart({
    address: "pipe:test",
    start: () => void (started = true),
    connect: async () => {
      tries++
      if (tries === 1) throw H7Error.sdk("h7/sdk_closed", "connect ENOENT")
      return "linked"
    },
  })
  expect(got).toBe("linked")
  expect(started).toBe(true)
})

test("a refusal on a retry after the start is kept as the cause", async () => {
  let tries = 0
  const refused = new H7Error("h7/wire_not_admitted", "not admitted")
  const e = await connectOrStart({
    address: "pipe:test",
    start: () => {},
    connect: async () => {
      tries++
      throw tries === 1 ? H7Error.sdk("h7/sdk_closed", "connect ENOENT") : refused
    },
  }).catch((x: unknown) => x)
  expect((e as Error).message).toStartWith("could not reach h7-server at pipe:test")
  expect((e as Error).cause).toBe(refused)
})

test("until Task 12 binds them, the service ports say so instead of pretending", async () => {
  const ports = servicePorts(undefined as never)
  const e = await ports.stop().catch((x: unknown) => x)
  expect(e).toBeInstanceOf(ServerError)
  expect((e as ServerError).code).toBe("unavailable")
  expect(((e as ServerError).details as { code?: string }).code).toBe(UNBOUND)
})

test("first run: the key is paired before the server starts, and node.toml is read only after", async () => {
  const h = temp()
  const steps: string[] = []
  const e = await openSdk(h, {
    env: {},
    pair: async (name) => void steps.push(`pair ${name}`),
    start: () => {
      steps.push("start")
      writeFileSync(nodeFile(h), 'owner = "you"\nnode = "laptop"\n')
    },
    // The started server does not know the key: the one case a restart fixes.
    dial: async () => {
      steps.push("dial")
      throw new H7Error("h7/wire_not_admitted", "h7://you/laptop/client/tui-1 is not admitted")
    },
  }).catch((x: unknown) => x)
  expect(steps).toEqual(["pair tui-1", "start", "dial"])
  expect((e as Error).message).toContain("run h7 stop, then open the window again")
})

test("a server that refuses a key paired before shows the SDK's own refusal text", async () => {
  const h = temp()
  writeFileSync(nodeFile(h), 'owner = "you"\nnode = "laptop"\n')
  const { signer } = await prepareClient(h, "tui-1", noPair)
  writeFileSync(clientsFile(h), `[[client]]\nname = "tui-1"\nkey = "${hex(signer.publicKey)}"\n`)
  let started = false
  const refused = new H7Error("h7/wire_not_admitted", "h7://you/laptop/client/tui-1 is not admitted", { next: "pair this client with the server (h7 pair) and try again" })
  const e = await openSdk(h, {
    env: {},
    pair: async () => {
      throw new Error("must not pair again")
    },
    start: () => void (started = true),
    dial: async () => {
      throw refused
    },
  }).catch((x: unknown) => x)
  expect(started).toBe(false)
  expect((e as Error).message).toBe(`${refused.message}\n${refused.next}`)
  expect((e as Error).cause).toBe(refused)
})

test("h7 stop with no 0.6 server on the home asks the 0.5 address, and says nothing runs", async () => {
  expect(await stopAny(temp(), freshAddress())).toEqual({ code: 0, text: "h7-server is not running" })
})
