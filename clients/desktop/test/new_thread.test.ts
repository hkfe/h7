// A new thread: the folder it starts in, starting it, and leaving it. On
// H7 0.6 over the SDK's FakeGateway where the 0.6 link has it; what only
// the 0.5 link has (folders told by the threads' records, stored chats,
// the mock's drops and delays) stays on the mock. The last test runs on
// the real h7-server when H7_SERVER says where it is.

import { afterEach, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Client, ServerError } from "../src/connection/client"
import { Link, type ServerLink } from "../src/connection/link"
import { SdkServer } from "../src/connection/sdk/server"
import type { Ports } from "../src/connection/sdk/types"
import type { Native } from "../src/connection/native"
import { App } from "../src/state/app"
import { type Pressed, recentAt, recentName, windowKey, stepped } from "../src/ui/keys"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"
import { decoders, type FakeThread, fakeClient, fakePorts, sdkGateway } from "./sdk_fakes"
import { socketTransport } from "./socket"

const links: ServerLink[] = []
afterEach(() => links.splice(0).forEach((link) => link.close()))

/** A window on `mock` that has listed its threads. */
async function on(mock: MockServer, native: Partial<Native> = {}): Promise<App> {
  const connect = () => Client.connect(mock.open)
  const link = new Link(await connect(), { connect, sleep: () => Bun.sleep(1) })
  links.push(link)
  const app = new App(link, { ...noNative, ...native })
  await app.enter()
  return app
}

/** A window on H7 0.6 over a FakeGateway with `threads`, every one listed; `calls` is what its ports were asked. */
async function sdkOn(native: Partial<Native> = {}, ...threads: FakeThread[]) {
  const { gw, threads: ids } = await sdkGateway(threads)
  const calls: string[] = []
  const ports: Ports = fakePorts(calls, gw)
  const link = new SdkServer(await fakeClient(gw), ports, decoders)
  links.push(link)
  const app = new App(link, { ...noNative, ...native })
  await app.enter()
  await waitFor(() => app.sessions.length === threads.length, "the threads")
  return { app, gw, ports, calls, ids }
}

test("the folders to choose from: the latest used first, each once, no plugin's", async () => {
  const mock = new MockServer()
  mock.thread({ cwd: "/work/old", since_ms: 10 })
  mock.thread({ cwd: "/work/new/", since_ms: 30 })
  mock.thread({ cwd: "/tmp/plugin", since_ms: 99, background: { plugin: "relay", name: "a job" } as never })
  mock.chat({ id: "c1", cwd: "/work/chat", updated_at: 20 })
  mock.chat({ id: "c2", cwd: "/work/new", updated_at: 5 })
  mock.chat({ id: "c3", cwd: "", updated_at: 50 })
  const app = await on(mock)
  expect(app.folders.list()).toEqual(["/work/new/", "/work/old"])
  await app.threads.loadChats()
  expect(app.folders.list()).toEqual(["/work/new/", "/work/chat", "/work/old"])
  app.folders.choose("/work/old")
  expect(app.folders.list()).toEqual(["/work/old", "/work/new/", "/work/chat"])
})

test("one Windows folder written two ways is one, two folders that differ by case elsewhere are two", async () => {
  const { app } = await sdkOn(
    {},
    { title: "a", cwd: "C:\\Work\\Api", updated_ms: 4 },
    { title: "b", cwd: "c:/work/api/", updated_ms: 3 },
    { title: "c", cwd: "/work/Api", updated_ms: 2 },
    { title: "d", cwd: "/work/api", updated_ms: 1 },
  )
  await waitFor(() => app.folders.list().length === 3, "the folders from the logs")
  expect(app.folders.list()).toEqual(["C:\\Work\\Api", "/work/Api", "/work/api"])
})

test("a Windows folder's chats are its own however it is written, and its threads one group under the name as written", async () => {
  const mock = new MockServer()
  mock.thread({ cwd: "c:\\Work\\App", since_ms: 9 })
  mock.thread({ cwd: "C:/work/app/", since_ms: 3 })
  mock.chat({ id: "c1", cwd: "C:\\work\\app", updated_at: 2 })
  mock.chat({ id: "c2", cwd: "D:\\other", updated_at: 1 })
  const app = await on(mock)
  await app.threads.loadChats()
  expect(app.folders.list()).toEqual(["c:\\Work\\App", "D:\\other"])
  app.folders.choose("c:\\Work\\App")
  expect(app.threads.recent()).toMatchObject({ inFolder: true, chats: [{ id: "c1" }] })
  const folders = app.threads.groups().filter((group) => group.key.startsWith("folder:"))
  expect(folders.map((group) => [group.label, group.rows.length])).toEqual([["App", 2]])
})

