// The model, the effort and the mode (state/models.ts, state/asks.ts):
// the lists are the catalog's, as the server wrote them, and a choice is
// catalog.select. An App over the page's link over the SDK's FakeGateway.

import { afterEach, expect, test } from "bun:test"
import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { FakeGateway } from "@h7/client/testing"

import { SdkServer } from "../src/connection/sdk/server"
import { App } from "../src/state/app"
import { routeOf } from "../src/state/complete"
import { agentRows, pickAgent, pickModel, effortTyped, modelTyped, pickEffort } from "../src/state/models"
import { waitFor } from "./helpers"
import { decoders, fakeClient, fakePorts, NODE, noNative, T1 } from "./sdk_fakes"

const CATALOG = `${NODE}/catalog/main`
const CLAUDE = `${CATALOG}/provider/claude`

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

const option = (o: MessageInitShape<typeof OptionSchema>) => toBinary(OptionSchema, create(OptionSchema, { enabled: true, source: "builtin", kind: OptionKind.CHOICE, ...o }))
const choices = (...values: string[]) => values.map((value) => ({ value, label: value.toUpperCase(), help: `${value} help` }))

/** A thread on opus, whose model has an effort and a mode Option; sonnet has none. */
async function world(selected: Record<string, string> | undefined = {}, runs: Record<string, string> = {}) {
  const gw = await FakeGateway.create(NODE)
  gw.set(T1, "Thread", "title", "one", T1)
  gw.set(CLAUDE, "Provider", "label", "Claude")
  gw.set(CLAUDE, "Provider", "enabled", true)
  const model = (id: string, order: number, props: Record<string, unknown>) => {
    for (const [prop, value] of Object.entries({ label: id.toUpperCase(), help: `${id} help`, order, default: false, options: [], ...props })) gw.set(`${CLAUDE}/model/${id}`, "Model", prop, value as never)
  }
  model("opus", 0, {
    options: [
      option({ id: "effort", label: "Effort", choices: choices("low", "high", "max"), default: "high" }),
      option({ id: "mode", label: "Mode", choices: choices("default", "plan", "bypassPermissions"), default: "default" }),
    ],
  })
  model("sonnet", 1, {})
  model("secret", 2, { hidden: true })
  for (const [prop, value] of Object.entries(runs)) gw.set(T1, "Thread", prop, value, T1)
  if (selected) {
    gw.set(`${T1}/selection/current`, "Selection", "provider", "claude", T1)
    gw.set(`${T1}/selection/current`, "Selection", "model", "opus", T1)
    gw.set(`${T1}/selection/current`, "Selection", "options", selected, T1)
  }
  const client = await fakeClient(gw)
  const calls: string[] = []
  const server = new SdkServer(client, fakePorts(calls), decoders)
  closers.push(() => server.close())
  const app = new App(server, noNative)
  await app.enter()
  await waitFor(() => app.threads.get(T1) !== undefined, "the thread listed")
  await app.session.open({ session_id: T1, cwd: "/work", title: "one" })
  await waitFor(() => server.catalog.selection(T1)?.model === "opus", "the catalog")
  // What the window asked of the catalog: the opening of the thread is no pick.
  const selects = () => calls.filter((call) => call.startsWith("select "))
  return { gw, app, selects, calls }
}

const shown = (app: App) => app.models.list

test("the list of models is the catalog's, in its order, none hidden; the thread's is selected", async () => {
  const { app } = await world()
  pickModel(app)
  const list = shown(app)!
  expect(list.title).toBe("model")
  expect(list.rows.map((row) => row.id)).toEqual(["claude/opus", "claude/sonnet"])
  expect(list.rows[list.at]!.id).toBe("claude/opus")
})

