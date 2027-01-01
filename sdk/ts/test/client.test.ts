import { afterEach, beforeEach, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { Address } from "../src/address"
import { type ConnectOptions, H7Client, MAX_TIMEOUT_MS, SDK_VERSION } from "../src/client/client"
import { H7Error } from "../src/errors"
import { NODES as TREE_NODES } from "../src/gen/tree"
import type { Conn } from "../src/wire/conn"
import { newSeed, signerFromSeed } from "../src/wire/keys"
import { type FakeClock, fakeClock } from "../src/testing/clock"
import { FakeGateway, GATEWAY_REFUSALS } from "../src/testing/fake_gateway"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const T1 = "h7://you/laptop/thread/1"
const open: H7Client[] = []
// Every timer of the client (dialer, link, rpc, attach retries, grant renewal) and the gateway's dates run on it.
let clock: FakeClock
beforeEach(() => {
  clock = fakeClock()
})
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

const gateway = () => FakeGateway.create(NODE, clock)

async function setup(extra: Partial<ConnectOptions> = {}, gw?: FakeGateway) {
  gw ??= await gateway()
  const c = await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial, wire: { redialInitialMs: 5, redialMaxMs: 20 }, clock, ...extra })
  open.push(c)
  return { gw, c }
}

/**
 * Runs every queued job. Once a link is up, the client and the fake gateway
 * talk over memPair with promises only, and the fake clock holds every
 * timer, so after this nothing moves until the test advances the clock.
 * Takes no time. (A handshake signs with real crypto: use redial for it.)
 */
const settle = () => new Promise<void>((resolve) => setImmediate(resolve))

/**
 * Passes the redial backoff (redialInitialMs, 5 ms) and waits until the
 * gateway gets the new connection's attach open (both ends of the handshake
 * sign with real crypto), then settles. With `attach` false it waits only
 * for this side's handshake.
 */
async function redial(c: H7Client, gw: FakeGateway, attach = true): Promise<void> {
  const ready = attach ? gw.opened.next((m) => m === "attach") : c.status.next((s) => s === "up")
  await settle()
  clock.advance(5)
  await ready
  await settle()
}

/** Lets `ms` of fake time pass, 1 ms at a time, running all queued work after each step. */
async function pass(ms: number): Promise<void> {
  await settle()
  for (let i = 0; i < ms; i++) {
    clock.advance(1)
    await settle()
  }
}

test("SDK_VERSION is the version in package.json", () => {
  const pkg = JSON.parse(readFileSync(join(import.meta.dir, "..", "package.json"), "utf8"))
  expect(SDK_VERSION).toBe(pkg.version)
})

test("connect attaches and keeps the AttachInfo and the grant", async () => {
  const { gw, c } = await setup()
  expect(c.info.client).toBe(ME.toString())
  expect(c.grant.length).toBeGreaterThan(0)
  expect(gw.attaches).toBe(1)
})

test("AttachInfo.limits pace the client's own invokes, which count as waiting", async () => {
  const gw = await gateway()
  gw.limits = [{ remote: "gateway.answer_prompt", count: 1, perSecs: 1 }]
  const { c } = await setup({}, gw)
  expect(c.info.limits.map((l) => l.remote)).toEqual(["gateway.answer_prompt"])
  const counts: number[] = []
  c.waiting.connect((n) => counts.push(n))
  gw.set(`${T1}/prompt/1`, "Prompt", "status", "open", T1)
  gw.set(`${T1}/prompt/2`, "Prompt", "status", "open", T1)
  const first = c.answerPrompt(`${T1}/prompt/1`, "yes")
  const second = c.answerPrompt(`${T1}/prompt/2`, "yes")
  await first
  await settle()
  // The second answer waits out the limit window.
  expect(counts).toEqual([1])
  expect(gw.answers.length).toBe(1)
  clock.advance(1000)
  await second
  expect(counts).toEqual([1, 0])
  expect(gw.answers.length).toBe(2)
})

test("a tree subscription fills its replica and follows live changes", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "title", "first", T1)
  const sub = c.tree("thread/**")
  await sub.ready
  expect(sub.replica.node(T1)?.props.get("title")).toBe("first")
  const changed = sub.replica.changed.next()
  gw.set(`${T1}/agent/7`, "Agent", "status", "running", T1)
  expect((await changed).changed.has(`${T1}/agent/7`)).toBe(true)
  gw.remove(`${T1}/agent/7`, "Agent")
  await settle()
  expect(sub.replica.node(`${T1}/agent/7`)).toBeUndefined()
})