test("once all is listed, work in another window does not move where the next thread starts", async () => {
  const { app, gw, ids } = await sdkOn({}, { title: "mine", cwd: "/work/mine", updated_ms: 10 }, { title: "other", cwd: "/work/other", updated_ms: 5 })
  const other = ids[1]!
  await app.threads.loadChats()
  await waitFor(() => app.folders.list().length === 2, "the folders from the logs")
  expect(app.folders.current()).toBe("/work/mine")
  gw.set(other, "Thread", "updated_ms", 20, other)
  await waitFor(() => app.threads.get(other)?.since_ms === 20)
  expect(app.folders.current()).toBe("/work/mine")
  expect(app.folders.list()).toEqual(["/work/mine", "/work/other"])
})

test("no folder is known: none is made up", async () => {
  const { app } = await sdkOn()
  expect(app.folders.current()).toBeUndefined()
  expect(app.folders.list()).toEqual([])
})

test("a picked folder is the next thread's; cancelling changes nothing", async () => {
  const answers = ["/picked", null]
  const { app } = await sdkOn({ pickFolder: async () => answers.shift()! })
  await app.folders.pick()
  expect(app.folders.current()).toBe("/picked")
  await app.folders.pick()
  expect(app.folders.current()).toBe("/picked")
  expect(app.folders.problem).toBeUndefined()
  expect(app.folders.picking).toBe(false)
})

test("a dialog that does not come up says why in the core's words, until a folder is chosen", async () => {
  const why = "too many dialogs were declined: try again in 4 s"
  // As the core fails: a string from Tauri, or what it wrote as an object.
  for (const error of [why, { kind: "failed", message: why }]) {
    const { app } = await sdkOn({ pickFolder: () => Promise.reject(error) })
    await app.folders.pick()
    expect(app.folders.problem).toBe(why)
    app.folders.choose("/w")
    expect(app.folders.problem).toBeUndefined()
  }
})

test("one dialog at a time, and its answer reaches the window that took over meanwhile", async () => {
  let answer!: (folder: string | null) => void
  let asked = 0
  const native = {
    pickFolder: () => {
      asked++
      return new Promise<string | null>((resolve) => (answer = resolve))
    },
  }
  const mock = new MockServer()
  const old = await on(mock, native)
  const picking = old.folders.pick()
  await old.folders.pick()
  expect(asked).toBe(1)
  const next = await on(mock, native)
  next.takeOver(old)
  expect(next.folders.picking).toBe(true)
  answer("/picked")
  await picking
  await waitFor(() => !next.folders.picking)
  expect(next.folders.current()).toBe("/picked")
})

test("starting a thread shows it, in the folder asked for", async () => {
  // The fake thread service makes thread/1.
  const { app, calls, ids } = await sdkOn({}, "")
  const starting = app.session.startNew("/work/demo")
  expect(app.session.starting).toBe("/work/demo")
  expect(await starting).toBe(true)
  expect(app.session.starting).toBeUndefined()
  expect(app.session.info?.cwd).toBe("/work/demo")
  expect(app.session.info?.session_id).toBe(ids[0])
  expect(calls.filter((call) => call.startsWith("open "))).toEqual(["open /work/demo"])
})

test("a folder that is gone: the home screen says so and keeps it chosen, and the next one works", async () => {
  const { app, ports } = await sdkOn()
  const { open } = ports
  app.folders.choose("/work/gone")
  ports.open = async () => {
    throw new ServerError("bad_request", "/work/gone is not a folder")
  }
  expect(await app.session.startNew("/work/gone")).toBe(false)
  expect(app.session.problem).toBe("Could not start a thread: /work/gone is not a folder")
  expect(app.session.starting).toBeUndefined()
  expect(app.session.info).toBeUndefined()
  expect(app.folders.current()).toBe("/work/gone")
  ports.open = open
  expect(await app.session.startNew("/work/demo")).toBe(true)
  expect(app.session.problem).toBeUndefined()
})

