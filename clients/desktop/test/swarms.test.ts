// Which threads and chats are swarms: seen by their subagents, and known
// again by chat id after a restart. The windows are on H7 0.6, over the
// SDK's FakeGateway.

import { afterEach, beforeEach, expect, test } from "bun:test"

import type { FakeGateway } from "@h7/client/testing"

import { SdkServer } from "../src/connection/sdk/server"
import type { Agent } from "../src/protocol"
import { App } from "../src/state/app"
import { Swarms } from "../src/state/swarms"
import { waitFor } from "./helpers"
import { noNative } from "./mock"
import { decoders, fakeClient, fakePorts, say, sdkGateway } from "./sdk_fakes"

const KEPT = "h7.swarms"
let kept: Map<string, string>
const links: SdkServer[] = []

const storage = (more: object = {}) =>
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value), ...more },
  })

beforeEach(() => {
  kept = new Map()
  storage()
})
afterEach(() => {
  for (const link of links.splice(0)) link.close()
  Reflect.deleteProperty(globalThis, "localStorage")
})

/**
 * A window on H7 0.6, over the FakeGateway `gw`, with every thread listed.
 * The FakeGateway takes one connection at a time: the window before goes
 * first, as after a restart.
 */
async function on(gw: FakeGateway): Promise<App> {
  const before = links.splice(0)
  for (const link of before) link.close()
  if (before.length > 0) await gw.drop()
  const link = new SdkServer(await fakeClient(gw), fakePorts([], gw), decoders)
  links.push(link)
  const app = new App(link, noNative)
  await app.enter()
  await waitFor(() => app.sessions.length > 0, "the threads")
  return app
}

const agent: Agent = { id: "a1", n: 1, name: "one", kind: "general-purpose", state: "running", started_at: 1, tools: 0, tokens: 0, todos: [] }
const swarmRows = (app: App) => app.threads.side("all").swarms.rows.map((row) => row.key)
const threadRows = (app: App) => app.threads.side("all").threads.flatMap((group) => group.rows.map((row) => row.key))

test("a swarm is one after a restart too, by its chat", () => {
  const swarms = new Swarms()
  let heard = 0
  swarms.watch.on(() => heard++)
  swarms.saw({ session_id: "s1", chat_id: "c1" })
  swarms.saw({ session_id: "s1", chat_id: "c1" })
  expect(heard).toBe(1)
  const next = new Swarms()
  expect([next.has({ session_id: "s9", chat_id: "c1" }), next.has({ chat_id: "new", aliases: ["c1"] })]).toEqual([true, true])
  expect([next.has({ session_id: "s1" }), next.has({ chat_id: "c2" }), next.has({})]).toEqual([false, false, false])
})

test("one that gets its chat only later is kept by it, and so is one whose chat has a new id", () => {
  const swarms = new Swarms()
  swarms.saw({ session_id: "s1" })
  expect(swarms.has({ session_id: "s1" })).toBe(true)
  expect(kept.size).toBe(0)
  swarms.follow([{ session_id: "s1", chat_id: "c1" }, { session_id: "s2", chat_id: "c2" }])
  expect(JSON.parse(kept.get(KEPT)!)).toEqual(["c1"])
  new Swarms().follow([{ session_id: "s5", chat_id: "c3", aliases: ["c1"] }])
  expect(new Swarms().has({ chat_id: "c3" })).toBe(true)
})

test("two hundred are kept, the one seen longest ago goes, and another window's stay", () => {
  const [swarms, other] = [new Swarms(), new Swarms()]
  for (let i = 0; i < 200; i++) swarms.saw({ chat_id: `c${i}` })
  swarms.saw({ chat_id: "c0" })
  other.saw({ chat_id: "theirs" })
  const next = new Swarms()
  expect(["c0", "c1", "c2", "theirs"].map((chat_id) => next.has({ chat_id }))).toEqual([true, false, true, true])
  expect(JSON.parse(kept.get(KEPT)!)).toHaveLength(200)
})

test("without storage, or with one that throws or holds something else, it works as long as the window", () => {
  const throws = () => {
    throw new Error("no")
  }
  const works = () => {
    const swarms = new Swarms()
    swarms.saw({ chat_id: "c1" })
    expect([swarms.has({ chat_id: "c1" }), swarms.has({ chat_id: "c2" })]).toEqual([true, false])
  }
  storage({ getItem: throws, setItem: throws })
  works()
  Object.defineProperty(globalThis, "localStorage", { configurable: true, get: throws })
  works()
  Reflect.deleteProperty(globalThis, "localStorage")
  works()
  storage()
  for (const text of ["{", "null", '{"a":1}', "[1,null]"]) {
    kept.set(KEPT, text)
    works()
  }
})

test("the thread shown moves to the swarms with its first subagent, and stays there once left, also in the next window", async () => {
  const { gw, threads } = await sdkGateway([{ title: "one", status: "running" }, "two"])
  const [one, two] = threads as [string, string]
  const app = await on(gw)
  await app.session.open({ session_id: one, cwd: "/w", title: "one" })
  expect([swarmRows(app), threadRows(app)]).toEqual([[], [one, two]])
  let heard = 0
  app.threads.watch.on(() => heard++)
  say(gw, { kind: "agent", agent }, one)
  await waitFor(() => swarmRows(app).length === 1, "the swarm")
  expect(heard).toBeGreaterThan(0)
  expect(threadRows(app)).toEqual([two])
  await app.session.open({ session_id: two, cwd: "/w", title: "two" })
  expect([swarmRows(app), threadRows(app)]).toEqual([[one], [two]])
  expect(swarmRows(await on(gw))).toEqual([one])
})

test("a window that takes over knows the swarms", async () => {
  const { gw, threads } = await sdkGateway(["one"])
  const old = await on(gw)
  old.swarms.saw({ session_id: threads[0] })
  // Kept by nothing else: the one before is all the next one has.
  kept.clear()
  const next = await on(gw)
  expect(swarmRows(next)).toEqual([])
  next.takeOver(old)
  expect(swarmRows(next)).toEqual(threads)
})

test("opening a thread in another folder redraws the sidebar, which may show that folder only", async () => {
  const { gw, threads } = await sdkGateway([
    { title: "a", cwd: "/a" },
    { title: "b", cwd: "/b" },
  ])
  const app = await on(gw)
  let rows: string[] = []
  app.threads.watch.on(() => (rows = app.threads.side("folder").threads.flatMap((group) => group.rows.map((row) => row.key))))
  for (const [i, cwd] of ["/a", "/b"].entries()) {
    await app.session.open({ session_id: threads[i]!, cwd, title: "" })
    await waitFor(() => rows.length === 1 && rows[0] === threads[i], `only ${cwd}`)
  }
})