test("a model chosen is catalog.select; its efforts follow, and the effort chosen is catalog.select too", async () => {
  const { app, selects } = await world({ effort: "low" })
  pickModel(app)
  await app.models.choose("claude/opus")
  // The agent is not named, as it stays: the server keeps it, and its account.
  expect(selects()).toEqual([`select ${T1} ${JSON.stringify({ thread: T1, model: "opus", options: {} })}`])
  const efforts = shown(app)!
  expect(efforts.title).toBe("effort")
  expect(efforts.rows.map((row) => row.id)).toEqual(["low", "high", "max"])
  // The thread's own, not the default.
  expect(efforts.rows[efforts.at]!.id).toBe("low")
  await app.models.choose("max")
  expect(selects().at(-1)).toBe(`select ${T1} ${JSON.stringify({ thread: T1, options: { effort: "max" } })}`)
  expect(app.models.list).toBeUndefined()
})

test("a model with no effort Option closes the list once chosen", async () => {
  const { app, selects } = await world()
  pickModel(app)
  await app.models.choose("claude/sonnet")
  expect(selects()).toHaveLength(1)
  expect(app.models.list).toBeUndefined()
})

const key = (key: string, extra: object = {}) => ({ key, code: "", ctrlKey: false, metaKey: false, altKey: false, repeat: false, isComposing: false, ...extra })

test("the keys move in the list and stop at its ends; a letter goes nowhere else, a shortcut is the window's", async () => {
  const { app } = await world()
  pickModel(app)
  const at = (name: string) => (expect(app.models.key(key(name))).toBe(true), shown(app)!.at)
  expect(["ArrowDown", "ArrowDown", "k", "k", "j", "Home", "End", "PageUp", "PageDown"].map(at)).toEqual([1, 1, 0, 0, 1, 0, 1, 0, 1])
  expect(at("x")).toBe(1)
  expect(app.models.key(key("Tab"))).toBe(false)
  expect(app.models.key(key("p", { ctrlKey: true }))).toBe(false)
  expect(app.models.key(key("Enter", { isComposing: true }))).toBe(false)
  expect(app.models.key(key("Escape"))).toBe(true)
  expect(shown(app)).toBeUndefined()
  // Closed, it takes none.
  expect(app.models.key(key("ArrowDown"))).toBe(false)
})

test("Enter and a digit choose, also where digits need shift; held down they choose once", async () => {
  const { app, selects } = await world()
  pickModel(app)
  for (const held of ["Enter", "1"]) expect(app.models.key(key(held, { repeat: true }))).toBe(true)
  expect(app.models.key(key("9"))).toBe(true)
  expect(selects()).toEqual([])
  app.models.key(key("Enter"))
  await waitFor(() => shown(app)?.title === "effort", "the efforts")
  expect(selects()).toHaveLength(1)
  app.models.key(key("\u00e9", { code: "Digit2" }))
  await waitFor(() => shown(app) === undefined, "the list closed")
  expect(selects().at(-1)).toBe(`select ${T1} ${JSON.stringify({ thread: T1, options: { effort: "high" } })}`)
})

test("while a choice is on its way no other is made and the row stays; Esc then opens no efforts", async () => {
  const { app } = await world()
  const server = app.link as SdkServer
  const answer = Promise.withResolvers<void>()
  let asked = 0
  server.select = () => (asked++, answer.promise)
  pickModel(app)
  const chosen = app.models.choose("claude/opus")
  app.models.key(key("ArrowDown"))
  app.models.key(key("Enter"))
  app.models.key(key("2"))
  expect([asked, shown(app)!.at]).toEqual([1, 0])
  app.models.key(key("Escape"))
  answer.resolve()
  await chosen
  expect(shown(app)).toBeUndefined()
})

test("the list closes with the thread it is of: another one opened, a subagent's page, a lost link", async () => {
  const { app } = await world()
  pickModel(app)
  app.newThread("/work")
  expect(shown(app)).toBeUndefined()
  await app.session.open({ session_id: T1, cwd: "/work", title: "one" })
  pickModel(app)
  app.session.viewing = "agent"
  app.session.watch.changed()
  expect(shown(app)).toBeUndefined()
  app.session.viewing = undefined
  pickModel(app)
  expect(shown(app)?.title).toBe("model")
  ;(app as unknown as { lost(): void }).lost()
  expect(shown(app)).toBeUndefined()
})