test("a thread lists its selection, and a thread/*/selection/* subscription sees only the selections", async () => {
  expect(TREE_NODES.Thread.children).toContain("catalog.Selection")
  const { gw, c } = await setup()
  const at = `${T1}/selection/current`
  gw.set(T1, "Thread", "title", "first", T1)
  gw.set(at, "Selection", "provider", "codex")
  gw.set(at, "Selection", "options", { effort: "high", mode: "plan" })
  const sub = c.tree("thread/*/selection/*")
  await sub.ready
  expect(sub.replica.node(at)?.props.get("provider")).toBe("codex")
  expect(sub.replica.node(at)?.props.get("options")).toEqual({ effort: "high", mode: "plan" })
  expect(sub.replica.node(T1)).toBeUndefined()
  const changed = sub.replica.changed.next()
  gw.set(at, "Selection", "model", "gpt-5")
  expect((await changed).changed.has(at)).toBe(true)
  expect(sub.replica.node(at)?.props.get("model")).toBe("gpt-5")
})

test("after a drop the client attaches again and resumes from its marks", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "title", "first", T1)
  const sub = c.tree("thread/**")
  await sub.ready
  const fulls: boolean[] = []
  sub.replica.changed.connect((ch) => fulls.push(ch.full))
  await gw.drop()
  gw.set(T1, "Thread", "tokens", 9, T1)
  await redial(c, gw)
  expect(sub.replica.node(T1)?.props.get("tokens")).toBe(9)
  expect(gw.attaches).toBe(2)
  expect(fulls).toEqual([false])
  expect(sub.replica.node(T1)?.props.get("title")).toBe("first")
})

test("a log subscription streams entries, and reopens from its head after a drop", async () => {
  const { gw, c } = await setup()
  gw.append(T1, "thread.text", Uint8Array.of(1))
  const sub = c.log(T1)
  const kinds: string[] = []
  sub.batches.connect((b) => kinds.push(...b.entries.map((e) => `${e.kind}#${e.seq}`)))
  await settle()
  expect(kinds).toEqual(["thread.text#1"])
  await gw.drop()
  gw.append(T1, "thread.text", Uint8Array.of(2))
  await redial(c, gw)
  expect(kinds).toEqual(["thread.text#1", "thread.text#2"])
  expect(sub.head?.seq).toBe(2n)
})

test("several clients attach to one gateway at once: the same nodes and logs, each its own streams", async () => {
  const { gw, c } = await setup()
  const { c: other } = await setup({ client: NODE.child("client", "tui-2") }, gw)
  expect(gw.attaches).toBe(2)
  const subs = [c.tree("thread/**"), other.tree("thread/**")]
  await Promise.all(subs.map((sub) => sub.ready))
  const changed = subs.map((sub) => sub.replica.changed.next())
  gw.set(T1, "Thread", "title", "shared", T1)
  await Promise.all(changed)
  expect(subs.map((sub) => sub.replica.node(T1)?.props.get("title"))).toEqual(["shared", "shared"])
  const kinds: string[][] = [[], []]
  ;[c, other].forEach((client, i) => client.log(T1).batches.connect((b) => kinds[i]!.push(...b.entries.map((e) => e.kind))))
  gw.append(T1, "thread.text", Uint8Array.of(1))
  await settle()
  expect(kinds).toEqual([["thread.text"], ["thread.text"]])
})

test("a client that leaves takes only its own streams along", async () => {
  const { gw, c } = await setup()
  const { c: other } = await setup({ client: NODE.child("client", "tui-2") }, gw)
  const sub = other.tree("thread/**")
  await sub.ready
  await c.close()
  await settle()
  const changed = sub.replica.changed.next()
  gw.set(T1, "Thread", "title", "still heard", T1)
  await changed
  expect(sub.replica.node(T1)?.props.get("title")).toBe("still heard")
  expect(gw.peer.connections).toBe(1)
})

