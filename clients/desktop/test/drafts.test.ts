// Unsent drafts on disk (state/drafts.ts and the composer), with a disk
// that does as src-tauri/src/drafts.rs: a window that starts has what the
// last one left. On H7 0.6 over the SDK's FakeGateway, but for what only
// the 0.5 link has: a chat whose id changes, a thread closed under the
// window, two windows on one server at once.

import { afterEach, expect, test } from "bun:test"

import type { FakeGateway } from "@h7/client/testing"

import { Client } from "../src/connection/client"
import { Link, type ServerLink } from "../src/connection/link"
import type { Native } from "../src/connection/native"
import { SdkServer } from "../src/connection/sdk/server"
import { App } from "../src/state/app"
import { DraftsOnDisk, nameOf } from "../src/state/drafts"
import { targetOf } from "../src/state/session"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"
import { decoders, fakeClient, fakePorts, sdkGateway } from "./sdk_fakes"

const links: ServerLink[] = []
afterEach(() => {
  for (const link of links.splice(0)) link.close()
})

class Disk {
  readonly files = new Map<string, string>()
  writes = 0
  full = false
  readonly native: Native = {
    ...noNative,
    loadDrafts: async () => [...this.files].map(([name, text]) => ({ name, text })),
    keepDraft: async (name, text) => {
      await Bun.sleep(1)
      this.writes++
      // As the core (src-tauri/src/drafts.rs): it becomes a file's name.
      if (!/^[A-Za-z0-9_-]{1,128}$/.test(name)) throw new Error("no name for a draft")
      if (this.full) throw new Error("no space left")
      if (text === null) this.files.delete(name)
      else this.files.set(name, text)
    },
  }
  /** What is written in each, by name. */
  get texts() {
    return Object.fromEntries([...this.files].map(([name, text]) => [name, (JSON.parse(text) as { draft: { text: string } }).draft.text]))
  }
}

function server(...ids: string[]) {
  const mock = new MockServer()
  for (const id of ids) mock.thread({ session_id: id, chat_id: `c-${id}`, title: id, cwd: "/w" }, [{ kind: "user", text: "earlier" }])
  return mock
}

/** The window made, before it asked the server for anything. */
async function made(mock: MockServer, disk: Disk) {
  const connect = () => Client.connect(mock.open)
  const link = new Link(await connect(), { connect, sleep: () => Bun.sleep(1) })
  links.push(link)
  return new App(link, disk.native)
}

async function window(mock: MockServer, disk: Disk) {
  const app = await made(mock, disk)
  await app.enter()
  const open = (id: string) => app.session.open(targetOf(mock.record(id)))
  return { app, open, box: () => app.composer.draft.text, close: () => app.composer.flush().then(() => app.link.close()) }
}

/** A FakeGateway with these threads; its addresses are the chats' ids. */
async function gateway(...titles: string[]) {
  const { gw, threads } = await sdkGateway(titles)
  return { gw, ids: Object.fromEntries(titles.map((title, i) => [title, threads[i]!])) }
}

/** A window on H7 0.6. The FakeGateway takes one connection at a time: close the one before first. */
async function sdkWindow(gw: FakeGateway, disk: Disk) {
  const link = new SdkServer(await fakeClient(gw), fakePorts([]), decoders)
  links.push(link)
  const app = new App(link, disk.native)
  await app.enter()
  const open = async (id: string) => {
    await waitFor(() => app.threads.get(id) !== undefined, "the thread listed")
    await app.session.open({ session_id: id, cwd: "/w", title: "" })
  }
  const close = async () => {
    await app.composer.flush()
    link.close()
    await gw.drop()
  }
  return { app, open, box: () => app.composer.draft.text, close }
}

const RED = { kind: "image", mark: "[Image #1]", image: { media_type: "image/png", data: "cmVk" } } as const

test("the next window has each draft where it was, with its pictures, and one that was sent or cleared is gone", async () => {
  const disk = new Disk()
  const { gw, ids } = await gateway("a", "b", "d")
  const first = await sdkWindow(gw, disk)
  first.app.composer.type("for a new thread")
  for (const name of ["a", "b", "d"]) {
    await first.open(ids[name]!)
    first.app.composer.type(`[Image #1] ${name}`, [RED])
  }
  await first.app.composer.flush()
  expect(disk.texts).toEqual({ _home: "for a new thread", 1: "[Image #1] a", 2: "[Image #1] b", 3: "[Image #1] d" })
  await first.app.composer.enter()
  await first.open(ids.b!)
  first.app.composer.type("")
  await waitFor(() => disk.files.size === 2, "two gone")
  await first.close()

  const next = await sdkWindow(gw, disk)
  expect(next.box()).toBe("for a new thread")
  await next.open(ids.a!)
  expect(next.app.composer.draft).toEqual({ text: "[Image #1] a", chips: [RED] })
  await next.open(ids.b!)
  expect(next.box()).toBe("")
  await next.open(ids.d!)
  expect(next.box()).toBe("")
})

