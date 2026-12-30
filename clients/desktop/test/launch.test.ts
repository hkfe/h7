// What the Rust core says of a server it started: which programs it will
// not find, up to the line over the thread. From the core: wire.test.ts.

import { expect, test } from "bun:test"

import { App } from "../src/state/app"
import { Start } from "../src/state/start"
import { waitFor } from "./helpers"
import { MockServer } from "./mock_h7"
import { noNative } from "./sdk_fakes"

test("what a server lacks shows until it is read, or until another one lacks nothing", () => {
  const start = new Start(
    () => Promise.reject(new Error("none")),
    () => {
      throw new Error("no app")
    },
  )
  start.lacking(["claude"])
  start.dismissLacks()
  expect(start.lacks).toEqual([])
  start.lacking(["claude"])
  expect(start.lacks).toEqual(["claude"])
  start.lacking([])
  expect(start.lacks).toEqual([])
})

test("what one server lacks is not said once the window is on another", async () => {
  const mock = new MockServer()
  const start: Start = new Start(
    () => (start.lacking(["claude"]), mock.connect()),
    (link) => new App(link, noNative),
  )
  await start.begin()
  try {
    expect(start.lacks).toEqual(["claude"])
    let back = 0
    start.app!.link.onBack(() => back++)
    mock.drop()
    await waitFor(() => back > 0, "the connection")
    expect(start.lacks).toEqual([])
  } finally {
    start.app!.link.close()
  }
})