test("a summary subscription reports counts", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "status", "running", T1)
  const sub = c.summary("thread/**")
  const first = await sub.changed.next()
  expect(first.nodes).toBe(1n)
  expect(sub.latest?.nodes).toBe(1n)
})

test("the first answer to a prompt wins", async () => {
  const { gw, c } = await setup()
  const p = `${T1}/prompt/1`
  gw.set(p, "Prompt", "question", "ok?", T1)
  expect(await c.answerPrompt(p, "yes")).toEqual({ won: true })
  expect(gw.answers.map((a) => a.answer)).toEqual(["yes"])
})

test("an answer to a closed prompt loses with the gateway's code, message and next step", async () => {
  const cases = [
    { closeWith: "answered", refusal: GATEWAY_REFUSALS.answered },
    { closeWith: "expired", refusal: GATEWAY_REFUSALS.expired },
    { closeWith: "unknown", refusal: GATEWAY_REFUSALS.unknownPrompt },
  ] as const
  const { gw, c } = await setup()
  for (const [i, { closeWith, refusal }] of cases.entries()) {
    const p = `${T1}/prompt/${i}`
    if (closeWith !== "unknown") gw.set(p, "Prompt", "question", "ok?", T1)
    if (closeWith === "answered") await c.answerPrompt(p, "first")
    if (closeWith === "expired") gw.expirePrompt(p)
    expect({ closeWith, got: await c.answerPrompt(p, "late") }).toEqual({ closeWith, got: { won: false, code: refusal.code, message: refusal.message(p), next: refusal.next } })
  }
})

test("presence reaches the gateway", async () => {
  const { gw, c } = await setup()
  c.presence({ focus: T1, typing: true })
  await settle()
  expect(gw.presences.at(-1)).toEqual({ from: ME.toString(), focus: T1, typing: true })
})

test("a call to another service goes through the transport", async () => {
  const { gw, c } = await setup()
  gw.handle("files", "read", (args) => Uint8Array.of(args[0]! + 1))
  expect(await c.transport.call("files", "read", Uint8Array.of(4))).toEqual(Uint8Array.of(5))
})

test("a refused call rejects with the gateway's code", async () => {
  const { c } = await setup()
  let err: unknown
  try {
    await c.transport.call("files", "write", new Uint8Array())
  } catch (e) {
    err = e
  }
  expect((err as H7Error).code).toBe(GATEWAY_REFUSALS.noHandler.code)
})

test("a server-to-client remote reaches its listener", async () => {
  const { gw, c } = await setup()
  const heard = new Promise<Uint8Array>((resolve) => c.transport.listen("thread", "delta", resolve))
  gw.remote("thread", "delta", Uint8Array.of(8))
  expect(await heard).toEqual(Uint8Array.of(8))
})

test("a Failure on the attach stream fires failures with the server's words unchanged", async () => {
  const { gw, c } = await setup()
  const failure = c.failures.next()
  gw.failure("h7/busy", "slow down")
  const f = await failure
  expect([f.code, f.message]).toEqual(["h7/busy", "slow down"])
})

test("capabilities are the features the server listed, refreshed on each connection", async () => {
  const gw = await gateway()
  gw.peer.features = ["lane.v1", "busy.v1", "dedupe.v1", "catalog.v1"]
  const { c } = await setup({}, gw)
  expect(c.capabilities.has("catalog.v1")).toBe(true)
  // A redial reaches a newer server that lists one more feature.
  gw.peer.features = [...gw.peer.features, "voice.v1"]
  const changed = c.capabilitiesChanged.next()
  await gw.drop()
  await redial(c, gw)
  expect((await changed).ids).toEqual(["lane.v1", "busy.v1", "dedupe.v1", "catalog.v1", "voice.v1"])
  expect(c.capabilities.has("voice.v1")).toBe(true)
})

test("a node type this client does not know raises an unknown_node warning on the tree sub", async () => {
  const { gw, c } = await setup()
  const X = `${T1}/gizmo/1`
  const sub = c.tree("thread/**")
  await sub.ready
  gw.setUnknown(X, "Gizmo", 1, "on", T1)
  await settle()
  expect(sub.warnings.current()).toEqual([{ kind: "unknown_node", address: X, detail: "Gizmo" }])
})

