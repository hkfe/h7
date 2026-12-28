// The model's button before there is a thread: what the last new one got.

import { afterEach, beforeEach, expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { Event } from "../src/protocol"
import { App } from "../src/state/app"
import { keepModel, keptModel } from "../src/state/new_model"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"

const kept = new Map<string, string>()
const links: Link[] = []
beforeEach(() => {
  kept.clear()
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value) } })
})
afterEach(() => {
  links.splice(0).forEach((link) => link.close())
  Reflect.deleteProperty(globalThis, "localStorage")
})

const started = (model: string) => ({ kind: "started", session_id: "c9", model }) as Event

/** A window with a new thread, whose record is as `change` says. */
async function begun(change: object = {}): Promise<{ app: App; mock: MockServer; play: (...events: Event[]) => Promise<void> }> {
  const mock = new MockServer()
  mock.thread({ cwd: "/work" })
  const link = new Link(await Client.connect(mock.open), { connect: () => Client.connect(mock.open), sleep: () => Bun.sleep(1) })
  links.push(link)
  const app = new App(link, noNative)
  await app.enter()
  await app.session.startNew("/work")
  const id = app.session.info!.session_id
  Object.assign(app.session.info!, { model: undefined }, change)
  return {
    app,
    mock,
    play: async (...events) => {
      mock.play(id, ...events)
      await waitFor(() => app.session.info?.chat_id === "c9", "the agent's start")
    },
  }
}

test("the model the agent picked is the next new thread's; the home screen says it", async () => {
  const { app, mock, play } = await begun()
  expect(app.session.model).toBeUndefined()
  // As the server sends it: the thread's record, with the chat's id, comes first.
  mock.update(app.session.info!.session_id, { model: "claude-opus-5-6", chat_id: "c9" })
  await play(started("claude-opus-5-6"))
  await waitFor(() => keptModel() !== undefined, "the model to be kept")
  expect(keptModel()).toEqual({ model: "claude-opus-5-6", backend: "" })
  app.session.home()
  expect([app.session.info, app.session.model]).toEqual([undefined, "claude-opus-5-6"])
})

test("one the user chose is that thread's alone", async () => {
  keepModel({ model: "opus", backend: "" })
  const { app, play } = await begun()
  await play({ kind: "status", model: "haiku", mode: "default", busy: false } as Event, started("claude-haiku-5-5"))
  expect(app.session.model).toBe("claude-haiku-5-5")
  app.session.home()
  expect(app.session.model).toBe("opus")
})

test("a new thread says the one it is to get until it runs, on the same agent only", async () => {
  keepModel({ model: "opus", backend: "" })
  expect((await begun()).app.session.model).toBe("opus")
  expect((await begun({ backend: { id: "codex", name: "Codex" } })).app.session.model).toBeUndefined()
})

test("an older thread that says no model gets none made up", async () => {
  keepModel({ model: "opus", backend: "" })
  const { app } = await begun()
  await app.session.open({ session_id: "s1", cwd: "/work", title: "" })
  Object.assign(app.session.info!, { model: undefined })
  expect(app.session.model).toBeUndefined()
})

test("what is kept and cannot be read counts as none", () => {
  for (const bad of ["{", "null", "7", '{"model":""}', '{"model":"opus"}']) {
    kept.set("h7.model.new", bad)
    expect(keptModel()).toBeUndefined()
  }
})
