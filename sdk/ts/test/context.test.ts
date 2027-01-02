// `@` sources (plugin API v3 23.3) over the wire: the context calls go to
// svc/context, a pick fetches the item and attaches it at the thread's own
// address, and ContextComposer completes, searches and attaches through them.

import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { Address, attachFromContext, contextCalls, ContextComposer, contextSources, fullAddressOf, H7Client, H7Error, newSeed, searchContext, signerFromSeed } from "@h7/client"
import * as cx from "@h7/client/pb/h7/svc/context_pb"
import * as th from "@h7/client/pb/h7/svc/thread_pb"
import { FakeGateway } from "@h7/client/testing"

const NODE = Address.parse("h7://you/laptop")
const T1 = "h7://you/laptop/thread/1"

const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

async function setup() {
  const gw = await FakeGateway.create(NODE)
  const c = await H7Client.connect({ endpoint: "mem:", client: NODE.child("client", "tui-1"), signer: await signerFromSeed(newSeed()), dial: gw.dial, addressOf: fullAddressOf(NODE) })
  open.push(c)
  return { gw, t: c.transport }
}

const TICKETS = { id: "jira.tickets", plugin: "jira", name: "tickets", doc: "Open tickets for this repo", modelDoc: "", kinds: ["text"] }

/** A provider of tickets: T-12 and T-40, searched by label. Records each call. */
function tickets(gw: FakeGateway) {
  const calls: string[] = []
  const rows = [
    { id: "T-12", label: "Login fails", keywords: [] },
    { id: "T-40", label: "Logout is slow", keywords: [] },
  ]
  gw.handle("context", "sources", (args) => {
    calls.push(`sources ${fromBinary(cx.SourcesRequestSchema, args).thread}`)
    return toBinary(cx.SourcesReplySchema, create(cx.SourcesReplySchema, { sources: [TICKETS] }))
  })
  gw.handle("context", "search", (args) => {
    const r = fromBinary(cx.SearchRequestSchema, args)
    calls.push(`search ${r.source} ${JSON.stringify(r.query)}`)
    const q = r.query.toLowerCase()
    return toBinary(cx.SearchReplySchema, create(cx.SearchReplySchema, { choices: rows.filter((c) => c.label.toLowerCase().includes(q)) }))
  })
  gw.handle("context", "fetch", (args) => {
    const r = fromBinary(cx.FetchRequestSchema, args)
    calls.push(`fetch ${r.source} ${r.id}`)
    if (r.id !== "T-12") throw Object.assign(new Error(`jira.tickets failed: no ticket ${r.id}`), { code: "h7/context_failed" })
    return toBinary(cx.FetchReplySchema, create(cx.FetchReplySchema, { item: { source: r.source, id: r.id, kind: "text", title: "T-12 Login fails", text: "Steps: open the app", truncated: false } }))
  })
  gw.handle("1", "attach_context", (args) => {
    const r = fromBinary(th.AttachContextRequestSchema, args)
    calls.push(`attach ${r.title} ${r.kind} ${JSON.stringify(r.body)}`)
    return toBinary(th.AttachContextReplySchema, create(th.AttachContextReplySchema, { id: "7" }))
  })
  return calls
}

test("the context calls go to the context service with the thread", async () => {
  const { gw, t } = await setup()
  const calls = tickets(gw)
  expect((await contextSources(t, T1)).map((s) => s.id)).toEqual(["jira.tickets"])
  expect((await searchContext(t, T1, "jira.tickets", "login")).map((c) => c.id)).toEqual(["T-12"])
  expect(calls).toEqual([`sources ${T1}`, 'search jira.tickets "login"'])
})

test("a pick fetches the item and attaches it at the thread's own address", async () => {
  const { gw, t } = await setup()
  const calls = tickets(gw)
  expect(await attachFromContext(t, T1, "jira.tickets", "T-12")).toBe("7")
  expect(calls).toEqual(["fetch jira.tickets T-12", 'attach T-12 Login fails text "Steps: open the app"'])
})

test("a failed fetch rejects with the server's error and attaches nothing", async () => {
  const { gw, t } = await setup()
  const calls = tickets(gw)
  const e = await attachFromContext(t, T1, "jira.tickets", "T-99").catch((x: unknown) => x)
  expect(e).toBeInstanceOf(H7Error)
  expect((e as H7Error).code).toBe("h7/context_failed")
  expect(calls).toEqual(["fetch jira.tickets T-99"])
})

test("the composer completes @tickets: from the sources, searches it, and attaches a pick", async () => {
  const { gw, t } = await setup()
  const calls = tickets(gw)
  let changes = 0
  const compose = new ContextComposer(contextCalls(t), T1, () => changes++)
  expect(compose.at("see @tic")).toBeUndefined()
  await compose.load()
  const names = compose.at("see @tic")
  expect(names?.kind === "sources" ? names.rows.map((r) => r.put) : []).toEqual(["@tickets:"])
  const at = compose.at("see @tickets:log")
  if (at?.kind !== "search") throw new Error("not a search")
  expect(compose.results(at)).toBeUndefined()
  const found = await compose.search(at)
  expect(found.kind === "found" ? found.choices.map((c) => c.label) : []).toEqual(["Login fails", "Logout is slow"])
  expect(compose.results(at)).toBe(found)
  // The same search again asks nothing.
  await compose.search(at)
  expect(await compose.pick(at.source, { id: "T-12" })).toBe("7")
  expect(calls).toEqual([`sources ${T1}`, 'search jira.tickets "log"', "fetch jira.tickets T-12", 'attach T-12 Login fails text "Steps: open the app"'])
  expect(changes).toBe(2)
})

test("a server without the context service leaves no sources", async () => {
  const { t } = await setup()
  const compose = new ContextComposer(contextCalls(t), T1)
  expect(await compose.load()).toEqual([])
  expect(compose.at("@tickets:x")).toBeUndefined()
})

test("a failed search keeps the server's error", async () => {
  const { gw, t } = await setup()
  tickets(gw)
  gw.handle("context", "search", () => {
    throw Object.assign(new Error("jira.tickets took longer than 1000 ms"), { code: "h7/context_timeout" })
  })
  const compose = new ContextComposer(contextCalls(t), T1)
  await compose.load()
  const at = compose.at("@tickets:x")
  if (at?.kind !== "search") throw new Error("not a search")
  const got = await compose.search(at)
  expect(got.kind === "failed" ? got.error.code : got.kind).toBe("h7/context_timeout")
})
