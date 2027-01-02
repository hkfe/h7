// `@` sources in the composer (plugin API v3 23.3): against a fixture
// provider of tickets on the gateway, `@tic` lists the source before the
// files, `@tickets:` searches it, and Tab attaches the highlighted result
// as a chip and takes the `@` word out of the input.

import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import * as cx from "@h7/client/pb/h7/svc/context_pb"
import * as th from "@h7/client/pb/h7/svc/thread_pb"
import type { FakeGateway } from "@h7/client/testing"

import { key } from "../src/input/key"
import { frameText, screen } from "../src/ui/screen"
import { press, type as typeKeys, waitFor } from "./helpers"
import { sdkWorld, T1 } from "./sdk_fakes"

const worlds: { close: () => void }[] = []
afterEach(() => {
  for (const w of worlds.splice(0)) w.close()
})

/** The tickets provider: T-12 and T-40, searched by label. Records each call. */
function tickets(gw: FakeGateway, opts: { failFetch?: boolean } = {}) {
  const calls: string[] = []
  const rows = [
    { id: "T-12", label: "Login fails", detail: "open", keywords: [] },
    { id: "T-40", label: "Logout is slow", keywords: [] },
  ]
  gw.handle("context", "sources", () =>
    toBinary(cx.SourcesReplySchema, create(cx.SourcesReplySchema, { sources: [{ id: "jira.tickets", plugin: "jira", name: "tickets", doc: "Open tickets for this repo", kinds: ["text"] }] })),
  )
  gw.handle("context", "search", (args) => {
    const r = fromBinary(cx.SearchRequestSchema, args)
    calls.push(`search ${JSON.stringify(r.query)}`)
    const q = r.query.toLowerCase()
    return toBinary(cx.SearchReplySchema, create(cx.SearchReplySchema, { choices: rows.filter((c) => c.label.toLowerCase().includes(q)) }))
  })
  gw.handle("context", "fetch", (args) => {
    const r = fromBinary(cx.FetchRequestSchema, args)
    calls.push(`fetch ${r.id}`)
    if (opts.failFetch) throw Object.assign(new Error("jira.tickets failed: the tracker is down"), { code: "h7/context_failed" })
    return toBinary(cx.FetchReplySchema, create(cx.FetchReplySchema, { item: { source: r.source, id: r.id, kind: "text", title: `${r.id} Login fails`, text: "Steps: sign in", truncated: false } }))
  })
  gw.handle("1", "attach_context", (args) => {
    const r = fromBinary(th.AttachContextRequestSchema, args)
    calls.push(`attach ${r.title}`)
    gw.set(`${T1}/context/1`, "Context", "title", r.title, T1)
    gw.set(`${T1}/context/1`, "Context", "kind", r.kind, T1)
    gw.set(`${T1}/context/1`, "Context", "body", r.body, T1)
    return toBinary(th.AttachContextReplySchema, create(th.AttachContextReplySchema, { id: "1" }))
  })
  return calls
}

async function world(opts: { failFetch?: boolean } = {}) {
  const w = await sdkWorld()
  worlds.push(w)
  return { ...w, provider: tickets(w.gw, opts) }
}

/** Keys typed as the terminal gives them: the window then looks at what changed. */
function type(app: Awaited<ReturnType<typeof world>>["app"], text: string) {
  typeKeys(app, text)
  app.changed()
}

const frame = (w: Awaited<ReturnType<typeof world>>) => frameText(screen(w.app, 80, 24)).join("\n")

test("@ lists the plugins' sources first, and Tab completes one to @tickets:", async () => {
  const w = await world()
  type(w.app, "see @tic")
  await waitFor(() => w.app.atNames().length > 0, "the sources")
  expect(w.app.atNames().map((r) => r.put)).toEqual(["@tickets:"])
  expect(frame(w)).toContain("@tickets:  Open tickets for this repo")
  expect(frame(w)).toContain("1 source")
  press(w.app, "tab")
  expect(w.app.composer.text()).toBe("see @tickets:")
})

