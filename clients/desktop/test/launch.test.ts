// What the Rust core says of a server it started: which programs it will
// not find, up to the line over the thread.

import { afterEach, beforeEach, expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { declared } from "../src/connection/declare"
import { Link } from "../src/connection/link"
import { tauriTransport } from "../src/connection/tauri"
import { App } from "../src/state/app"
import { Start } from "../src/state/start"
import { waitFor } from "./helpers"
import { MockServer } from "./mock"

const hello = { protocol: 8, capabilities: [] }
let before: PropertyDescriptor | undefined
let lacks: string[] | undefined

beforeEach(() => {
  before = Object.getOwnPropertyDescriptor(globalThis, "window")
  const internals = {
    transformCallback: () => 1,
    unregisterCallback: () => {},
    invoke: async (command: string) => (command === "link_open" ? { link: 1, hello, ...(lacks && { lacks }) } : undefined),
  }
  Object.defineProperty(globalThis, "window", { value: { __TAURI_INTERNALS__: internals }, configurable: true, writable: true })
})

afterEach(() => {
  if (before) Object.defineProperty(globalThis, "window", before)
  else delete (globalThis as { window?: unknown }).window
})

test("what a new server lacks shows until it is read, or until another one lacks nothing", async () => {
  const start = new Start(
    () => Promise.reject(new Error("none")),
    () => {
      throw new Error("no app")
    },
  )
  const connect = async (said: string[] | undefined) => {
    lacks = said
    const transport = await tauriTransport(true, (programs) => start.lacking(programs))(declared(), { message() {}, closed() {} })
    transport.close()
    return start.lacks
  }
  expect(await connect(undefined)).toEqual([])
  expect(await connect(["claude"])).toEqual(["claude"])
  // The same server again, after a drop: what it lacks still stands.
  expect(await connect(undefined)).toEqual(["claude"])
  start.dismissLacks()
  expect(await connect(undefined)).toEqual([])
  expect(await connect(["claude"])).toEqual(["claude"])
  expect(await connect([])).toEqual([])
})

test("what one server lacks is not said of the next, which this window did not start", async () => {
  const mock = new MockServer()
  const open = () => Client.connect(mock.open)
  const start: Start = new Start(
    async () => {
      const client = await open()
      start.lacking(["claude"])
      return new Link(client, { connect: open, find: open })
    },
    (link) => new App(link, { openLink: async () => {} }),
  )
  await start.begin()
  try {
    expect(start.lacks).toEqual(["claude"])
    const back = async () => {
      let n = 0
      start.app!.link.onBack(() => n++)
      return () => waitFor(() => n > 0, "the connection")
    }
    // The same one after a drop.
    const again = await back()
    mock.drop()
    await again()
    expect(start.lacks).toEqual(["claude"])
    const another = await back()
    mock.stop()
    mock.start()
    await another()
    expect(start.lacks).toEqual([])
  } finally {
    start.app!.link.close()
  }
})