test("something else opened while a thread starts: that shows, and the empty one ends", async () => {
  const mock = new MockServer()
  const one = mock.thread({ title: "one", chat_id: "c1" })
  const app = await on(mock)
  mock.slow.set("session.open", 20)
  const starting = app.session.startNew("/work/demo")
  const opening = app.session.open({ session_id: one, cwd: "/work/demo", title: "one" })
  expect(app.session.starting).toBeUndefined()
  expect(await starting).toBe(false)
  await opening
  expect(app.session.info?.session_id).toBe(one)
  await waitFor(() => app.sessions.length === 1, "the empty thread to end")
})

test("home while a thread starts: it does not show, and ends", async () => {
  const mock = new MockServer()
  mock.thread({ chat_id: "c1" })
  const app = await on(mock)
  mock.slow.set("session.open", 20)
  const starting = app.session.startNew("/work/demo")
  app.newThread()
  expect(await starting).toBe(false)
  expect(app.session.info).toBeUndefined()
  await waitFor(() => mock.requests("session.detach").length === 1 && app.sessions.length === 1, "the empty thread to end")
})

test("a new thread left without a message goes away", async () => {
  const mock = new MockServer()
  mock.thread({ chat_id: "c1" })
  const app = await on(mock)
  await app.session.startNew("/work/demo")
  await waitFor(() => app.sessions.length === 2)
  app.newThread()
  await waitFor(() => app.sessions.length === 1, "the empty thread to end")
  expect(app.session.problem).toBeUndefined()
})

test("the link drops while a thread starts: the home screen says so, and it can be tried again", async () => {
  const mock = new MockServer()
  mock.thread({ chat_id: "c1" })
  const app = await on(mock)
  mock.silent.add("session.open")
  const starting = app.session.startNew("/work/demo")
  await waitFor(() => mock.requests("session.open").length === 1)
  mock.drop()
  expect(await starting).toBe(false)
  expect(app.session.starting).toBeUndefined()
  expect(app.session.problem).toStartWith("Could not start a thread: ")
  mock.silent.clear()
  await waitFor(() => app.status === "connected" && app.listed)
  expect(await app.session.startNew("/work/demo")).toBe(true)
})

test("without a connection it says so and asks nothing", async () => {
  const mock = new MockServer()
  mock.thread()
  const app = await on(mock)
  mock.kill()
  await waitFor(() => app.status === "reconnecting")
  expect(await app.session.startNew("/work/demo")).toBe(false)
  expect(app.session.problem).toBe("Could not start a thread: reconnecting to h7-server")
  expect(mock.requests("session.open")).toEqual([])
})

test("after a reconnect a stored chat's folder is named again before a thread starts in it", async () => {
  const mock = new MockServer()
  mock.chat({ id: "c1", cwd: "/work/chat" })
  const app = await on(mock)
  await app.threads.loadChats()
  // At once: the window's own list of the chats is not asked for yet.
  let started: Promise<boolean> | undefined
  app.watch.on(() => {
    if (app.status === "connected") started ??= app.session.startNew("/work/chat")
  })
  mock.drop()
  await waitFor(() => started !== undefined, "the connection to come back")
  expect(await started!).toBe(true)
  await waitFor(() => app.listed)
  expect(app.session.info?.cwd).toBe("/work/chat")
})

test("New thread takes the folder of the thread shown; so does a thread that was closed", async () => {
  const mock = new MockServer()
  mock.thread({ cwd: "/work/latest", since_ms: 99 })
  const one = mock.thread({ cwd: "/work/one", chat_id: "c1", since_ms: 1 })
  const app = await on(mock)
  app.folders.choose("/work/latest")
  await app.session.open({ session_id: one, cwd: "/work/one", title: "one" })
  app.newThread()
  expect(app.session.info).toBeUndefined()
  expect(app.folders.current()).toBe("/work/one")
  app.folders.choose("/work/latest")
  await app.session.open({ session_id: one, cwd: "/work/one", title: "one" })
  mock.closeThread(one)
  await waitFor(() => app.session.info === undefined)
  expect(app.folders.current()).toBe("/work/one")
})

