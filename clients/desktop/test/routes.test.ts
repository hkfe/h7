// What a chat runs on, as rows in it: played from the SDK's recorded logs
// (sdk/ts/test/fixtures/routes), as the TUI's tests are.

import { afterEach, expect, test } from "bun:test"
import { type DescMessage, fromJson, type JsonValue, toBinary } from "@bufbuild/protobuf"
import { modelSegment } from "@h7/client"
import { KINDS } from "@h7/client/gen"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { logDecoders } from "../src/connection/sdk/decode"
import { saidBefore } from "../src/connection/sdk/forked"
import { RouteRows } from "../src/connection/sdk/routes"
import { SdkServer } from "../src/connection/sdk/server"
import type { LogRecord, Ports } from "../src/connection/sdk/types"
import type { Event } from "../src/model"
import { App } from "../src/state/app"
import { copied, textOf } from "../src/ui/copy"
import { Transcript } from "../src/view/transcript"
import { drawn, nodes } from "./drawn"
import { waitFor } from "./helpers"
import { fakeClient, fakePorts, NODE, noNative, sdkGateway, T1 } from "./sdk_fakes"

const { BlockView } = await import("../src/ui/rows")

type Step = { log: { kind: string; event: JsonValue } } | { mark: string } | { set: unknown }

let end = () => {}
afterEach(() => {
  end()
  end = () => {}
})

const CATALOG = {
  providers: () => [["claude", "Claude"], ["codex", "Codex"]].map(([id, label]) => ({ id, label, accounts: [{ id: "k7fm2q9x", label: "Work" }] })),
  models: ({ provider }: { provider?: string } = {}) => [["claude", "opus", "Opus"], ["codex", "gpt-6.3", "GPT-6.3"]].flatMap(([of, id, label]) => (provider === undefined || of === provider ? [{ provider: of, id, label, default: false }] : [])),
} as unknown as ConstructorParameters<typeof RouteRows>[1]

const recorded = (name: string) => JSON.parse(readFileSync(join(import.meta.dir, "../../../sdk/ts/test/fixtures/routes", `${name}.json`), "utf8")) as Step[]
const payload = (kind: string, event: JsonValue) => {
  const schema = (KINDS as Record<string, { schema: DescMessage }>)[kind]!.schema
  return toBinary(schema, fromJson(schema, event))
}
const records = (steps: readonly Step[], thread = T1): LogRecord[] =>
  steps.flatMap((step) => ("log" in step ? [step.log] : [])).map(({ kind, event }, i) => ({ thread, seq: BigInt(i + 1), kind, actor: "", timeMs: 0n, payload: payload(kind, event) }))
const log = (kind: string, event: JsonValue): Step => ({ log: { kind: `thread.${kind}`, event } })

/** What a chat's rows say, top to bottom. */
const said = (transcript: Transcript) =>
  transcript.blocks().flatMap((block) =>
    block.items.map((item) => {
      if (item.kind === "route") return `${item.tone}: ${item.text}`
      if (item.kind === "assistant") return item.by === undefined ? item.text : `${item.by} | ${item.text}`
      return item.kind === "user" ? `> ${item.text}` : item.kind
    }),
  )

/** A chat as it is after `steps`. */
function played(steps: readonly Step[], live = false): Transcript {
  const rows = new RouteRows(T1, CATALOG)
  const decoders = logDecoders()
  const transcript = new Transcript()
  for (const record of records(steps)) for (const event of rows.add(record, decoders.decode(record))) transcript.apply(event, live ? 1 : undefined)
  return transcript
}
const until = (steps: readonly Step[], mark: string) => steps.slice(0, steps.findIndex((step) => "mark" in step && step.mark === mark))

test("a move is a row, what went along is under the message, and from then on answers say who wrote them", () => {
  const transcript = played(recorded("switch"))
  expect(said(transcript)).toEqual(["> one", "Claude, Opus | first", "> two", "tool", "route: Now on Codex, GPT-6.3", "> three", "seed: sent turns 1 to 2, about 950 tokens", "Codex, GPT-6.3 | second"])
})

test("while one agent wrote all of it, no answer says who", () => {
  expect(said(played(recorded("switch").slice(0, 5)))).toEqual(["> one", "first"])
})

test("a move that waits is the last row, whatever comes, until it is made", () => {
  const steps = recorded("pending")
  const waits = "pending: Next: Codex, GPT-6.3, after this turn"
  expect(said(played(until(steps, "waiting")))).toEqual(["> fix the build", waits])
  expect(said(played([...until(steps, "waiting"), log("text", { text: "Fixed.", origin: { backend: "claude", model: "opus" } })]))).toEqual(["> fix the build", "Fixed.", waits])
  expect(said(played(steps))).toEqual(["> fix the build", "Fixed.", "route: Now on Codex, GPT-6.3"])
})

test("one that was called off leaves no row", () => {
  const steps = [...until(recorded("pending"), "waiting"), log("route_requested", { route: { backend: "claude", model: "opus" }, by: "person" })]
  expect(said(played(steps))).toEqual(["> fix the build"])
})

test("a move to another account names it", () => {
  const steps = [log("created", { title: "t", backend: "claude", model: "opus", cwd: "/w" }), log("route_changed", { route: { backend: "claude", model: "opus", account: "k7fm2q9x" }, from: { backend: "claude", model: "opus" }, kind: "ROUTE_CHANGE_SESSION", by: "person" })]
  expect(said(played(steps))).toEqual(["route: Now on Claude, Opus (Work)"])
})