test("a choice the server refuses is told, and the list stays to choose again", async () => {
  const { app } = await world()
  ;(app.link as SdkServer).select = async () => {
    throw new Error("no such model")
  }
  pickModel(app)
  await app.models.choose("claude/sonnet")
  expect(app.tells.now?.text).toBe("Could not set the model: no such model")
  expect(shown(app)?.title).toBe("model")
  // And it can be chosen again.
  app.tells.clear?.()
  await app.models.choose("claude/opus")
  expect(app.tells.now?.text).toBe("Could not set the model: no such model")
})

test("the modes are the model's mode Option, never the one without approvals; one chosen is catalog.select", async () => {
  const { app, selects } = await world({ mode: "plan" })
  expect(app.asks.modes()).toEqual({
    current: "plan",
    choices: [
      { value: "default", label: "DEFAULT", help: "default help", asks: false },
      { value: "plan", label: "PLAN", help: "plan help", asks: false },
    ],
  })
  app.asks.setMode("bypassPermissions")
  app.asks.setMode("plan")
  expect(selects()).toEqual([])
  app.asks.setMode("default")
  await waitFor(() => app.asks.mode.stage === "open", "the reply")
  expect(selects()).toEqual([`select ${T1} ${JSON.stringify({ thread: T1, options: { mode: "default" } })}`])
  expect(app.asks.mode.said).toBeUndefined()
})

/** The default of `world`'s argument stands for `undefined`: a new chat, which nothing was picked for. */
const NEW = null as unknown as undefined

test("a new chat, which has no Selection yet, lists its agent's modes and efforts, and its first pick names its agent and model", async () => {
  const { app, selects } = await world(NEW, { backend: "claude", model: "opus", mode: "plan" })
  expect(app.asks.modes()).toMatchObject({ current: "plan", choices: [{ value: "default" }, { value: "plan" }] })
  app.asks.setMode("default")
  await waitFor(() => app.asks.mode.stage === "open", "the reply")
  expect(app.asks.mode.said).toBeUndefined()
  expect(selects()).toEqual([`select ${T1} ${JSON.stringify({ thread: T1, options: { mode: "default" }, provider: "claude", model: "opus" })}`])
})

test("a new chat whose model the catalog does not list marks its agent's first one, and a pick of a model names the agent", async () => {
  const { app, selects } = await world(NEW, { backend: "claude" })
  expect((app.link as SdkServer).catalog.selection(T1)).toEqual({ provider: "claude", model: "opus", options: {} })
  await app.link.select(T1, { model: "sonnet", options: {} })
  expect(selects()).toEqual([`select ${T1} ${JSON.stringify({ thread: T1, model: "sonnet", options: {}, provider: "claude" })}`])
})

test("a model with no mode Option lists no modes", async () => {
  const { app, gw } = await world()
  gw.set(`${T1}/selection/current`, "Selection", "model", "sonnet", T1)
  await waitFor(() => app.asks.modes()?.choices.length === 0, "the move to sonnet")
  expect(app.asks.modes()).toEqual({ current: undefined, choices: [] })
})

test("the answer to a choice in a list that was closed and opened again acts on nothing", async () => {
  const { app } = await world()
  const server = app.link as SdkServer
  const answers: (() => void)[] = []
  const select = server.select.bind(server)
  server.select = (thread, pick) => new Promise<void>((resolve) => answers.push(() => void select(thread, pick).then(resolve)))
  pickModel(app)
  const first = app.models.choose("claude/opus")
  app.models.close()
  pickModel(app)
  const second = app.models.choose("claude/sonnet")
  // Opus's answer comes first: its efforts must not open over the list sonnet was chosen in.
  answers[0]!()
  await first
  expect(shown(app)?.title).toBe("model")
  answers[1]!()
  await second
  expect(app.models.list).toBeUndefined()
})

test("/model typed opens the model list, as the button does", async () => {
  const { app } = await world()
  const { commands } = await app.link.request({ type: "commands.list", cwd: "/work", session_id: T1 })
  expect(commands.filter((c) => c.name === "model")).toEqual([{ name: "model", description: "Choose the thread's model and effort", source: "h7", runs: true }])
  expect(routeOf("/model", commands)).toEqual({ kind: "run", name: "model", args: "" })
})