test("a new swarm is a new thread with its first words in the box, and nothing is sent", async () => {
  const mock = new MockServer()
  const one = mock.thread({ cwd: "/work/one", chat_id: "c1" })
  const app = await on(mock)
  await app.session.open({ session_id: one, cwd: "/work/one", title: "one" })
  app.composer.type("for one")
  const { puts, calls } = app.composer
  app.newSwarm()
  expect(app.session.info).toBeUndefined()
  expect(app.folders.current()).toBe("/work/one")
  expect(app.composer.draft.text).toBe("Use a swarm of agents to ")
  // The box takes the text, with the caret at its end, and the keys.
  expect([app.composer.puts > puts, app.composer.calls > calls]).toEqual([true, true])
  app.newSwarm()
  expect([app.composer.draft.text, app.tells.now]).toEqual(["Use a swarm of agents to ", undefined])
  expect(mock.requests("session.send")).toEqual([])
  // The thread's own draft waits there.
  await app.session.open({ session_id: one, cwd: "/work/one", title: "one" })
  expect(app.composer.draft.text).toBe("for one")
})

test("a new swarm leaves what is written for a new thread as it is, and says so", async () => {
  const { app, ids } = await sdkOn({}, "one")
  app.composer.type("my own words")
  await app.session.open({ session_id: ids[0]!, cwd: "/w", title: "one" })
  app.newSwarm()
  expect(app.composer.draft.text).toBe("my own words")
  expect(app.tells.now?.text).toBe("Your unsent message is still in the box")
  app.tells.clear()
})

test("a new swarm asked for before the drafts are read waits for them, and replaces none on disk", async () => {
  const words = "Use a swarm of agents to "
  const mine = JSON.stringify({ draft: { text: "from last time", chips: [] }, label: "" })
  /** A window whose drafts are read once `read` is called. */
  const starting = async (left?: string) => {
    const files = new Map(left === undefined ? [] : [["_home", left]])
    let read!: () => void
    const held = new Promise<void>((resolve) => (read = resolve))
    const native: Native = {
      ...noNative,
      loadDrafts: () => held.then(() => [...files].map(([name, text]) => ({ name, text }))),
      keepDraft: async (name, text) => void (text === null ? files.delete(name) : files.set(name, text)),
    }
    const mock = new MockServer()
    const one = mock.thread({ chat_id: "c1" })
    const connect = () => Client.connect(mock.open)
    const link = new Link(await connect(), { connect })
    links.push(link)
    const app = new App(link, native)
    const entered = app.enter()
    await waitFor(() => app.listed)
    return { app, files, one, read: () => (read(), entered) }
  }

  const kept = await starting(mine)
  kept.app.newSwarm()
  await kept.read()
  await kept.app.composer.flush()
  expect(kept.app.composer.draft.text).toBe("from last time")
  expect(kept.files.get("_home")).toBe(mine)
  expect(kept.app.tells.now?.text).toBe("Your unsent message is still in the box")
  kept.app.tells.clear()

  const none = await starting()
  none.app.newSwarm()
  await none.read()
  expect(none.app.composer.draft.text).toBe(words)

  // The user went to a thread meanwhile: the words come nowhere.
  const left = await starting()
  left.app.newSwarm()
  await left.app.session.open({ session_id: left.one, cwd: "/w", title: "" })
  await left.read()
  expect(left.app.composer.draft.text).toBe("")
  left.app.newThread()
  expect(left.app.composer.draft.text).toBe("")
})

test("the home screen lists the chats of the folder chosen", async () => {
  const mock = new MockServer()
  mock.chat({ id: "a", cwd: "/work/a", updated_at: 2 })
  mock.chat({ id: "b", cwd: "/work/b", updated_at: 1 })
  const app = await on(mock)
  await app.threads.loadChats()
  let heard = 0
  app.threads.watch.on(() => heard++)
  app.folders.choose("/work/b")
  expect(heard).toBe(1)
  expect(app.threads.recent()).toMatchObject({ inFolder: true, chats: [{ id: "b" }] })
})

