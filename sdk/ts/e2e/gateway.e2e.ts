// Driven by server/gateway/tests/sdk_ts.rs: a real Plan 3 link to a real
// Plan 8 gateway. Lines on stdout are the protocol; see that file.
//
// TS to Rust: READY, APPEND <kind> <hex payload> (Rust appends to thread 1,
// wakes the replicator and answers OK), then PASS or FAIL <why>.

import { createInterface } from "node:readline"

import { create, toBinary } from "@bufbuild/protobuf"

import { H7Client } from "../src/client/client.js"
import { Address } from "../src/address.js"
import { H7Error } from "../src/errors.js"
import { toHex } from "../src/wire/keys.js"
import type { Conn } from "../src/wire/conn.js"
import type { WireConfig } from "../src/wire/config.js"
import { dialEndpoint } from "../src/node/endpoint.js"
import { loadClientSigner } from "../src/node/keyfile.js"
import { PromptOpenEventSchema } from "../src/gen/pb/h7/svc/tree_pb.js"

const env = (k: string) => {
  const v = process.env[k]
  if (!v) throw new Error(`${k} is not set`)
  return v
}

const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]()
const say = (line: string) => void process.stdout.write(`${line}\n`)

async function append(kind: string, payload: Uint8Array) {
  say(`APPEND ${kind} ${toHex(payload)}`)
  const r = await lines.next()
  if (r.value !== "OK") throw new Error(`expected OK, got ${r.value}`)
}

/** Waits up to 30 s (slow Windows runners) for `f`. */
async function until(what: string, f: () => boolean) {
  for (let i = 0; i < 3000; i++) {
    if (f()) return
    await Bun.sleep(10)
  }
  throw new Error(`timed out waiting for ${what}`)
}

/** Rejects when `p` takes longer than 30 s: a call must never hang across a reconnect. */
function within<T>(what: string, p: Promise<T>): Promise<T> {
  return Promise.race([p, Bun.sleep(30_000).then(() => Promise.reject(new Error(`timed out waiting for ${what}`)))])
}

/** A real tree.prompt_open entry, so the gateway's prompt desk opens the prompt (status open, a deadline). */
function promptOpen(id: string): Uint8Array {
  return toBinary(PromptOpenEventSchema, create(PromptOpenEventSchema, { id, question: "go on?", choices: ["yes"], timeoutMs: 3_600_000n }))
}

async function main() {
  const client = Address.parse(env("H7_E2E_CLIENT"))
  const thread = env("H7_E2E_THREAD")
  // Keeps each connection so the test can drop the live one (a forced reconnect).
  const conns: Conn[] = []
  const dial = async (endpoint: string, cfg: WireConfig) => {
    const conn = await dialEndpoint(endpoint, cfg)
    conns.push(conn)
    return conn
  }
  const c = await H7Client.connect({
    endpoint: env("H7_E2E_ENDPOINT"),
    client,
    signer: await loadClientSigner(env("H7_E2E_HOME"), "tui-1"),
    dial,
    wire: { redialInitialMs: 20, redialMaxMs: 200 },
  })
  if (c.info.client !== client.toString()) throw new Error(`attached as ${c.info.client}`)
  // Subscriptions resent from an old session would show here (Task 9 risks R2 and R7).
  const failures: string[] = []
  c.failures.connect((f) => failures.push(f.code))
  say("READY")

  const tree = c.tree("thread/**")
  await tree.ready
  await append("agent", new TextEncoder().encode("a1"))
  await until("agent a1 running", () => tree.replica.node(`${thread}/agent/a1`)?.props.get("status") === "running")

  const tokens = new Uint8Array(8)
  new DataView(tokens.buffer).setBigInt64(0, 5n, true)
  await append("usage", tokens)
  await until("tokens = 5", () => tree.replica.node(thread)?.props.get("tokens") === 5)

  const log = c.log(thread)
  const kinds: string[] = []
  log.batches.connect((b) => kinds.push(...b.entries.map((e) => e.kind)))
  await until("two log entries", () => kinds.length >= 2)
  if (kinds[0] !== "agent" || kinds[1] !== "usage") throw new Error(`log kinds ${kinds.join(",")}`)

  const summary = c.summary("thread/**", 50)
  await until("a summary", () => (summary.latest?.nodes ?? 0n) >= 2n)

  // A forced drop: the client redials, attaches again and resumes with the
  // marks it encoded (spec 6 catch-up, Plan 8 decision 2): deltas only, and
  // the log reopens from its head without repeating an entry.
  let dropped = false
  let fullAfterDrop = false
  tree.replica.changed.connect((ch) => {
    if (dropped && ch.full) fullAfterDrop = true
  })
  let reattached = 0
  c.attached.connect(() => reattached++)
  dropped = true
  await conns.at(-1)!.close()
  await until("attached again", () => reattached >= 1)
  if (conns.length < 2) throw new Error("the client did not dial again")
  await append("usage", tokens)
  await until("tokens = 10", () => tree.replica.node(thread)?.props.get("tokens") === 10)
  if (fullAfterDrop) throw new Error("the gateway sent a full tree after a resume with valid marks")
  await until("three log entries", () => kinds.length >= 3)
  if (kinds.join(",") !== "agent,usage,usage") throw new Error(`log after the resume: ${kinds.join(",")}`)

  // The function remote answer_prompt, framed by the TS side.
  await append("tree.prompt_open", promptOpen("p1"))
  await until("prompt p1 open", () => tree.replica.node(`${thread}/prompt/p1`)?.props.get("status") === "open")
  if ((await within("the answer to p1", c.answerPrompt(`${thread}/prompt/p1`, "yes"))) !== true) throw new Error("the first answer did not win")

  // A call in flight when the link drops (Task 9 risk R3): it resolves after
  // the reconnect or fails with a code, and never hangs.
  await append("tree.prompt_open", promptOpen("p2"))
  await until("prompt p2 open", () => tree.replica.node(`${thread}/prompt/p2`)?.props.get("status") === "open")
  const before = reattached
  const inFlight = c.answerPrompt(`${thread}/prompt/p2`, "yes")
  await conns.at(-1)!.close()
  try {
    const won = await within("the answer to p2 across a drop", inFlight)
    if (won !== true) throw new Error("the answer to p2 did not win")
  } catch (e) {
    if (!(e instanceof H7Error) || !e.code.startsWith("h7/")) throw e
  }
  await until("attached a third time", () => reattached > before)

  // The unreliable remote presence.
  const clients = c.tree("client/**")
  await clients.ready
  c.presence({ focus: thread, typing: true, name: "tui-1" })
  await until("our presence node", () => clients.replica.node(client.toString())?.props.get("focus") === thread)

  // A coded refusal.
  try {
    await c.transport.invoke("gateway", "nope", new Uint8Array())
    throw new Error("an unknown remote was answered")
  } catch (e) {
    if (!(e instanceof H7Error) || !e.code.startsWith("h7/")) throw e
  }

  const resent = failures.filter((f) => f === "h7/gateway_too_many_subs" || f === "h7/gateway_already_attached")
  if (resent.length > 0) throw new Error(`failures after a resume: ${resent.join(",")}`)
  await c.close()
  say("PASS")
}

main().then(
  () => process.exit(0),
  (e: Error) => {
    say(`FAIL ${String(e?.message ?? e).replace(/\n/g, " ")}`)
    process.exit(1)
  },
)
