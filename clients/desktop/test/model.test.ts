// Choosing the model and the effort (state/models.ts): what the page sends
// to the models plugin's float, what it draws of it, and that no float it
// does not know stays open.

import { afterEach, expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { VIEW } from "../src/connection/declare"
import { Link } from "../src/connection/link"
import type { OpenTransport, TransportHandlers } from "../src/connection/transport"
import type { ClientMessage, ServerMessage, ViewNode } from "../src/protocol"
import { App } from "../src/state/app"
import { type PickKey, pickList, pickModel } from "../src/state/models"
import type { View } from "../src/view/store"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"

const FLOAT = "models/pick#w1#float"
const MODELS = ["default", "opus", "sonnet[1m]", "haiku"]
const EFFORTS = ["default", "low", "medium", "high"]

/** The list as plugins/models draws it. */
function listed(title: string, ids: string[], selected = ids[0]): ViewNode {
  const row = (id: string, i: number): ViewNode => ({ t: "Row", p: { gap: 1 }, c: [{ t: "Text", p: { text: `${i + 1}.`, color: "t3" } }, { t: "Text", p: { text: id } }] })
  return {
    t: "Column",
    p: {},
    c: [
      { t: "Text", p: { text: title, color: "t2" } },
      { t: "List", p: { items: ids.map((id) => ({ id })), selected }, c: ids.map(row) },
    ],
  }
}

type ViewEvent = Extract<ClientMessage, { type: "view.event" }>

/** The mock, with the models plugin in front of it: `/model`, the two lists, and what is set in the end. */
class Plugin {
  readonly mock = new MockServer()
  readonly events: ViewEvent[] = []
  set: { model?: string; effort?: string } = {}
  handled = true
  /** Holds what the server says next, until `go`. */
  held: (() => void)[] | undefined
  /** Every `view.event` is answered so. */
  answer: { stale: boolean } | { error: string } = { stale: false }
  private handlers!: TransportHandlers
  private list: { title: string; selected: string } | undefined

  readonly open: OpenTransport = async (declared, handlers) => {
    this.handlers = handlers
    const transport = await this.mock.open(declared, handlers)
    return { ...transport, send: (line) => this.take(JSON.parse(line) as ClientMessage) || transport.send(line) }
  }

  say(message: ServerMessage) {
    const go = () => this.handlers.message(message)
    if (this.held) this.held.push(go)
    else setTimeout(go)
  }

  go() {
    const held = this.held ?? []
    this.held = undefined
    for (const each of held) each()
  }

  mount(tree: ViewNode, view = FLOAT) {
    this.say({ type: "view.mount", view, window: 1, rev: 1, surface: { kind: "float", focus: true, width: 64 }, tree })
  }

  /** At once, before what is held. */
  mountNow(tree: ViewNode) {
    this.handlers.message({ type: "view.mount", view: FLOAT, window: 1, rev: 1, surface: { kind: "float", focus: true, width: 64 }, tree })
  }

  private show(title: string, ids: string[]) {
    this.list = { title, selected: ids[0]! }
    this.mount(listed(title, ids))
  }

  private take(m: ClientMessage): boolean {
    if (m.type === "command.run") {
      if (this.handled) this.show("model", MODELS)
      this.say({ type: "ok", id: m.id, result: { handled: this.handled } })
      return true
    }
    if (m.type !== "view.event") return false
    this.events.push(m)
    if ("error" in this.answer) this.say({ type: "error", id: m.id, code: "forbidden", message: this.answer.error })
    else this.say({ type: "ok", id: m.id, result: this.answer })
    const { list } = this
    if (!list || m.view !== FLOAT || "error" in this.answer || this.answer.stale) return true
    if (m.event === "select") list.selected = m.value as string
    if (m.event === "key" && m.value === "esc") this.list = undefined
    if (m.event === "key" && m.value === "enter") {
      this.list = undefined
      this.say({ type: "view.unmount", view: FLOAT })
      if (list.title === "model") {
        this.set.model = list.selected
        this.show("effort", EFFORTS)
      } else this.set.effort = list.selected
    }
    return true
  }

  /** The events as `esc`, `enter` or the id selected. */
  get said() {
    return this.events.map((e) => e.value)
  }
}

let app: App | undefined
afterEach(() => {
  app?.link.close()
  app = undefined
})

/** A window on thread `one`, with thread `two` beside it. */
async function world() {
  const plugin = new Plugin()
  // With a chat: the server drops a thread nobody wrote in once it is left.
  plugin.mock.thread({ session_id: "one", chat_id: "c1", title: "one", cwd: "/w" })
  plugin.mock.thread({ session_id: "two", chat_id: "c2", title: "two", cwd: "/w" })
  const connect = () => Client.connect(plugin.open)
  app = new App(new Link(await connect(), { connect }), noNative)
  await waitFor(() => app!.sessions.length === 2, "the threads")
  await app.session.open({ session_id: "one", cwd: "/w", title: "one" })
  return { app, plugin }
}

const press = (key: string, more: Partial<PickKey> = {}): PickKey => ({ key, code: "", ctrlKey: false, metaKey: false, altKey: false, repeat: false, isComposing: false, ...more })
const shown = (app: App) => {
  const float = app.models.float
  const list = float && pickList(float)
  return list && [list.title, list.items[list.at]?.id]
}
/** What was sent has arrived, and what came of it too. */
const settled = () => Bun.sleep(20)

test("a model, then an effort: chosen by id, each sent with its Enter", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  expect(shown(app)).toEqual(["model", "default"])
  app.models.key(press("ArrowDown"))
  app.models.key(press("ArrowDown"))
  expect(shown(app)).toEqual(["model", "sonnet[1m]"])
  // Moving is the page's own.
  expect(plugin.events).toEqual([])
  expect(app.models.key(press("Enter"))).toBe(true)
  await waitFor(() => shown(app)?.[0] === "effort", "the efforts")
  expect(app.models.key(press("4"))).toBe(true)
  await waitFor(() => plugin.set.effort !== undefined, "the effort")
  await waitFor(() => app.models.float === undefined, "the list to close")
  expect(plugin.set).toEqual({ model: "sonnet[1m]", effort: "high" })
  expect(plugin.events.map(({ id: _, ...rest }) => rest)).toEqual([
    { type: "view.event", view: FLOAT, node: [1], event: "select", value: "sonnet[1m]", rev: 1 },
    { type: "view.event", view: FLOAT, node: [], event: "key", value: "enter", rev: 1 },
    { type: "view.event", view: FLOAT, node: [1], event: "select", value: "high", rev: 1 },
    { type: "view.event", view: FLOAT, node: [], event: "key", value: "enter", rev: 1 },
  ])
  expect(app.tells.now).toBeUndefined()
})

