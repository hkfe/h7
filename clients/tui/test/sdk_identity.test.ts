import { expect, test } from "bun:test"
import { EventEmitter } from "node:events"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Address, DEFAULT_WIRE, H7Error } from "@h7/client"
import { dialEndpoint } from "@h7/client/node"
import { FakeGateway } from "@h7/client/testing"

import { ServerError } from "../src/connection/port"
import { toServerError } from "../src/connection/sdk/errors"
import { exitStatus } from "../src/exit"
import {
  clientName,
  clientsFile,
  endpointFor,
  endpointListens,
  FileKeyStore,
  isPaired,
  LOCAL_TOOLS,
  lacksNamed,
  loadIdentity,
  nodeFile,
  openSdk,
  PAIR_STDERR_MAX,
  pairLocal,
  pairedIsolation,
  prepareClient,
  readNode,
  UNBOUND,
} from "../src/connection/sdk/identity"
import { portsOver } from "../src/connection/sdk/ports"
import { connectOrStart, nothingListens, serverPath06 } from "../src/connection/start"
import { NOT_RUNNING, stopServer } from "../src/connection/stop"
import { writeHome06 } from "./sdk_fakes"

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
  expect(serverPath06({ H7_SERVER: "/x/h7-server" })).toBe("/x/h7-server")
  expect(serverPath06({}, "/opt/h7/h7").endsWith(process.platform === "win32" ? "h7-server.exe" : "h7-server")).toBe(true)
})

test("before a server wrote node.toml the identity is 'nothing listens'; after, it is the node's", async () => {
  const h = temp()
  const early = await loadIdentity(h, {}).catch((e: unknown) => e)
  expect(nothingListens(early)).toBe(true)
  writeHome06(h)
  await prepareClient(h, "win-2", noPair)
  const id = await loadIdentity(h, { H7_CLIENT_NAME: "win-2" })
  expect(id.node.toString()).toBe("h7://you/laptop")
  expect(id.client.toString()).toBe("h7://you/laptop/client/win-2")
  expect(id.signer.publicKey.length).toBe(32)
})

test("node.toml without the node's key in identity/known.toml is still 'nothing listens'", async () => {
  const h = temp()
  writeFileSync(nodeFile(h), 'owner = "you"\nnode = "laptop"\n')
  await prepareClient(h, "tui-1", noPair)
  const early = await loadIdentity(h, {}).catch((e: unknown) => e)
  expect(nothingListens(early)).toBe(true)
})

test("the identity carries the node's key from identity/known.toml, and a keyring without it is h7/sdk_node_key", async () => {
  const h = temp()
  const key = new Uint8Array(32).fill(9)
  writeHome06(h, key)
  await prepareClient(h, "tui-1", noPair)
  const id = await loadIdentity(h, {})
  expect(id.server.node.toString()).toBe("h7://you/laptop")
  expect(id.server.key).toEqual(key)
  writeFileSync(join(h, "identity", "known.toml"), `[[key]]\npetname = "desk"\nkind = "node"\npublic = "${"09".repeat(32)}"\n`)
  const e = await loadIdentity(h, {}).catch((x: unknown) => x)
  expect((e as H7Error).code).toBe("h7/sdk_node_key")
  expect(nothingListens(e)).toBe(false)
})

