// Thread routes in the window (routes spec 11, plan (b) B10): the SDK's
// TranscriptReducer gives the route, seed, summary and pending rows and
// the route that wrote each answer; the TUI draws them. The fixtures are
// the SDK's recorded logs, read from sdk/ts/test/fixtures/routes.

import { afterEach, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { type DescMessage, fromJson, type JsonValue, toBinary } from "@bufbuild/protobuf"
import { modelSegment } from "@h7/client"
import { KINDS } from "@h7/client/gen"
import { RouteSchema } from "@h7/client/pb/h7/svc/thread_pb"
import { FakeGateway } from "@h7/client/testing"

import { logDecoders } from "../src/connection/sdk/decode"
import { SdkServer } from "../src/connection/sdk/server"
import { App } from "../src/state/app"
import { pickerBox } from "../src/ui/picker"
import { plain } from "../src/view/text"
import { changedUntil, waitFor } from "./helpers"
import { fakeClient, fakePorts, NODE, T1 } from "./sdk_fakes"

type Step = { log: { kind: string; event: JsonValue } } | { set: [string, string, string, JsonValue] } | { mark: string }

const CATALOG = `${NODE}/catalog/main`

const closers: (() => void)[] = []
afterEach(() => {
  for (const c of closers.splice(0)) c()
})

function fixture(name: string): Step[] {
  return JSON.parse(readFileSync(join(import.meta.dir, "..", "..", "..", "sdk", "ts", "test", "fixtures", "routes", `${name}.json`), "utf8")) as Step[]
}

/** A log entry's payload, from its event as JSON. */
function payload(kind: string, event: JsonValue): Uint8Array {
  const schema = (KINDS as Record<string, { schema: DescMessage }>)[kind]!.schema
  return toBinary(schema, fromJson(schema, event))
}

/** A prop as the tree holds it: a Route as its bytes. */
function prop(v: JsonValue): unknown {
  if (v !== null && typeof v === "object" && !Array.isArray(v) && "route" in v) return toBinary(RouteSchema, fromJson(RouteSchema, v.route as JsonValue))
  return v ?? undefined
}

/** Claude (Opus) and Codex (GPT-6.3) in the catalog, as the server lists them. */
function catalog(gw: FakeGateway) {
  for (const [provider, label, id, model] of [
    ["claude", "Claude", "opus", "Opus"],
    ["codex", "Codex", "gpt-6.3", "GPT-6.3"],
  ] as const) {
    const at = `${CATALOG}/provider/${provider}`
    gw.set(at, "Provider", "label", label)
    gw.set(at, "Provider", "enabled", true)
    gw.set(`${at}/model/${modelSegment(id)}`, "Model", "id", id)
    gw.set(`${at}/model/${modelSegment(id)}`, "Model", "label", model)
  }
  gw.set(`${T1}/selection/current`, "Selection", "provider", "claude", T1)
  gw.set(`${T1}/selection/current`, "Selection", "model", "opus", T1)
}

/** An App over SdkServer with the real log decoders, a chat open on T1. */
async function world() {
  const gw = await FakeGateway.create(NODE)
  catalog(gw)
  const client = await fakeClient(gw)
  const calls: string[] = []
  const server = new SdkServer(client, fakePorts(calls), logDecoders())
  closers.push(() => server.close())
  const app = new App(server, { cwd: "/w", version: "0.6.0", now: () => 1_000_000, clipboard: async () => undefined, clipboardText: async () => undefined })
  await app.open()
  await waitFor(() => server.catalog.models().length === 2, "the catalog")
  /**
   * Plays a fixture's steps. At a mark named in `ready` it waits until
   * that holds (the window has what came before it), then calls `at`.
   */
  const play = async (steps: Step[], ready: Record<string, () => boolean> = {}, at: (mark: string) => void = () => {}) => {
    for (const s of steps) {
      if ("log" in s) gw.append(T1, s.log.kind, payload(s.log.kind, s.log.event))
      else if ("set" in s) gw.set(s.set[0], s.set[1], s.set[2], prop(s.set[3]) as never, T1)
      else {
        const until = ready[s.mark]
        if (until) await waitFor(until, `the window at ${s.mark}`)
        at(s.mark)
      }
    }
  }
  return { gw, server, app, play, calls }
}

/** The chat's route rows and answers, top to bottom, as the window has them. */
function shown(app: App): string[] {
  return app.transcript.items.flatMap((item) => {
    if (item.kind === "route") return [`${item.tone}: ${item.text}`]
    if (item.kind === "assistant") return [`${item.origin ?? ""} | ${item.text}`]
    if (item.kind === "user") return [`> ${item.text}`]
    return []
  })
}

/** The chat drawn, as plain text. */
const drawn = (app: App) => app.transcript.rows(80).lines.map((l) => plain(l))

test("a recorded switch draws the route row and the seed line, and no origin label the row already says", async () => {
  const w = await world()
  await w.play(fixture("switch"))
  await changedUntil(w.app, () => shown(w.app).some((s) => s.includes("second")))
  expect(shown(w.app)).toEqual([
    "> one",
    "Claude, Opus | first",
    "> two",
    "route: Now on Codex, GPT-6.3",
    "> three",
    "seed: sent turns 1 to 2, about 950 tokens",
    "Codex, GPT-6.3 | second",
  ])
  // The route row says the thread moved: the answers name no route over
  // them, so the switch is one line.
  const lines = drawn(w.app)
  expect(lines.filter((l) => l.includes("Claude, Opus"))).toEqual([])
  expect(lines.filter((l) => l.includes("Codex, GPT-6.3"))).toEqual([expect.stringContaining("Now on Codex, GPT-6.3")])
})

test("an old thread's swap, with no route row, names the new route over its first answer only", async () => {
  const w = await world()
  await w.play(fixture("old_swap"))
  await waitFor(() => shown(w.app).some((s) => s.includes("from codex")), "the second answer")
  const lines = drawn(w.app)
  const at = (text: string) => lines.findIndex((l) => l.includes(text))
  expect(lines[at("• from codex") - 1]).toContain("Codex, gpt-5.1")
  expect(lines.some((l) => l.includes("Claude, Opus"))).toBe(false)
})

test("an old thread's swap and model change give its answers their origins", async () => {
  const w = await world()
  await w.play(fixture("old_swap"))
  await waitFor(() => shown(w.app).some((s) => s.includes("from codex")), "the second answer")
  expect(shown(w.app)).toEqual(["> one", "Claude, Opus | from claude", "> two", "Codex, gpt-5.1 | from codex"])
})

test("a pending route shows last until it applies", async () => {
  const w = await world()
  const seen: Record<string, string[]> = {}
  const has = (row: string) => () => shown(w.app).includes(row)
  await w.play(fixture("pending"), { waiting: has("pending: Next: Codex, GPT-6.3, after this turn"), applied: has("route: Now on Codex, GPT-6.3") }, (mark) => (seen[mark] = shown(w.app)))
  expect(seen.waiting).toEqual(["> fix the build", "pending: Next: Codex, GPT-6.3, after this turn"])
  expect(shown(w.app)).toEqual(["> fix the build", "Claude, Opus | Fixed.", "route: Now on Codex, GPT-6.3"])
})

test("a summary turn folds into one row that opens to the summary", async () => {
  const w = await world()
  await w.play(fixture("summary"))
  await waitFor(() => shown(w.app).includes("> d"), "the message after the move")
  const rows = shown(w.app)
  expect(rows.filter((r) => r.startsWith("summary:"))).toEqual(["summary: Claude summarized turns 1 to 2 for Codex"])
  // The summary turn's own tool is not drawn again.
  expect(w.app.transcript.items.some((i) => i.kind === "tool" && i.tool.id === "s1")).toBe(false)
  const i = w.app.transcript.items.findIndex((it) => it.kind === "route" && it.tone === "summary")
  expect(drawn(w.app).join("\n")).not.toContain("Goal: ship it.")
  expect(w.app.transcript.rows(80, { expanded: (n) => n === i }).lines.map((l) => plain(l)).join("\n")).toContain("Goal: ship it.")
})

test("the model picker lists the models of two providers in one list, the applied and pending routes marked", async () => {
  const w = await world()
  await w.play(fixture("pending").slice(0, 11))
  await waitFor(() => w.server.threadRow(T1)?.pendingRoute?.backend === "codex", "the pending route")
  w.app.runAction("actions.pick_model")
  const state = w.app.picker
  expect(state?.kind).toBe("option")
  if (state?.kind !== "option") return
  const box = pickerBox(state, "/w", 80).map((l) => plain(l))
  const opus = box.find((l) => l.includes("Opus"))!
  const gpt = box.find((l) => l.includes("GPT-6.3"))!
  expect(opus).toContain("Claude")
  expect(opus).toContain("✓")
  expect(gpt).toContain("Codex")
  expect(gpt).toContain("next")
})

test("the backend picker lists the catalog's agents, and a pick moves the thread with catalog.select", async () => {
  const w = await world()
  await w.play(fixture("pending").slice(0, 11))
  await waitFor(() => w.server.threadRow(T1)?.pendingRoute?.backend === "codex", "the pending route")
  const ui: { id: string; options: unknown }[] = []
  w.server.onUi((m) => m.piece.kind === "pick" && ui.push({ id: m.ui_id, options: m.piece.options }))
  w.server.openBackends(T1)
  expect(ui[0]!.options).toEqual([
    { label: "Claude", description: "this thread runs on it", current: true },
    { label: "Codex", description: "next, after this turn" },
  ])
  await w.server.request({ type: "ui.reply", ui_id: ui[0]!.id, value: 1 })
  expect(w.calls.filter((c) => c.startsWith("select"))).toEqual([`select ${T1} {"thread":"${T1}","provider":"codex","options":{}}`])
})