test("Enter twice, or held down, chooses no effort", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  app.models.key(press("Enter"))
  app.models.key(press("Enter"))
  await waitFor(() => shown(app)?.[0] === "effort", "the efforts")
  app.models.key(press("Enter", { repeat: true }))
  app.models.key(press("2", { repeat: true }))
  await settled()
  expect(plugin.said).toEqual(["default", "enter"])
  expect(plugin.set.effort).toBeUndefined()
})

test("Esc closes the list and chooses nothing; /model opens it again", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  app.models.key(press("ArrowDown"))
  expect(app.models.key(press("Escape"))).toBe(true)
  expect(app.models.float).toBeUndefined()
  await settled()
  expect(plugin.said).toEqual(["esc"])
  expect(plugin.set).toEqual({})
  await pickModel(app)
  expect(shown(app)).toEqual(["model", "default"])
})

test("Esc right after a choice: the efforts that still come are closed at once", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  void app.models.choose("opus")
  await waitFor(() => plugin.said.includes("enter"), "the choice")
  plugin.held ??= []
  app.models.close()
  plugin.go()
  await settled()
  expect(app.models.float).toBeUndefined()
  expect(plugin.said.at(-1)).toBe("esc")
  await pickModel(app)
  expect(shown(app)?.[0]).toBe("model")
})

test("Esc before the choice was taken: it is not sent on", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  plugin.held = []
  void app.models.choose("opus")
  app.models.close()
  plugin.go()
  await settled()
  expect(plugin.said).toEqual(["opus", "esc"])
  expect(plugin.set).toEqual({})
})

test("another thread shows: the list was for the one left, and closes", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  await app.session.open({ session_id: "two", cwd: "/w", title: "two" })
  expect(app.models.float).toBeUndefined()
  await settled()
  expect(plugin.said).toEqual(["esc"])
  // It is asked for in one thread and comes in the next.
  plugin.held = []
  const asked = pickModel(app)
  await app.session.open({ session_id: "one", cwd: "/w", title: "one" })
  plugin.go()
  await asked
  expect(app.models.float).toBeUndefined()
  expect(plugin.said).toEqual(["esc", "esc"])
})