test("@tickets: searches the source and Tab attaches the highlighted result as a chip", async () => {
  const w = await world()
  type(w.app, "fix @")
  await waitFor(() => w.app.atNames().length > 0, "the sources")
  type(w.app, "tickets:log")
  await waitFor(() => w.app.atSearch()?.state.kind === "found", "the search")
  expect(frame(w)).toContain("Login fails  open")
  expect(frame(w)).toContain("Logout is slow")
  expect(frame(w)).toContain("2 results")
  // No file list over it: the word is a source's search.
  expect(w.app.mentions()).toBeUndefined()
  press(w.app, "down")
  press(w.app, "up")
  press(w.app, "tab")
  expect(w.app.composer.text()).toBe("fix ")
  await waitFor(() => w.app.chips().length === 1, "the chip")
  expect(w.app.chips()[0]!.title).toBe("T-12 Login fails")
  expect(w.provider).toContain("fetch T-12")
  expect(w.provider).toContain("attach T-12 Login fails")
  expect(frame(w)).toContain("T-12 Login fails")
})

test("Enter while the search runs sends nothing, and the list says so", async () => {
  const w = await world()
  // A line above, for Up to move to if the list let it go.
  type(w.app, "see")
  press(w.app, key("enter", { shift: true }))
  let answer: (() => void) | undefined
  w.gw.handle("context", "search", () => new Promise((resolve) => (answer = () => resolve(toBinary(cx.SearchReplySchema, create(cx.SearchReplySchema, { choices: [] }))))))
  type(w.app, "@")
  await waitFor(() => w.app.atNames().length > 0, "the sources")
  type(w.app, "tickets:x")
  await waitFor(() => answer !== undefined, "the search to be asked")
  expect(frame(w)).toContain("searching…")
  press(w.app, "enter")
  expect(w.app.composer.text()).toBe("see\n@tickets:x")
  // Up stays with the list: the cursor stays at the end of the word.
  press(w.app, "up")
  expect(w.app.composer.beforeCursor()).toBe("see\n@tickets:x")
  answer!()
  await waitFor(() => w.app.atSearch()?.state.kind === "found", "the answer")
  expect(w.calls.filter((c) => c.startsWith("send"))).toEqual([])
})

test("a search with no result says so; Esc closes the list", async () => {
  const w = await world()
  type(w.app, "@")
  await waitFor(() => w.app.atNames().length > 0, "the sources")
  type(w.app, "tickets:zzz")
  await waitFor(() => w.app.atSearch()?.state.kind === "found", "the search")
  expect(frame(w)).toContain("nothing found")
  press(w.app, "escape")
  expect(w.app.atSearch()).toBeUndefined()
  expect(w.calls.filter((c) => c.startsWith("send"))).toEqual([])
})

test("a failed fetch is a notice and attaches nothing", async () => {
  const w = await world({ failFetch: true })
  type(w.app, "@")
  await waitFor(() => w.app.atNames().length > 0, "the sources")
  type(w.app, "tickets:login")
  await waitFor(() => w.app.atSearch()?.state.kind === "found", "the search")
  press(w.app, "tab")
  await waitFor(() => JSON.stringify(w.app.transcript.items).includes("the tracker is down"), "the notice")
  expect(w.app.chips()).toEqual([])
  expect(w.provider.some((c) => c.startsWith("attach"))).toBe(false)
  // The word comes back, so the query need not be typed again.
  expect(w.app.composer.text()).toBe("@tickets:login")
})

test("without the context service @ stays a file list", async () => {
  const w = await sdkWorld()
  worlds.push(w)
  type(w.app, "@tickets:x")
  await Bun.sleep(20)
  expect(w.app.atNames()).toEqual([])
  expect(w.app.atSearch()).toBeUndefined()
})
