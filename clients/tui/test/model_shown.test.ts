// The thread's model from the moment it opens: a thread nobody picked for
// has no selection node, so the status line and the home screen name what
// its route runs on (the provider's default model when the route names
// none). A pick's selection wins once there is one.

import { afterEach, expect, test } from "bun:test"

import { type DescMessage, fromJson, type JsonValue, toBinary } from "@bufbuild/protobuf"
import { type DecodedOption, type ModelEntry, OptionKind } from "@h7/client"
import { KINDS } from "@h7/client/gen"
import { RouteSchema } from "@h7/client/pb/h7/svc/thread_pb"
import { FakeGateway } from "@h7/client/testing"

import { logDecoders } from "../src/connection/sdk/decode"
import { SdkServer } from "../src/connection/sdk/server"
import { App, routeLabels } from "../src/state/app"
import { statusLine } from "../src/ui/chrome"
import { frameText, screen } from "../src/ui/screen"
import { plain } from "../src/view/text"
import { waitFor } from "./helpers"
import { fakeClient, fakePorts, NODE, T1 } from "./sdk_fakes"

const CLAUDE = `${NODE}/catalog/main/provider/claude`

const closers: (() => void)[] = []
afterEach(() => {
  for (const c of closers.splice(0)) c()
})

function payload(kind: string, event: JsonValue): Uint8Array {
  const schema = (KINDS as Record<string, { schema: DescMessage }>)[kind]!.schema
  return toBinary(schema, fromJson(schema, event))
}

const route = (r: JsonValue) => toBinary(RouteSchema, fromJson(RouteSchema, r)) as never

/** Claude with a default model and Opus; thread T1 on Claude's default, with no selection node. */
async function world(threadRoute: JsonValue = { backend: "claude" }) {
  const gw = await FakeGateway.create(NODE)
  gw.set(CLAUDE, "Provider", "label", "Claude")
  gw.set(CLAUDE, "Provider", "enabled", true)
  gw.set(`${CLAUDE}/model/default`, "Model", "id", "default")
  gw.set(`${CLAUDE}/model/default`, "Model", "label", "Default")
  gw.set(`${CLAUDE}/model/default`, "Model", "default", true)
  gw.set(`${CLAUDE}/model/opus`, "Model", "id", "opus")
  gw.set(`${CLAUDE}/model/opus`, "Model", "label", "Opus")
  gw.set(T1, "Thread", "backend", "claude", T1)
  gw.set(T1, "Thread", "route", route(threadRoute), T1)
  const client = await fakeClient(gw)
  const server = new SdkServer(client, fakePorts([]), logDecoders())
  closers.push(() => server.close())
  const app = new App(server, { cwd: "/w", version: "0.6.1", now: () => 1_000_000, clipboard: async () => undefined, clipboardText: async () => undefined })
  await app.open()
  await waitFor(() => server.catalog.models().length === 2, "the catalog")
  /** The server's side of a pick of Opus: the thread's model and route, its selection, and the log's route change. */
  const switchToOpus = () => {
    gw.set(T1, "Thread", "model", "opus", T1)
    gw.set(T1, "Thread", "route", route({ backend: "claude", model: "opus" }), T1)
    gw.set(`${T1}/selection/current`, "Selection", "provider", "claude", T1)
    gw.set(`${T1}/selection/current`, "Selection", "model", "opus", T1)
    gw.append(T1, "thread.route_changed", payload("thread.route_changed", { route: { backend: "claude", model: "opus" }, from: { backend: "claude" }, kind: "ROUTE_CHANGE_MODEL", by: "person" }))
  }
  const say = (text: string) => {
    gw.append(T1, "thread.user_message", payload("thread.user_message", { text, images: 0 }))
    gw.append(T1, "thread.turn_ended", payload("thread.turn_ended", { status: "TURN_STATUS_COMPLETED" }))
  }
  return { gw, app, switchToOpus, say }
}

const status = (app: App) => plain(statusLine(app, 100))

test("a new thread names its provider's default model before any pick", async () => {
  const { app } = await world()
  expect(app.selectionLabels().model).toBe("Default")
  expect(status(app)).toContain("Default")
  // The home screen's line under the wordmark names it too.
  expect(frameText(screen(app, 100, 30)).some((l) => l.includes("v0.6.1") && l.includes("Default"))).toBe(true)
})

test("a thread whose route names a model shows that model", async () => {
  const { app } = await world({ backend: "claude", model: "opus" })
  expect(status(app)).toContain("Opus")
})

test("a pick's selection wins over the route", async () => {
  const { app, switchToOpus } = await world()
  switchToOpus()
  await waitFor(() => app.selectionLabels().model === "Opus", "the selection")
  expect(status(app)).toContain("Opus")
  expect(status(app)).not.toContain("Default")
})

test("a switch after a message is drawn at the end of the chat", async () => {
  const { app, switchToOpus, say } = await world()
  say("one")
  await waitFor(() => app.transcript.items.some((i) => i.kind === "user"), "the message")
  expect(app.isHome()).toBe(false)
  switchToOpus()
  await waitFor(() => app.transcript.items.some((i) => i.kind === "route"), "the route row")
  expect(app.transcript.items.at(-1)).toMatchObject({ kind: "route", text: "Now on Claude, Opus" })
})

test("routeLabels gives the model's label and each choice option's default", () => {
  const effort = { id: "effort", kind: OptionKind.CHOICE, default: "high", choices: [{ value: "low", label: "low" }, { value: "high", label: "high" }] } as unknown as DecodedOption
  const models = [
    { id: "default", provider: "claude", label: "Default", default: true, options: [effort] },
    { id: "opus", provider: "claude", label: "Opus", default: false, options: [] },
  ] as unknown as ModelEntry[]
  expect(routeLabels(models, { backend: "claude" })).toEqual({ model: "Default", options: { effort: "high" } })
  expect(routeLabels(models, { backend: "claude", model: "opus" })).toEqual({ model: "Opus", options: {} })
  expect(routeLabels(models, { backend: "codex" })).toEqual({ options: {} })
  expect(routeLabels(models, undefined)).toEqual({ options: {} })
})