test("the efforts that come once another thread shows are for the one left", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  void app.models.choose("opus")
  await waitFor(() => plugin.said.includes("opus"), "the selection")
  plugin.held = []
  await waitFor(() => plugin.said.includes("enter"), "the choice")
  await app.session.open({ session_id: "two", cwd: "/w", title: "two" })
  plugin.go()
  await settled()
  expect(app.models.float).toBeUndefined()
  // One for the list that showed at the switch, one for the efforts.
  expect(plugin.said).toEqual(["opus", "enter", "esc", "esc"])
  expect(plugin.set.effort).toBeUndefined()
})

test("a choice that is refused, or too late, is told and can be made again", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  plugin.answer = { error: "the app may not" }
  await app.models.choose("opus")
  expect(app.tells.now?.text).toBe("Could not set the model: the app may not")
  plugin.answer = { stale: true }
  await app.models.choose("opus")
  expect(app.tells.now?.text).toBe("Could not set the model: the list has changed")
  expect(plugin.said).toEqual(["opus", "opus"])
  plugin.answer = { stale: false }
  await app.models.choose("opus")
  expect(plugin.set.model).toBe("opus")
})

test("the plugin is off, or /model is refused: told, and nothing opens", async () => {
  const { app, plugin } = await world()
  plugin.handled = false
  await pickModel(app)
  expect(app.tells.now?.text).toContain("The models plugin is off")
  app.link.close()
  await pickModel(app)
  expect(app.tells.now?.text).toContain("Could not list the models")
  expect(app.models.float).toBeUndefined()
})

test("the keys the list takes, and those it leaves", async () => {
  const { app } = await world()
  expect(app.models.key(press("Escape"))).toBe(false)
  await pickModel(app)
  const goes = (key: string) => (app.models.key(press(key)), shown(app)?.[1])
  expect(goes("End")).toBe("haiku")
  expect(goes("ArrowDown")).toBe("haiku")
  expect(goes("k")).toBe("sonnet[1m]")
  expect(goes("PageUp")).toBe("default")
  expect(goes("j")).toBe("opus")
  expect(goes("Home")).toBe("default")
  // Nothing here, but not for what is under the list either.
  for (const key of ["y", "?", "[", "9"]) expect(app.models.key(press(key))).toBe(true)
  expect(app.models.key(press("t", { ctrlKey: true }))).toBe(false)
  expect(app.models.key(press("Enter", { isComposing: true }))).toBe(false)
  expect(app.models.key(press("F5"))).toBe(false)
  expect(shown(app)).toEqual(["model", "default"])
})

test("while a choice is under way the highlight stays on it", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  plugin.held = []
  void app.models.choose("opus")
  expect(app.models.key(press("ArrowDown"))).toBe(true)
  expect(shown(app)).toEqual(["model", "opus"])
})

test("a digit chooses no heading, and with cmd or alt it is the window's", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  const tree = listed("model", MODELS)
  ;(tree.c![1]!.p as { items: object[] }).items[0] = { id: "default", heading: true }
  plugin.mount(tree)
  await waitFor(() => shown(app)?.[1] === "opus", "the list with a heading")
  expect(app.models.key(press("1"))).toBe(true)
  for (const held of [{ metaKey: true }, { altKey: true }]) expect(app.models.key(press("2", held))).toBe(false)
  await settled()
  expect(plugin.events).toEqual([])
})

test("another list came between the selection and its Enter: that one gets none", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  plugin.held = []
  const choosing = app.models.choose("opus")
  await waitFor(() => plugin.held!.length > 0, "the selection")
  plugin.held.unshift(() => plugin.mountNow(listed("effort", EFFORTS)))
  plugin.go()
  await choosing
  await settled()
  expect(shown(app)?.[0]).toBe("effort")
  expect(plugin.said).toEqual(["opus"])
})

test("a subagent's page shows: the list, which is the main chat's, closes", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  plugin.mock.play("one", { kind: "agent", agent: { id: "task1", n: 1, name: "a", kind: "", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } })
  await waitFor(() => app.session.agents.length === 1, "the subagent")
  app.session.view("task1")
  expect(app.session.viewing).toBe("task1")
  expect(app.models.float === undefined).toBe(true)
  await settled()
  expect(plugin.said).toEqual(["esc"])
})

test("a digit where the row above the letters needs shift for it", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  app.models.key(press("é", { code: "Digit2" }))
  await waitFor(() => plugin.set.model !== undefined, "the model")
  expect(plugin.set.model).toBe("opus")
})