test("a summary is one row: nothing its turn says or does is in the chat, but what it asks is", () => {
  const steps = recorded("summary")
  const rows = said(played(steps))
  expect(rows).toContain("summary: Claude summarized turns 1 to 2 for Codex")
  expect(rows).not.toContain("tool")
  const running = played([...until(steps, "summarizing"), log("text", { text: "Goal: ship it.", origin: { backend: "claude" } })])
  expect(said(running)).toEqual(["> a", "A", "> b", "B", "> c", "C", "summary: Claude is summarizing the thread", "pending: Next: Codex, after this turn"])
  const rowsNow = new RouteRows(T1, CATALOG)
  const all = records(until(steps, "summarizing"))
  for (const record of all) rowsNow.add(record, [])
  expect(rowsNow.folding).toBe(true)
  const ask = { kind: "approval_needed", request_id: "r", tool: "Bash", input: {} } as Event
  expect(rowsNow.add({ ...all[0]!, seq: 99n, kind: "thread.approval_needed" }, [ask, { kind: "text", text: "x" }])).toEqual([ask])
})

test("names that come late, as the catalog does, are set right in the rows there are", () => {
  let known: unknown[] = []
  const late = { providers: () => (known.length ? CATALOG.providers() : []), models: (of?: object) => (known.length ? CATALOG.models(of) : []) } as typeof CATALOG
  const rows = new RouteRows(T1, late)
  const transcript = new Transcript()
  const take = (events: Event[]) => events.forEach((event) => transcript.apply(event))
  const all = records(recorded("switch"))
  for (const record of all.slice(0, -2)) take(rows.add(record, logDecoders().decode(record)))
  expect(said(transcript)).toContain("route: Now on codex, gpt-6.3")
  known = [1]
  take(rows.renamed())
  expect(rows.renamed()).toEqual([])
  for (const record of all.slice(-2)) take(rows.add(record, logDecoders().decode(record)))
  expect(said(transcript)).toEqual(said(played(recorded("switch"))))
})

test("two ids with one name are one writer", () => {
  const transcript = new Transcript()
  const text = (origin: string): Event => ({ kind: "text", text: origin, origin })
  for (const event of [text("claude"), text("claude|opus")]) transcript.apply(event)
  expect(said(transcript)).toEqual(["claude | claude", "claude|opus | claude|opus"])
  for (const id of ["claude", "claude|opus"]) transcript.apply({ kind: "origin", id, name: "Claude, Opus" })
  expect(said(transcript)).toEqual(["claude", "claude|opus"])
})

test("the rows have the same keys live and after a replay", () => {
  for (const name of ["switch", "pending", "summary"]) {
    const keys = (live: boolean) => played(recorded(name), live).blocks().map((block) => block.key)
    expect(keys(true)).toEqual(keys(false))
    expect(new Set(keys(true)).size).toBe(keys(true).length)
  }
})

test("a fork shows the moves of the chat it came from, but not the one that waits there", async () => {
  const from = "h7://you/laptop/thread/9"
  const before = async (steps: readonly Step[]) => {
    const ports = { entries: async () => records(steps, from) } as unknown as Ports
    const created = payload("thread.created", { title: "", backend: "claude", cwd: "/w", forkedFrom: from, fromSeq: "50" })
    const transcript = new Transcript()
    for (const event of await saidBefore(created, ports, logDecoders(), CATALOG)) transcript.apply(event)
    return said(transcript)
  }
  expect(await before(recorded("switch"))).toContain("route: Now on Codex, GPT-6.3")
  expect(await before(until(recorded("pending"), "waiting"))).toEqual(["> fix the build", "notice"])
})

test("drawn: the move, who wrote what, and a summary that opens; a copy has the same words", async () => {
  const { gw } = await sdkGateway(["one"])
  const server = new SdkServer(await fakeClient(gw), fakePorts([], gw), logDecoders())
  end = () => server.close()
  const app = new App(server, noNative)
  await app.enter()
  for (const [id, label, model, name] of [["claude", "Claude", "opus", "Opus"], ["codex", "Codex", "gpt-6.3", "GPT-6.3"]] as const) {
    const at = `${NODE}/catalog/main/provider/${id}`
    gw.set(at, "Provider", "label", label)
    gw.set(at, "Provider", "enabled", true)
    gw.set(`${at}/model/${modelSegment(model)}`, "Model", "id", model)
    gw.set(`${at}/model/${modelSegment(model)}`, "Model", "label", name)
  }
  await waitFor(() => server.catalog.models().length === 2 && app.threads.get(T1) !== undefined, "the chat and the models")
  await app.session.open({ session_id: T1, cwd: "/w", title: "one" })
  const steps = recorded("summary")
  const summary = steps.find((step) => "log" in step && step.log.kind === "thread.context_summary")!
  for (const step of [...recorded("switch"), summary]) if ("log" in step) gw.append(T1, step.log.kind, payload(step.log.kind, step.log.event))
  const page = app.session.page!
  await waitFor(() => said(page.transcript).some((row) => row.startsWith("summary: ")), "the summary")
  const html = () => page.transcript.blocks().map((block) => `<article>${drawn(() => BlockView({ app, page, block, asked: new Map() }))}</article>`).join("")
  const texts = () => copied(nodes(html())).split("\n").filter((line) => line !== "")
  expect(texts()).toEqual(expect.arrayContaining(["Claude, Opus", "first", "Now on Codex, GPT-6.3", "sent turns 1 to 2, about 950 tokens", "Codex, GPT-6.3", "second"]))
  expect(textOf(page.transcript.blocks(), page)).toBe(copied(nodes(html())))
  expect(texts()).not.toContain("Goal: ship it.")
  page.toggle(page.transcript.blocks().at(-1)!.key)
  expect(texts()).toContain("Goal: ship it.")
  expect(textOf(page.transcript.blocks(), page)).toBe(copied(nodes(html())))
})