test("a draft waits on disk until its chat is open again, in whatever thread, and under an id the chat had before", async () => {
  const disk = new Disk()
  const first = await window(server("a", "b"), disk)
  await first.open("a")
  first.app.composer.type("one")
  await first.open("b")
  first.app.composer.type("two")
  await first.close()
  // The server started anew: other threads, and neither chat is open.
  const mock = server("x")
  const next = await window(mock, disk)
  await next.open("x")
  next.app.composer.type("x's own")
  await next.app.composer.flush()
  expect(disk.texts).toEqual({ "c-a": "one", "c-b": "two", "c-x": "x's own" })
  mock.thread({ session_id: "y", chat_id: "c-a", title: "a", cwd: "/w" }, [{ kind: "user", text: "earlier" }])
  mock.thread({ session_id: "z", chat_id: "new", aliases: ["c-b"], title: "b", cwd: "/w" }, [{ kind: "user", text: "earlier" }])
  await next.app.list()
  await next.open("y")
  expect(next.box()).toBe("one")
  await next.open("z")
  expect(next.box()).toBe("two")
  await waitFor(() => disk.texts.new === "two" && !disk.files.has("c-b"), "its name now")
})

test("what was written for a thread the server did not keep is for a new thread again", async () => {
  const disk = new Disk()
  disk.files.set("s9", JSON.stringify({ draft: { text: "first words", chips: [] }, session_id: "s9", label: "" }))
  expect((await sdkWindow((await gateway("a")).gw, disk)).box()).toBe("first words")
})

test("a message whose thread was closed is brought back by Up in the next window too, until it is sent", async () => {
  const disk = new Disk()
  const mock = server("a", "b")
  const first = await window(mock, disk)
  await first.open("a")
  first.app.composer.type("not lost")
  await first.open("b")
  mock.closeThread("a")
  await waitFor(() => first.app.composer.said !== undefined, "said")
  await first.close()
  expect(Object.values(disk.texts)).toEqual(["not lost"])

  const next = await window(server("b"), disk)
  await next.open("b")
  next.app.composer.up()
  expect(next.box()).toBe("not lost")
  await next.app.composer.enter()
  await waitFor(() => disk.files.size === 0, "nothing left")
})

test("typing writes after a pause and not at every key, what goes is taken off at once", async () => {
  const disk = new Disk()
  const { app } = await sdkWindow((await gateway()).gw, disk)
  for (const text of ["h", "he", "hel", "hello"]) app.composer.type(text)
  await Bun.sleep(50)
  expect(disk.writes).toBe(0)
  await waitFor(() => disk.writes > 0, "written")
  expect([disk.texts, disk.writes]).toEqual([{ _home: "hello" }, 1])
  app.composer.type("")
  await Bun.sleep(20)
  expect(disk.files.size).toBe(0)
})

test("a connection made anew keeps what is on disk, also when it came before that was read", async () => {
  const disk = new Disk()
  const mock = server("a")
  disk.files.set("c-gone", JSON.stringify({ draft: { text: "waits", chips: [] }, chat_id: "c-gone", label: "" }))
  disk.files.set("_home", JSON.stringify({ draft: { text: "mine", chips: [] }, label: "" }))
  let let_go = () => {}
  const held = new Promise<void>((resolve) => (let_go = resolve))
  const { loadDrafts } = disk.native
  disk.native.loadDrafts = () => held.then(loadDrafts)
  const old = await made(mock, disk)
  const entering = old.enter()
  await Bun.sleep(5)
  const next = await made(mock, disk)
  next.takeOver(old)
  let_go()
  await Promise.all([entering, next.enter()])
  const third = await made(mock, disk)
  third.takeOver(next)
  await third.enter()
  expect(third.composer.draft.text).toBe("mine")
  await third.composer.flush()
  expect(disk.texts).toEqual({ _home: "mine", "c-gone": "waits" })
})

test("a file that is damaged or of a newer version stays as it is, and a full disk is told once", async () => {
  const disk = new Disk()
  const odd = ["{", "[]", '{"draft":{"text":1,"chips":[]},"label":""}', '{"draft":{"text":"a","chips":[{"kind":"video","mark":"x"}]},"label":""}', '{"draft":{"text":"a","chips":[]},"label":"","chat_id":"other"}']
  odd.forEach((text, i) => disk.files.set(`c${i}`, text))
  const { app, box } = await sdkWindow((await gateway()).gw, disk)
  expect(box()).toBe("")
  app.composer.type("hi")
  await app.composer.flush()
  expect([...disk.files.values()].slice(0, odd.length)).toEqual(odd)
  disk.full = true
  app.composer.type("hi there")
  await app.composer.flush()
  expect(app.composer.said).toEqual({ text: "This draft is not kept on disk: no space left", level: "warn" })
  app.composer.type("hi there again")
  await app.composer.flush()
  expect(app.composer.said).toBeUndefined()
})

test("nothing on disk is touched before it was read", async () => {
  const disk = new Disk()
  disk.files.set("c", "x")
  const drafts = new DraftsOnDisk(disk.native)
  drafts.keep([])
  await drafts.flush()
  expect(disk.files.size).toBe(1)
})

test("a draft's name is one the core takes, on both links", () => {
  const named = (session_id?: string, up?: string) => nameOf({ draft: { text: "", chips: [] }, session_id, up, label: "" })
  expect(named()).toBe("_home")
  expect(named("0b1c-2d_3")).toBe("0b1c-2d_3")
  expect(named("h7://ann/box/thread/01a2bda1")).toBe("01a2bda1")
  // Whatever an id has in it, it names no other folder and no other draft.
  expect(named("h7://ann/box/thread/a.b")).toBe("a_2eb")
  expect(named("../x")).toBe("_2e_2e_2fx")
  expect(named("h7://ann/box/thread/01a2bda1", "u1")).toBe("_up-u1")
})