test("a float this window does not draw is closed at once, and told", async () => {
  const { app, plugin } = await world()
  plugin.mount(listed("model", MODELS), "worktrees/list#w1#float")
  await waitFor(() => plugin.events.length > 0, "the close")
  expect(plugin.events[0]).toMatchObject({ view: "worktrees/list#w1#float", node: [], event: "key", value: "esc" })
  expect(app.tells.now?.text).toContain("terminal window")
  expect(app.models.float).toBeUndefined()
  // /mode's list, in the very float of /model.
  await pickModel(app)
  plugin.mount(listed("permission mode", ["default", "plan", "bypassPermissions"]))
  await waitFor(() => plugin.events.length > 1, "the close")
  expect(app.models.float).toBeUndefined()
  expect(plugin.said).toEqual(["esc", "esc"])
})

test("only the plugin's own two lists are the list", () => {
  const view = (tree: ViewNode, id = FLOAT): View => ({ view: id, window: 1, surface: { kind: "float", focus: true }, rev: 1, tree })
  expect(pickList(view(listed("effort", EFFORTS, "high")))).toMatchObject({ title: "effort", at: 3 })
  // One that is not there is the first.
  expect(pickList(view(listed("model", MODELS, "gone")))?.at).toBe(0)
  for (const bad of [
    view(listed("model", MODELS), "models/other#w1#float"),
    view(listed("permission mode", ["default"])),
    view(listed("model", ["default", "BypassPermissions"])),
    view({ t: "Text", p: { text: "model" } }),
    view({ ...listed("model", MODELS), t: "Row" }),
    view({ t: "Column", p: {}, c: [...listed("model", MODELS).c!, { t: "Text", p: {} }] }),
  ])
    expect(pickList(bad)).toBeUndefined()
})

test("a dropped link takes the list along", async () => {
  const { app, plugin } = await world()
  await pickModel(app)
  plugin.mock.drop()
  await waitFor(() => app.models.float === undefined, "the list to go")
})

test("the page declares what the list needs", () => {
  expect(VIEW.surfaces).toEqual(["segment", "float", "screen", "decoration"])
  expect(VIEW.components).toEqual(expect.arrayContaining(["Column", "Row", "Text", "List"]))
})

test("a row's words are taken apart, and a digit is the row's number, past a heading", async () => {
  const text = (said: string): ViewNode => ({ t: "Text", p: { text: said } })
  const row = (...texts: string[]): ViewNode => ({ t: "Row", p: { gap: 1 }, c: texts.map(text) })
  const tree: ViewNode = {
    t: "Column",
    p: {},
    c: [
      text("model"),
      {
        t: "List",
        p: { items: [{ id: "opus" }, { id: "haiku" }, { id: "#older", heading: true }, { id: "claude-opus-5-5" }], selected: "opus" },
        c: [row("1.", "opus", "The most capable", "(current)"), row("2.", "haiku"), text("Older"), row("3.", "Opus 5.5", "For complex work")],
      },
    ],
  }
  const { app, plugin } = await world()
  await pickModel(app)
  plugin.mount(tree)
  await waitFor(() => app.models.float !== undefined && pickList(app.models.float)!.items.length === 4 && shown(app)?.[1] === "opus", "the list")
  expect(pickList(app.models.float!)!.items.map(({ n, name, about, inUse }) => [n, name, about, inUse])).toEqual([
    [1, "opus", "The most capable", true],
    [2, "haiku", "", false],
    [undefined, "Older", "", false],
    [3, "Opus 5.5", "For complex work", false],
  ])
  app.models.key(press("3"))
  await waitFor(() => plugin.said.length > 0, "the choice")
  expect(plugin.said[0]).toBe("claude-opus-5-5")
})

/** The list drawn in the window, on a thread that runs on `model`. */
async function drawn(model: string | undefined) {
  const { Clock, openWindow } = await import("./page")
  const mock = new MockServer()
  mock.thread({ session_id: "one", chat_id: "c1", title: "one", cwd: "/w", model })
  const clock = new Clock()
  const w = await openWindow(mock, clock, "one")
  w.get("button.model").click()
  await waitFor(() => w.has(".pick"), "the list")
  const rows = w.all(".pick-row")
  const seen = {
    names: w.all(".pick-name").map((name) => name.textContent),
    chosen: rows.findIndex((row) => row.matches('[aria-selected="true"]')),
    inUse: rows.flatMap((row, i) => (row.textContent.includes("in use") ? [i] : [])),
    text: w.get(".model-room").textContent,
  }
  w.end()
  return seen
}

test("the window's list: no default and no title, the model in use marked and chosen, also by its full id", async () => {
  expect(await drawn("claude-sonnet-5-20260201[1m]")).toMatchObject({ names: ["opus", "sonnet", "haiku", "claude-opus-5-5"], chosen: 1, inUse: [1] })
  const none = await drawn(undefined)
  expect(none).toMatchObject({ chosen: 0, inUse: [] })
  expect(none.text).not.toMatch(/default|^model/)
})