test("a refused log or summary fires failed with the gateway's code", async () => {
  const { gw, c } = await setup()
  gw.refuseLogs.set(T1, "h7/gateway_not_granted")
  gw.refuseSummaries.set("secret/**", "h7/gateway_too_many_subs")
  const log = c.log(T1)
  const summary = c.summary("secret/**")
  const [logErr, summaryErr] = await Promise.all([log.failed.next(), summary.failed.next()])
  expect([logErr.code, summaryErr.code]).toEqual(["h7/gateway_not_granted", "h7/gateway_too_many_subs"])
})

test("when the dialer gives up the client closes: gone fires once, no more renewals or failures", async () => {
  const gw = await gateway()
  gw.grantTtlMs = 400
  let refuse = false
  const dial: typeof gw.dial = async (e, cfg) => {
    if (refuse) throw new H7Error("h7/wire_version", "this server is newer: upgrade the client", { next: "upgrade H7 on this machine" })
    return gw.dial(e, cfg)
  }
  const { c } = await setup({ dial, timing: { renewBeforeMs: 300, renewMinMs: 10, renewRetryMs: 20, retryMaxMs: 50 } }, gw)
  const failures: string[] = []
  const gone: string[] = []
  c.failures.connect((f) => failures.push(f.code))
  c.gone.connect((e) => gone.push(e.code))
  refuse = true
  await gw.drop()
  await settle()
  // Opened while the link is down: its ready is still pending when the client gives up.
  const sub = c.tree("thread/**")
  const grants = gw.grants
  // Past the renewal time (100 ms) and many retries after it.
  await pass(600)
  expect(gone).toEqual(["h7/wire_version"])
  expect(failures).toEqual([])
  expect(gw.grants).toBe(grants)
  expect(await sub.ready.then(() => "ready", (e: H7Error) => e.code)).toBe("h7/wire_version")
})

test("the fake gateway's refusals are the real gateway's codes, messages and next steps", () => {
  const src = readFileSync(join(import.meta.dir, "../../../server/gateway/src/error.rs"), "utf8")
  for (const r of Object.values(GATEWAY_REFUSALS)) {
    // The Rust names each code by its h7_errors::codes constant.
    const constant = `codes::${r.code.replace(/^h7\//, "").toUpperCase()}`
    expect({ code: r.code, inRust: src.includes(constant) }).toEqual({ code: r.code, inRust: true })
    expect({ code: r.code, next: src.includes(`"${r.next}"`) }).toEqual({ code: r.code, next: true })
    // Rust's Display text, with {0} where the argument goes.
    const display = r.message("{0}")
    expect({ code: r.code, message: src.includes(`#[error("${display}")]`) }).toEqual({ code: r.code, message: true })
  }
})

const FAST = { attachRetryMs: 5, retryMaxMs: 20 }

test("connect rejects with the gateway's code when the first attach is refused, and stops dialing", async () => {
  const gw = await gateway()
  gw.refuseAttach = ["h7/denied"]
  let err: unknown
  try {
    await setup({}, gw)
  } catch (e) {
    err = e
  }
  expect((err as H7Error).code).toBe("h7/denied")
  // Well past every redial backoff (5 ms doubling to 20 ms).
  await pass(100)
  // No redial after the refusal.
  expect(gw.opens.attach).toBe(1)
  expect(gw.peer.connections).toBe(0)
})

test("an attach open that was never acked is not resent: the next connection attaches again", async () => {
  const gw = await gateway()
  let last: Conn | undefined
  const dial: typeof gw.dial = async (e, cfg) => {
    last = await gw.dial(e, cfg)
    return last
  }
  const { c } = await setup({ dial, timing: FAST }, gw)
  let cut = false
  c["dialer"].connected.connect(() => {
    // Runs after the client queued its attach open, before the link writes it: the open is never acked.
    if (!cut) return
    cut = false
    void last?.close()
  })
  const gone: string[] = []
  c.gone.connect((e) => gone.push(e.code))
  cut = true
  await gw.drop()
  // The second connection is cut before its attach is acked; the third attaches.
  await redial(c, gw, false)
  await redial(c, gw)
  await pass(30)
  expect(gw.attaches).toBe(2)
  expect(gw.opens.attach).toBe(2)
  expect(gone).toEqual([])
  const sub = c.tree("thread/**")
  await sub.ready
})