test("/model and /effort take a name, in any case, by its id or its label; a wrong one sets nothing and says why", async () => {
  const { app, selects } = await world()
  modelTyped(app, "Sonnet")()
  modelTyped(app, "opus LOW")()
  effortTyped(app, "max")()
  await waitFor(() => selects().length === 3, "the picks")
  const picks = selects().map((call) => JSON.parse(call.slice(call.indexOf("{"))) as { provider?: string; model?: string; options: object })
  expect(picks.map(({ provider, model, options }) => [provider, model, options])).toEqual([
    ["claude", "sonnet", {}],
    ["claude", "opus", { effort: "low" }],
    [undefined, undefined, { effort: "max" }],
  ])
  expect(() => modelTyped(app, "secret")).toThrow("There is no model secret")
  expect(() => modelTyped(app, "opus huge")).toThrow("The effort is one of low, high, max")
  expect(() => modelTyped(app, "sonnet low")).toThrow("This model has no efforts")
  expect(() => effortTyped(app, "huge")).toThrow("The effort is one of low, high, max")
  expect(selects()).toHaveLength(3)
})

test("/effort alone opens the efforts of the thread's model, on the one it has", async () => {
  const { app } = await world({ effort: "low" })
  pickEffort(app)
  expect(shown(app)).toMatchObject({ title: "effort", current: "low", at: 0 })
  expect(shown(app)!.rows.map((row) => row.id)).toEqual(["low", "high", "max"])
})

test("/clear, /resume and /mode typed do what their buttons do, and none asks the server", async () => {
  const { app } = await world()
  let picked = 0
  let modes = 0
  app.pickChat = () => void picked++
  app.modeAsked.on(() => void modes++)
  const asked: string[] = []
  const request = app.link.request.bind(app.link)
  app.link.request = ((r: { type: string }) => {
    if (r.type === "command.run" || r.type === "session.send") asked.push(r.type)
    return request(r as never)
  }) as never
  const enter = async (text: string) => {
    app.composer.type(text)
    await app.composer.enter()
  }
  await enter("/resume")
  await waitFor(() => picked === 1, "the list of chats")
  await enter("/mode")
  await waitFor(() => modes === 1, "the list of modes")
  await enter("/clear")
  await waitFor(() => app.session.info === undefined, "the home screen")
  expect(asked).toEqual([])
})

test("the smoke run gives its new thread a model with catalog.select, once the server lists it", async () => {
  const { app, gw, selects } = await world()
  gw.remove(`${CLAUDE}/model/opus`, "Model")
  await waitFor(() => app.link.catalog.models().some((model) => model.id === "opus") === false, "the model gone")
  const opened = app.openForSmoke("/work")
  await new Promise((resolve) => setTimeout(resolve, 20))
  expect(selects()).toEqual([])
  gw.set(`${CLAUDE}/model/opus`, "Model", "label", "Opus")
  await opened
  expect(selects()).toEqual([`select ${T1} ${JSON.stringify({ thread: T1, model: "opus", options: {} })}`])
  expect(app.session.info?.session_id).toBe(T1)
})

/** The world with Codex beside Claude, and an agent no thread moves to. */
async function agents(enabled: boolean, listed = true) {
  const made = await world()
  const provider = (id: string, props: Record<string, unknown>) => {
    for (const [prop, value] of Object.entries(props)) made.gw.set(`${CATALOG}/provider/${id}`, "Provider", prop, value as never)
  }
  provider("claude", { takes_over: true })
  provider("codex", { label: "Codex", order: 1, takes_over: true, enabled, ...(enabled ? {} : { reason: "set codex = true" }) })
  if (listed) for (const [prop, value] of Object.entries({ label: "GPT", help: "", order: 0, default: true, options: [] })) made.gw.set(`${CATALOG}/provider/codex/model/gpt`, "Model", prop, value as never)
  provider("api", { label: "Some API", order: 2, enabled: true })
  await waitFor(() => made.app.link.catalog.providers().length === 3, "the agents")
  return made
}