test("a server on the endpoint with another key is refused with the SDK's words, and no server is started", async () => {
  const h = temp()
  const gw = await FakeGateway.create(Address.parse("h7://you/laptop"))
  // The home's node key is not the key of the server that answers.
  writeHome06(h, new Uint8Array(32).fill(9))
  let started = false
  const e = await openSdk(h, {
    env: { H7_ENDPOINT: "mem:" },
    pair: noPair,
    start: () => void (started = true),
    dial: gw.dial,
  }).catch((x: unknown) => x)
  expect(started).toBe(false)
  const cause = (e as Error).cause as H7Error
  expect(cause.code).toBe("h7/sdk_wrong_server")
  expect((e as Error).message).toBe(`${cause.message}\n${cause.next}`)
  expect(gw.attaches).toBe(0)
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

test("the file key store loads no key before one is made, and never replaces one", async () => {
  const store = new FileKeyStore(temp())
  expect(await store.load("tui-1")).toBeUndefined()
  const made = await store.create("tui-1")
  const again = await store.create("tui-1")
  expect([made.created, again.created]).toEqual([true, false])
  expect(again.signer.publicKey).toEqual(made.signer.publicKey)
  expect((await store.load("tui-1"))?.publicKey).toEqual(made.signer.publicKey)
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

test("a port with no 0.6 service (plugin views) says so instead of pretending", async () => {
  const ports = portsOver(undefined as never)
  const e = await ports.viewEvent({ view: "v", node: [], event: "activate", rev: 1 }).catch((x: unknown) => x)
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
      writeHome06(h)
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

test("first run: a refusal that is not about pairing does not say the key was just paired", async () => {
  const h = temp()
  const e = await openSdk(h, {
    env: {},
    pair: async () => {},
    start: () => writeHome06(h),
    // h7/wire_bad_proof has link fatal, not unpaired (error codes spec 6.5): a restart does not fix it.
    dial: async () => {
      throw new H7Error("h7/wire_bad_proof", "the dialer's proof does not verify")
    },
  }).catch((x: unknown) => x)
  expect((e as Error).message).not.toContain("just paired")
})

test("first run also pairs h7 debug's own client, before the server starts", async () => {
  const h = temp()
  const steps: string[] = []
  await openSdk(h, {
    env: {},
    pair: async (name) => void steps.push(`pair ${name}`),
    pairDebug: async (name) => void steps.push(`pair ${name}`),
    start: () => {
      steps.push("start")
      writeHome06(h)
    },
    dial: async () => {
      throw new H7Error("h7/wire_not_admitted", "not admitted")
    },
  }).catch(() => {})
  expect(steps.slice(0, 3)).toEqual(["pair tui-1", "pair tui-1-debug", "start"])
})

test("pairLocal pairs with the tools it is given", async () => {
  const child = fakeChild()
  const p = pairLocal("/h", "tui-1-debug", "ab", "/x/s", {}, {
    tools: "gateway:attach,debug:tap",
    spawn: (_cmd, args) => {
      expect(args).toEqual(["pair", "tui-1-debug", "ab", "--tools", "gateway:attach,debug:tap"])
      return child as never
    },
  })
  child.emit("exit", 0)
  await p
})

test("a server that refuses a key paired before shows the SDK's own refusal text", async () => {
  const h = temp()
  writeHome06(h)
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

test("h7 stop with no 0.6 server on the home says nothing runs", async () => {
  expect(await stopServer(temp())).toEqual({ code: 0, text: NOT_RUNNING })
})

/** A home with node.toml and a paired tui-1 key, so stopServer links to it. */
async function home06(): Promise<string> {
  const h = temp()
  writeHome06(h)
  await prepareClient(h, "tui-1", noPair)
  return h
}

/** A fake 0.6 link whose stop request ends as `outcome` says. */
function fakeLink(outcome: unknown | "ok") {
  const link = {
    closed: false,
    async request() {
      if (outcome === "ok") return {}
      throw outcome
    },
    close() {
      link.closed = true
    },
  }
  return link
}

test("h7 stop over the SDK: only the link closing (or an answer) is a stop", async () => {
  const h = await home06()
  const run = async (outcome: unknown) => {
    const link = fakeLink(outcome)
    const got = await stopServer(h, { env: {}, pair: noPair, connect: async () => link })
    expect(link.closed).toBe(true)
    return got
  }
  expect(await run("ok")).toEqual({ code: 0, text: "" })
  expect((await run(toServerError(H7Error.sdk("h7/sdk_closed", "the link closed")))).code).toBe(0)
  expect((await run(toServerError(H7Error.sdk("h7/sdk_reconnected", "the link came back")))).code).toBe(0)
  // The stop port: no 0.6 service stops the node yet.
  const unbound = await portsOver(undefined as never).stop().catch((x: unknown) => x)
  const r = await run(unbound)
  // A coded failure exits with its class's status (error codes spec 16).
  expect(r.code).toBe(exitStatus(UNBOUND))
  expect(r.code).not.toBe(0)
  expect(r.text).toStartWith("h7: h7-server did not stop:")
  // A server with no stop handler, or a gateway between attaches: none is a stop.
  for (const code of ["h7/unknown_method", "h7/gateway_no_handler", "h7/gateway_not_attached", "h7/gateway_session_failed", "h7/sdk_not_attached"]) {
    const got = (await run(toServerError(new H7Error(code, `${code} said no`)))).code
    expect(got).toBe(exitStatus(code))
    expect(got).not.toBe(0)
  }
  expect((await run(new Error("odd"))).code).toBe(1)
})

test("h7 stop: node.toml there but no client it can link as is not 'not running' when a 0.6 server listens", async () => {
  const h = temp()
  writeHome06(h)
  const seen: string[] = []
  const noServerBinary = async () => {
    throw new Error("cannot run h7-server pair")
  }
  const up = await stopServer(h, {
    env: {},
    pair: noServerBinary,
    listens: async (e) => {
      seen.push(e)
      return true
    },
    connect: async () => {
      throw new Error("must not connect without a key")
    },
  })
  expect(seen).toEqual([endpointFor(h, {})])
  expect(up.code).toBe(1)
  expect(up.text).toContain("h7 cannot reach it: cannot run h7-server pair")
  // Nothing listens on the 0.6 endpoint: nothing runs.
  expect(await stopServer(h, { env: {}, pair: noServerBinary, listens: async () => false })).toEqual({ code: 0, text: NOT_RUNNING })
  expect(await endpointListens(endpointFor(h, {}))).toBe(false)
})

test("an unreadable node.toml is named, and is neither 'nothing listens' nor a held pipe", async () => {
  const h = temp()
  mkdirSync(nodeFile(h))
  const e = await readNode(h).catch((x: unknown) => x)
  expect((e as Error).message).toContain("node.toml")
  expect((e as { code?: unknown }).code).toBeUndefined()
  expect(nothingListens(e)).toBe(false)
})

/** A child process that never exits until killed. */
function fakeChild() {
  const child = Object.assign(new EventEmitter(), { stderr: new EventEmitter(), killed: false, kill: () => {} })
  child.kill = () => {
    child.killed = true
    queueMicrotask(() => child.emit("exit", null))
    return true as never
  }
  return child
}

test("pairLocal gives up on a pair that hangs, kills it, and keeps only the tail of its stderr", async () => {
  const child = fakeChild()
  let env: NodeJS.ProcessEnv = {}
  const p = pairLocal("/h", "tui-1", "ab", "/x/h7-server", { KEEP: "1" }, {
    timeoutMs: 20,
    spawn: (_cmd, args, opts) => {
      expect(args).toEqual(["pair", "tui-1", "ab", "--tools", "*,logs:read,server:stop,accounts:use", "--isolation", "I0"])
      env = opts.env
      return child as never
    },
  }).catch((x: unknown) => x)
  child.stderr.emit("data", Buffer.from("x".repeat(PAIR_STDERR_MAX * 3)))
  const e = await p
  expect(child.killed).toBe(true)
  expect((e as Error).message).toContain("did not finish")
  // The injected env is the child's, with this home.
  expect(env).toEqual({ KEEP: "1", H7_HOME: "/h" })
})

test("pairLocal's failure message carries at most the last 4 KiB of stderr", async () => {
  const child = fakeChild()
  const p = pairLocal("/h", "tui-1", "ab", "/x/s", {}, { spawn: () => child as never }).catch((x: unknown) => x)
  child.stderr.emit("data", Buffer.from(`${"a".repeat(PAIR_STDERR_MAX * 2)}END`))
  child.emit("exit", 3)
  const msg = (await p as Error).message
  expect(msg).toEndWith("END")
  expect(msg.length).toBeLessThan(PAIR_STDERR_MAX + 200)
  expect(msg).toContain("failed (3)")
})

test("a pairing with * that lacks a named-only tool is paired again; one narrowed by hand is not", () => {
  const cases: [string[], boolean][] = [
    [["*", "logs:read", "server:stop", "accounts:use"], false],
    [["*", "accounts:use", "server:stop", "logs:read"], false],
    // Paired before accounts:use or server:stop existed, or with the default *.
    [["*", "logs:read", "server:stop"], true],
    [["*", "logs:read"], true],
    [["*"], true],
    // Narrowed by hand: the owner's choice.
    [["gateway:attach"], false],
    [[], false],
  ]
  for (const [has, again] of cases) expect([has, lacksNamed(has, LOCAL_TOOLS)]).toEqual([has, again])
})

test("prepareClient pairs a window that has * but not server:stop or accounts:use again, with the window's tools", async () => {
  const h = temp()
  const pairs: string[] = []
  const pair = async (name: string) => void pairs.push(name)
  const { signer } = await prepareClient(h, "tui-1", noPair)
  const key = hex(signer.publicKey)
  writeFileSync(clientsFile(h), `[[client]]\nname = "tui-1"\nkey = "${key}"\ntools = ["*", "logs:read"]\nisolation = "I1"\n`)
  expect((await prepareClient(h, "tui-1", pair)).paired).toBe(true)
  writeFileSync(clientsFile(h), `[[client]]\nname = "tui-1"\nkey = "${key}"\ntools = ["*", "logs:read", "server:stop"]\nisolation = "I0"\n`)
  expect((await prepareClient(h, "tui-1", pair)).paired).toBe(true)
  writeFileSync(clientsFile(h), `[[client]]\nname = "tui-1"\nkey = "${key}"\ntools = ["*", "logs:read", "server:stop", "accounts:use"]\nisolation = "I0"\n`)
  expect((await prepareClient(h, "tui-1", pair)).paired).toBe(false)
  expect(pairs).toEqual(["tui-1", "tui-1"])
})

test("prepareClient pairs a window at I1 again at I0, and leaves a pairing narrowed by hand", async () => {
  const h = temp()
  const pairs: string[] = []
  const pair = async (name: string) => void pairs.push(name)
  const { signer } = await prepareClient(h, "tui-1", noPair)
  const key = hex(signer.publicKey)
  const all = `tools = ["*", "logs:read", "server:stop", "accounts:use"]`
  const cases: [string, boolean][] = [
    // pair's default level, named or not: 0.6 windows paired before I0.
    [`${all}\nisolation = "I1"`, true],
    [all, true],
    [`${all}\nisolation = "I0"`, false],
    // Narrowed by hand: the owner's choice, at any level.
    [`tools = ["gateway:attach"]\nisolation = "I1"`, false],
  ]
  for (const [lines, again] of cases) {
    writeFileSync(clientsFile(h), `[[client]]\nname = "tui-1"\nkey = "${key}"\n${lines}\n`)
    expect([lines, (await prepareClient(h, "tui-1", pair)).paired]).toEqual([lines, again])
  }
  expect(await pairedIsolation(h, "tui-1", key)).toBe("I1")
})

test("pairLocal pairs the window at I0", async () => {
  const child = fakeChild()
  const p = pairLocal("/h", "tui-1", "ab", "/x/s", {}, {
    spawn: (_cmd, args) => {
      expect(args).toEqual(["pair", "tui-1", "ab", "--tools", LOCAL_TOOLS, "--isolation", "I0"])
      return child as never
    },
  })
  child.emit("exit", 0)
  await p
})

test("h7 stop links as its own client, and as the window only when the server refuses that client", async () => {
  const h = await home06()
  const paired: string[] = []
  const tried: string[] = []
  const run = async (refuseCli: boolean) => {
    tried.length = 0
    return stopServer(h, {
      env: {},
      pair: async (name) => void paired.push(name),
      connect: async (id) => {
        tried.push(id.name)
        if (refuseCli && id.name === "tui-1-cli") throw new H7Error("h7/wire_not_admitted", `${id.client} is not admitted`)
        return fakeLink("ok")
      },
    })
  }
  expect(await run(false)).toEqual({ code: 0, text: "" })
  expect(tried).toEqual(["tui-1-cli"])
  expect(paired).toEqual(["tui-1-cli"])
  // A server that reads clients.toml only at start does not know the new client yet.
  expect(await run(true)).toEqual({ code: 0, text: "" })
  expect(tried).toEqual(["tui-1-cli", "tui-1"])
})