test("a refused re-attach fires failures and attaches again; it does not end the client", async () => {
  const { gw, c } = await setup({ timing: FAST })
  const failures: string[] = []
  c.failures.connect((f) => failures.push(f.code))
  gw.refuseAttach = ["h7/busy"]
  await gw.drop()
  await redial(c, gw)
  // The attach retry waits attachRetryMs (5 ms).
  await pass(10)
  expect(gw.attaches).toBe(2)
  expect(failures).toEqual(["h7/busy"])
  expect(c.status.size).toBeGreaterThan(0)
  const sub = c.tree("thread/**")
  await sub.ready
})

test("a fatal re-attach refusal closes the client and fires gone", async () => {
  const { gw, c } = await setup({ timing: FAST })
  const gone = c.gone.next()
  gw.refuseAttach = ["h7/denied"]
  await gw.drop()
  await redial(c, gw)
  expect((await gone).code).toBe("h7/denied")
  expect(() => c.tree("thread/**")).not.toThrow()
  await settle()
  expect(gw.peer.connections).toBe(0)
})

test("the gateway ending the attach while the link stays up: the client attaches again", async () => {
  const { gw, c } = await setup({ timing: FAST })
  const attached = c.attached.next()
  gw.endAttach()
  // The attach retry waits attachRetryMs (5 ms).
  await pass(10)
  await attached
  expect(gw.attaches).toBe(2)
})

test("a tree opened between the connection and its AttachInfo opens one stream, after the attach", async () => {
  const { gw, c } = await setup()
  gw.holdAttach = true
  await gw.drop()
  await redial(c, gw)
  expect(gw.opens.attach).toBe(2)
  const sub = c.tree("thread/**")
  await settle()
  expect(gw.opens.tree).toBe(0)
  gw.releaseAttach()
  await sub.ready
  await settle()
  expect(gw.opens.tree).toBe(1)
})

test("a refused tree subscription rejects ready with the code and fires failed", async () => {
  const { gw, c } = await setup()
  gw.refuseTrees.set("secret/**", "h7/gateway_not_granted")
  const sub = c.tree("secret/**")
  const failed = sub.failed.next()
  let err: unknown
  try {
    await sub.ready
  } catch (e) {
    err = e
  }
  expect((err as H7Error).code).toBe("h7/gateway_not_granted")
  expect((await failed).code).toBe("h7/gateway_not_granted")
})

test("a log is not live from the drop until its reopened stream says so", async () => {
  const { gw, c } = await setup()
  gw.append(T1, "thread.text", Uint8Array.of(1))
  const sub = c.log(T1)
  await settle()
  expect(sub.live).toBe(true)
  gw.holdLogs = true
  await gw.drop()
  await redial(c, gw)
  expect(gw.opens.log).toBe(2)
  expect(sub.live).toBe(false)
  gw.append(T1, "thread.text", Uint8Array.of(2))
  await settle()
  expect(sub.live).toBe(true)
  expect(sub.head?.seq).toBe(2n)
})

test("a failed grant renewal that may succeed later fires failures and is tried again until it works", async () => {
  const gw = await gateway()
  gw.grantTtlMs = 400
  gw.failGrants = 1
  gw.failGrantsWith = "h7/sdk_timeout"
  const { c } = await setup({ timing: { renewBeforeMs: 300, renewMinMs: 10, renewRetryMs: 20, retryMaxMs: 50 } }, gw)
  const failures: string[] = []
  c.failures.connect((f) => failures.push(f.code))
  // Renewal at 100 ms (400 - 300) fails; the retry 20 ms later works.
  await pass(150)
  expect(c.grant[0]).toBe(9)
  expect(failures).toEqual(["h7/sdk_timeout"])
  expect(gw.grants).toBeGreaterThanOrEqual(2)
})

test("a failed grant renewal that may succeed later is tried again at most 3 times", async () => {
  const gw = await gateway()
  gw.grantTtlMs = 4_000
  gw.failGrants = 10
  gw.failGrantsWith = "h7/sdk_timeout"
  const { c } = await setup({ timing: { renewBeforeMs: 3_900, renewMinMs: 10, renewRetryMs: 20, retryMaxMs: 50 } }, gw)
  const failures: string[] = []
  c.failures.connect((f) => failures.push(f.code))
  const before = gw.grants
  // Renewal at 100 ms, then retries 20, 40 and 50 ms apart; none after them.
  await pass(1_000)
  expect(gw.grants - before).toBe(4)
  expect(failures).toEqual(["h7/sdk_timeout", "h7/sdk_timeout", "h7/sdk_timeout", "h7/sdk_timeout"])
})