test("/backend lists the agents a chat can go on with; one chosen is catalog.select of it alone", async () => {
  const { app, selects } = await agents(true)
  app.composer.type("/backend")
  await app.composer.enter()
  await waitFor(() => app.models.list !== undefined, "the list")
  const list = shown(app)!
  expect(list.title).toBe("agent")
  expect(list.rows.map(({ id }) => id)).toEqual(["claude", "codex"])
  expect(list.current).toBe("claude")
  await app.models.choose("codex")
  expect(selects()).toEqual([`select ${T1} ${JSON.stringify({ thread: T1, provider: "codex", options: {} })}`])
  expect(app.models.list).toBeUndefined()
})

test("an agent whose models the catalog does not list is swapped to directly", async () => {
  const { app, selects, calls } = await agents(true, false)
  pickAgent(app)
  await app.models.choose("codex")
  expect(selects()).toEqual([])
  expect(calls.filter((call) => call.startsWith("swap "))).toEqual([`swap ${T1} codex`])
})

test("the agent in use chosen again changes nothing, and one that is off says how to turn it on", async () => {
  const { app, selects } = await agents(false)
  pickAgent(app)
  await app.models.choose("codex")
  expect(app.tells.now?.text).toBe("Could not set the agent: Codex is off: set codex = true")
  await app.models.choose("claude")
  expect(selects()).toEqual([])
  expect(app.models.list).toBeUndefined()
  expect(agentRows(app.link.catalog, "claude").map(({ id }) => id)).toEqual(["claude", "codex"])
})

test("a chat on an agent that takes none over goes to one that does, and one alone has no list", async () => {
  const { gw, app } = await agents(true)
  gw.set(`${T1}/selection/current`, "Selection", "provider", "api", T1)
  await waitFor(() => app.link.catalog.selection(T1)?.provider === "api", "the agent")
  pickAgent(app)
  expect(shown(app)!.rows.map(({ id }) => id)).toEqual(["claude", "codex", "api"])
  app.models.close()
  for (const id of ["claude", "codex"]) gw.set(`${CATALOG}/provider/${id}`, "Provider", "takes_over", false)
  await waitFor(() => !app.link.catalog.takesOver("codex"), "the news")
  pickAgent(app)
  expect(shown(app)).toBeUndefined()
  expect(app.tells.now?.text).toBe("No other agent here can take this chat over")
})

test("a mode that asks for nothing is not offered, whatever its agent calls it, and one that asks less says it is asked about", async () => {
  const { gw, app } = await world()
  const modes = [["ask", 1], ["autoEdit", 2], ["yolo", 3]] as const
  gw.set(`${CLAUDE}/model/opus`, "Model", "options", [option({ id: "mode", label: "Mode", choices: modes.map(([value, risk]) => ({ value, label: value, help: "", risk })), default: "ask" })])
  await waitFor(() => app.asks.modes().choices[0]?.value === "ask", "the modes")
  expect(app.asks.modes().choices.map(({ value, asks }) => [value, asks])).toEqual([["ask", false], ["autoEdit", true]])
  expect(() => app.asks.modeNamed("yolo")).toThrow("The mode is one of ask, autoEdit")
})

test("a chat on another agent names it, and again none once it is back", async () => {
  const { gw, app } = await agents(true)
  gw.set(T1, "Thread", "backend", "codex", T1)
  await waitFor(() => app.threads.get(T1)?.backend?.name === "Codex", "the agent's name")
  gw.set(T1, "Thread", "backend", "claude", T1)
  await waitFor(() => app.threads.get(T1)?.backend === undefined, "no name")
})

test("a chat on another account of an agent has the agent's lists, and says that it is another account without its id", async () => {
  const { app } = await world(undefined, { backend: "claude.k7fm2q9x", model: "opus" })
  await waitFor(() => app.threads.get(T1)?.backend?.name === "Claude (unknown account)", "the agent's name")
  expect(app.link.catalog!.selection(T1)).toMatchObject({ provider: "claude", model: "opus" })
  pickAgent(app)
  expect(app.models.list!.rows.map(({ id }) => id)).toEqual(["claude"])
  expect(app.models.list!.current).toBe("claude")
})
