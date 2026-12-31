import { afterEach, expect, test } from "bun:test"

import { completedLine } from "../src/input/composer"
import { press, type, waitFor, type World, world } from "./helpers"

let w: World
afterEach(() => w?.close())

test("Tab takes the one line, or as far as every line agrees", () => {
  expect(completedLine(["/review main"], "/review m")).toBe("/review main ")
  expect(completedLine(["/review main", "/review master"], "/review m")).toBe("/review ma")
  // Nothing more agreed than is typed: Tab adds nothing.
  expect(completedLine(["/review main", "/review next"], "/review ")).toBeUndefined()
  expect(completedLine([], "/review ")).toBeUndefined()
})

/** A world whose server completes `/review <TAB>` from a plugin, recording what it was asked. */
async function reviewWorld(lines: string[]) {
  w = await world()
  const asked: [string, string | undefined][] = []
  Object.assign(w.client, {
    completeArg: async (line: string, thread?: string) => {
      asked.push([line, thread])
      return lines.filter((l) => l.startsWith(line)).map((l) => ({ line: l, value: l.split(" ").at(-1)! }))
    },
  })
  return asked
}

test("the TUI completes /review <TAB> from the server's completions", async () => {
  const asked = await reviewWorld(["/review main", "/review master", "/review next"])
  type(w.app, "/review ")
  press(w.app, "tab")
  await waitFor(() => asked.length === 1, "the completion asked")
  expect(asked[0]).toEqual(["/review ", w.app.session?.session_id])
  // Three choices agree on nothing more: the line stays.
  await Bun.sleep(5)
  expect(w.app.composer.text()).toBe("/review ")
  type(w.app, "m")
  press(w.app, "tab")
  await waitFor(() => w.app.composer.text() === "/review ma", "the shared part")
  type(w.app, "i")
  press(w.app, "tab")
  await waitFor(() => w.app.composer.text() === "/review main ", "the one choice")
})

test("a line edited while the completion is on its way is kept", async () => {
  await reviewWorld(["/review main"])
  type(w.app, "/review m")
  press(w.app, "tab")
  type(w.app, "x")
  await Bun.sleep(10)
  expect(w.app.composer.text()).toBe("/review mx")
})

test("Tab on an argument with nothing to complete goes to the chips, and leaves them", async () => {
  w = await world()
  const asked: string[] = []
  let completes = false
  Object.assign(w.client, {
    completeArg: async (line: string) => {
      asked.push(line)
      return []
    },
    completesArg: () => completes,
  })
  w.server.attachChip(w.app.session!.session_id, { plugin: "git", title: "PR", body: "", kind: "text", sticky: false })
  await waitFor(() => w.app.chips().length === 1, "the chip")
  w.advance(5_000)
  type(w.app, "/note some ")
  press(w.app, "tab")
  expect(w.app.chipFocus).toBe(0)
  // In the chips, Tab moves back out even where an argument completes.
  completes = true
  press(w.app, "tab")
  expect(w.app.chipFocus).toBeUndefined()
  expect(asked).toEqual([])
})