test("a failed grant renewal with retry no is not tried again", async () => {
  const gw = await gateway()
  gw.grantTtlMs = 4_000
  gw.failGrants = 10
  const { c } = await setup({ timing: { renewBeforeMs: 3_900, renewMinMs: 10, renewRetryMs: 20, retryMaxMs: 50 } }, gw)
  const failures: string[] = []
  c.failures.connect((f) => failures.push(f.code))
  const before = gw.grants
  // h7/gateway_grant is an H7 bug with retry no.
  await pass(1_000)
  expect(failures).toEqual([GATEWAY_REFUSALS.grant.code])
  expect(gw.grants - before).toBe(1)
})

test("a sub refused with retry yes is opened again at most 3 times, waits doubling", async () => {
  const gw = await gateway()
  gw.refuseLogs.set(T1, "h7/sdk_timeout")
  const { c } = await setup({ timing: { renewBeforeMs: 60_000, renewMinMs: 30_000, renewRetryMs: 20, attachRetryMs: 20, subRetryMs: 20, retryMaxMs: 50 } }, gw)
  const log = c.log(T1)
  const failed: string[] = []
  log.failed.connect((e) => failed.push(e.code))
  // Refused, then tried again 20, 40 and 50 ms later; none after them.
  await pass(1_000)
  expect(gw.opens.log).toBe(4)
  expect(failed).toEqual(["h7/sdk_timeout", "h7/sdk_timeout", "h7/sdk_timeout", "h7/sdk_timeout"])
})

test("a sub opened again after a retry yes refusal gets its data", async () => {
  const gw = await gateway()
  gw.refuseLogs.set(T1, "h7/sdk_timeout")
  const { c } = await setup({ timing: { renewBeforeMs: 60_000, renewMinMs: 30_000, renewRetryMs: 20, attachRetryMs: 20, subRetryMs: 20, retryMaxMs: 50 } }, gw)
  const log = c.log(T1)
  await log.failed.next()
  gw.refuseLogs.delete(T1)
  await pass(30)
  expect(gw.opens.log).toBe(2)
  expect(log.live).toBe(true)
})

test("a sub refused with retry no is not opened again", async () => {
  const gw = await gateway()
  gw.refuseSummaries.set("secret/**", "h7/gateway_not_granted")
  const { c } = await setup({ timing: { renewBeforeMs: 60_000, renewMinMs: 30_000, renewRetryMs: 20, attachRetryMs: 20, subRetryMs: 20, retryMaxMs: 50 } }, gw)
  const summary = c.summary("secret/**")
  await summary.failed.next()
  await pass(500)
  expect(gw.opens.summary).toBe(1)
})

test("a node removed with no thread while the client was away is gone after the resume", async () => {
  const { gw, c } = await setup()
  gw.set(T1, "Thread", "title", "first", T1)
  gw.set(`${T1}/agent/7`, "Agent", "status", "running", T1)
  const sub = c.tree("thread/**")
  await sub.ready
  gw.holdAttach = true
  await gw.drop()
  gw.remove(`${T1}/agent/7`, "Agent")
  gw.releaseAttach()
  await redial(c, gw)
  expect(sub.replica.node(`${T1}/agent/7`)).toBeUndefined()
  expect(sub.replica.node(T1)?.props.get("title")).toBe("first")
})

test("a grant that lives longer than setTimeout allows is not renewed in a loop", async () => {
  const gw = await gateway()
  gw.grantTtlMs = 30 * 24 * 3_600_000
  // setTimeout fires at once past 2^31-1 ms: no timer may ask for longer.
  let longest = 0
  clock.armed.connect((at) => {
    longest = Math.max(longest, at - clock.now())
  })
  await setup({}, gw)
  await pass(50)
  expect(longest).toBeLessThanOrEqual(MAX_TIMEOUT_MS)
  expect(gw.grants).toBe(0)
})
