import { expect, test } from "bun:test"

import { H7Error } from "../../src/errors"
import {
  CLI_TOOLS,
  DEBUG_TOOLS,
  ensureKey,
  lacksNamed,
  LOCAL_ISOLATION,
  LOCAL_TOOLS,
  MemoryKeyStore,
  type Pairing,
  type PairingStep,
  type PairReason,
  pairReason,
  preparePairing,
  refusedUnpaired,
} from "../../src/model/pairing"
import { toHex, verify } from "../../src/wire/keys"

type Paired = { name: string; key: string; tools: string; isolation?: string }

/** A server's pairings in memory, and the pair calls it got. */
function server(initial: Record<string, Pairing> = {}) {
  const held = new Map<string, Pairing>(Object.entries(initial))
  const calls: Paired[] = []
  return {
    held,
    calls,
    lookup: async (name: string, key: string) => held.get(`${name} ${key}`),
    pair: async (name: string, key: string, want: { tools: string; isolation?: string }) => {
      calls.push({ name, key, ...want })
      held.set(`${name} ${key}`, { tools: want.tools.split(","), isolation: want.isolation ?? "I1" })
    },
  }
}

const steps = () => {
  const seen: PairingStep[] = []
  return { seen, onStep: (s: PairingStep) => void seen.push(s) }
}

test("first run makes the key, pairs it with the window's tools at I0, then is ready", async () => {
  const store = new MemoryKeyStore()
  const srv = server()
  const { seen, onStep } = steps()
  const got = await preparePairing({ store, name: "tui-1", lookup: srv.lookup, pair: srv.pair, onStep })
  expect([got.created, got.paired]).toEqual([true, true])
  expect(seen).toEqual([{ step: "key", created: true }, { step: "pairing", reason: "unpaired" }, { step: "ready", paired: true }])
  expect(srv.calls).toEqual([{ name: "tui-1", key: toHex(got.signer.publicKey), tools: LOCAL_TOOLS, isolation: LOCAL_ISOLATION }])
})

test("a second run keeps the key and does not pair again", async () => {
  const store = new MemoryKeyStore()
  const srv = server()
  const first = await preparePairing({ store, name: "tui-1", lookup: srv.lookup, pair: srv.pair })
  const { seen, onStep } = steps()
  const again = await preparePairing({ store, name: "tui-1", lookup: srv.lookup, pair: srv.pair, onStep })
  expect(again.signer.publicKey).toEqual(first.signer.publicKey)
  expect([again.created, again.paired]).toEqual([false, false])
  expect(seen).toEqual([{ step: "key", created: false }, { step: "ready", paired: false }])
  expect(srv.calls.length).toBe(1)
})

test("a stale pairing is paired again, and one narrowed by hand stays", async () => {
  const cases: [Pairing, PairReason | undefined][] = [
    // Paired before server:stop existed.
    [{ tools: ["*", "logs:read"], isolation: "I0" }, "lacks_tools"],
    // Paired before thread:account existed.
    [{ tools: ["*", "logs:read", "server:stop"], isolation: "I0" }, "lacks_tools"],
    // Paired at the server's default level before the window ran at I0.
    [{ tools: ["*", "logs:read", "server:stop", "thread:account"], isolation: "I1" }, "isolation"],
    [{ tools: ["*", "logs:read", "server:stop", "thread:account"], isolation: "i0" }, undefined],
    // The owner's choice, at any level.
    [{ tools: ["gateway:attach"], isolation: "I1" }, undefined],
  ]
  for (const [has, reason] of cases) {
    const store = new MemoryKeyStore()
    const { signer } = await store.create("tui-1")
    const srv = server({ [`tui-1 ${toHex(signer.publicKey)}`]: has })
    const { seen, onStep } = steps()
    const got = await preparePairing({ store, name: "tui-1", lookup: srv.lookup, pair: srv.pair, onStep })
    const pairing = seen.find((s) => s.step === "pairing")
    expect([has, pairing?.step === "pairing" ? pairing.reason : undefined, got.paired]).toEqual([has, reason, reason !== undefined])
  }
})

test("other tools keep the server's isolation unless one is asked for", async () => {
  const store = new MemoryKeyStore()
  const srv = server()
  await preparePairing({ store, name: "tui-1-debug", lookup: srv.lookup, pair: srv.pair, tools: DEBUG_TOOLS })
  expect(srv.calls.map((c) => [c.tools, c.isolation])).toEqual([[DEBUG_TOOLS, undefined]])
  const again = await preparePairing({ store, name: "tui-1-debug", lookup: srv.lookup, pair: srv.pair, tools: DEBUG_TOOLS })
  expect(again.paired).toBe(false)
})