test("cmd+n on a Mac and ctrl+shift+n elsewhere start a thread, also while something is written; ctrl+n does not", () => {
  const press = (more: Partial<Pressed> = {}): Pressed => ({ key: "n", ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, isComposing: false, ...more })
  for (const typing of [true, false]) {
    const does = (more: Partial<Pressed>) => windowKey(press(more), false, typing)
    expect([does({ metaKey: true }), does({ key: "N", ctrlKey: true, shiftKey: true })]).toEqual(["new-thread", "new-thread"])
    expect(does({ ctrlKey: true })).toBe("waiting")
    for (const more of [{}, { metaKey: true, isComposing: true }, { metaKey: true, altKey: true }, { metaKey: true, ctrlKey: true }]) expect(does(more)).toBeUndefined()
  }
})

test("alt and a digit open a recent chat, with cmd too on a Mac, where option types # and @", () => {
  const key = (code: string, more: Partial<Pressed> = {}): Pressed => ({ key: "", code, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, isComposing: false, ...more })
  expect(recentAt(key("Digit2", { altKey: true }), false)).toBe(1)
  expect(recentAt(key("Digit2", { altKey: true }), true)).toBeUndefined()
  expect(recentAt(key("Digit4", { altKey: true, metaKey: true }), true)).toBe(3)
  expect(recentAt(key("Digit4", { altKey: true, metaKey: true }), false)).toBeUndefined()
  for (const mac of [true, false]) {
    // cmd or ctrl alone is a thread by its place.
    for (const more of [{}, { metaKey: true }, { ctrlKey: true }, { altKey: true, ctrlKey: true }]) expect(recentAt(key("Digit1", more), mac)).toBeUndefined()
    expect(recentAt(key("Digit5", { altKey: true, metaKey: mac }), mac)).toBeUndefined()
  }
  expect([recentName(1, false), recentName(3, false), recentName(4, true)]).toEqual(["alt+1", "alt+1-3", "cmd+alt+1-4"])
})

test("the arrows go round the folder menu, Home and End to its ends", () => {
  expect(stepped("ArrowDown", 2, 3)).toBe(0)
  expect(stepped("ArrowUp", 0, 3)).toBe(2)
  // The pointer took the focus away.
  expect(stepped("ArrowDown", -1, 3)).toBe(0)
  expect(stepped("ArrowUp", -1, 3)).toBe(2)
  expect(stepped("Home", 2, 3)).toBe(0)
  expect(stepped("End", 0, 3)).toBe(2)
  expect(stepped("a", 0, 3)).toBeUndefined()
})

test.skipIf(!process.env.H7_SERVER)(
  "on the real server: a thread starts, ends once left unused, and a folder that is gone is said",
  async () => {
    const temp = mkdtempSync(join(tmpdir(), "h7-desktop-new-"))
    const at = (name: string) => join(temp, name)
    for (const dir of ["h7", "work", "claude", "codex"]) mkdirSync(at(dir))
    const server = Bun.spawn([process.env.H7_SERVER!], {
      env: { ...process.env, H7_HOME: at("h7"), H7_LOCK_DIR: at("locks"), CLAUDE_CONFIG_DIR: at("claude"), CODEX_HOME: at("codex"), H7_DISCORD_IPC: at("no-discord"), H7_NOTIFY_SINK: at("notes.jsonl"), H7_TEST_MEMORY: "normal" },
      stdio: ["ignore", "ignore", "ignore"],
      windowsHide: true,
    })
    try {
      let client: Client | undefined
      const deadline = Date.now() + 10_000
      while (!client) {
        client = await Client.connect(socketTransport(at("h7"))).catch((error: Error) => {
          if (Date.now() > deadline) throw error
          return undefined
        })
        if (!client) await Bun.sleep(50)
      }
      const link = new Link(client, { connect: () => Client.connect(socketTransport(at("h7"))) })
      links.push(link)
      const app = new App(link, noNative)
      await app.list()
      expect(await app.session.startNew(at("work"))).toBe(true)
      const id = app.session.info!.session_id
      await waitFor(() => app.threads.get(id) !== undefined, "the thread to be listed")
      app.newThread()
      await waitFor(() => app.threads.get(id) === undefined, "the unused thread to end")
      expect(await app.session.startNew(at("gone"))).toBe(false)
      expect(app.session.problem).toEndWith("gone is not a folder")
    } finally {
      server.kill()
      await server.exited
      rmSync(temp, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
    }
  },
  30_000,
)