test("a failed pair is the failed step and is thrown", async () => {
  const store = new MemoryKeyStore()
  const boom = new Error("pair failed")
  const { seen, onStep } = steps()
  const e = await preparePairing({
    store,
    name: "tui-1",
    lookup: async () => undefined,
    pair: async () => {
      throw boom
    },
    onStep,
  }).catch((x: unknown) => x)
  expect(e).toBe(boom)
  expect(seen.map((s) => s.step)).toEqual(["key", "pairing", "failed"])
  expect(seen.at(-1)).toEqual({ step: "failed", error: boom })
  // The key stays: the next run pairs the same key.
  expect(store.names()).toEqual(["tui-1"])
})

test("the store never replaces a key, so two windows starting at once share one", async () => {
  const store = new MemoryKeyStore()
  const [a, b] = await Promise.all([ensureKey(store, "tui-1"), ensureKey(store, "tui-1")])
  expect(a.signer.publicKey).toEqual(b.signer.publicKey)
  expect([a.created, b.created].filter(Boolean).length).toBe(1)
  expect(await store.load("other")).toBeUndefined()
})

test("a stored key signs, and its signature verifies against its public key only", async () => {
  const store = new MemoryKeyStore()
  const { signer } = await ensureKey(store, "tui-1")
  const loaded = await store.load("tui-1")
  const msg = new TextEncoder().encode("h7 pairing")
  const sig = await signer.sign(msg)
  expect(loaded?.publicKey).toEqual(signer.publicKey)
  expect(await verify(signer.publicKey, msg, sig)).toBe(true)
  expect(await verify(signer.publicKey, new TextEncoder().encode("h7 other"), sig)).toBe(false)
  const other = (await ensureKey(store, "tui-2")).signer
  expect(await verify(other.publicKey, msg, sig)).toBe(false)
})

test("the local window's tools still name logs:read and server:stop, and thread:account", () => {
  const tools = LOCAL_TOOLS.split(",")
  expect(tools).toContain("*")
  expect(tools).toContain("logs:read")
  expect(tools).toContain("server:stop")
  // The person's own window may move a thread to another account; `*` alone may not.
  expect(tools).toContain("thread:account")
  expect(LOCAL_ISOLATION).toBe("I0")
})

test("the command line's tools are the window's and plugins:dev, which the window lacks", () => {
  expect(CLI_TOOLS.split(",")).toEqual([...LOCAL_TOOLS.split(","), "plugins:dev"])
  expect(LOCAL_TOOLS.split(",")).not.toContain("plugins:dev")
  // A command line paired with the window's tools pairs again for h7 plugin dev, and not after.
  expect(pairReason({ tools: LOCAL_TOOLS.split(","), isolation: "I0" }, CLI_TOOLS, LOCAL_ISOLATION)).toBe("lacks_tools")
  expect(pairReason({ tools: CLI_TOOLS.split(","), isolation: "I0" }, CLI_TOOLS, LOCAL_ISOLATION)).toBeUndefined()
  expect(pairReason({ tools: CLI_TOOLS.split(","), isolation: "I0" }, LOCAL_TOOLS, LOCAL_ISOLATION)).toBeUndefined()
})

test("lacksNamed counts only a pairing with *", () => {
  const cases: [string[], boolean][] = [
    [["*", "logs:read", "server:stop", "thread:account"], false],
    [["*", "logs:read", "server:stop"], true],
    [["*", "logs:read"], true],
    [["*"], true],
    [["gateway:attach"], false],
    [[], false],
  ]
  for (const [has, want] of cases) expect([has, lacksNamed(has, LOCAL_TOOLS)]).toEqual([has, want])
  expect(pairReason(undefined, LOCAL_TOOLS, LOCAL_ISOLATION)).toBe("unpaired")
})

test("refusedUnpaired finds an unpaired refusal a few causes deep", () => {
  const refusal = H7Error.sdk("h7/sdk_refused", "not paired")
  const cases: [unknown, boolean][] = [
    [refusal, true],
    [new Error("could not reach", { cause: refusal }), true],
    [Object.assign(new Error("attach"), { code: "h7/wire_not_admitted" }), true],
    // Nothing raises it, so it left the set (error codes spec 10.2).
    [Object.assign(new Error("attach"), { code: "h7/client_unpaired" }), false],
    [H7Error.sdk("h7/sdk_closed", "gone"), false],
    [undefined, false],
  ]
  for (const [e, want] of cases) expect([String(e), refusedUnpaired(e)]).toEqual([String(e), want])
})
