// Context chips (design spec 10.4): the box over the composer, its keys,
// what a send takes, and the tags under a message the chips went with.

import { afterEach, expect, test } from "bun:test"

import type { MockClient as Client } from "../mock/client"
import { char } from "../src/input/key"
import type { Chip } from "../src/protocol"
import { App } from "../src/state/app"
import { chipsBox } from "../src/ui/chips"
import { plain } from "../src/view/text"
import { userItem } from "../src/view/transcript"
import { type World, press, type, waitFor, world } from "./helpers"

let w: World | undefined
let others: Client[] = []

afterEach(async () => {
  for (const c of others) c.close()
  others = []
  await w?.close()
  w = undefined
})

const failing: Omit<Chip, "id"> = { plugin: "git", title: "PR #212 · 2 failing checks", body: "error: tail\nline 2", kind: "log", sticky: false }

const text = (lines: ReturnType<typeof chipsBox>) => lines.map(plain)

test("the box shows each chip, and what tab does", () => {
  expect(chipsBox([], 60)).toEqual([])
  const chips: Chip[] = [
    { ...failing, id: 1 },
    { plugin: "usage", title: "limit at 96%", body: "", kind: "text", sticky: true, id: 2 },
  ]
  const shown = text(chipsBox(chips, 80))
  expect(shown[0]).toStartWith("┌ context ─")
  expect(shown[1]).toContain("[git: PR #212 · 2 failing checks ×] [usage: limit at 96% ×]")
  expect(shown.at(-1)).toContain(" tab chips ")
  expect(text(chipsBox(chips, 80, 1)).at(-1)).toContain("enter open · x remove · tab back")
  // Narrow: each chip on a row of its own, none hidden.
  const narrow = text(chipsBox(chips, 40))
  expect(narrow).toHaveLength(4)
  for (const row of narrow) expect(row.length).toBe(40)
})

test("a message keeps only what the user typed; the chips are tags", () => {
  const sent = '<context source="git: x">\nbody\n</context>\n\n<context source="usage: y">\n96\n</context>\n\nfix it'
  expect(userItem(sent, ["git: x", "usage: y"])).toEqual({ kind: "user", text: "fix it", context: ["git: x", "usage: y"] })
  expect(userItem("plain", [])).toEqual({ kind: "user", text: "plain" })
})

test("a chip shows in two windows, goes with the message, and then goes", async () => {
  w = await world()
  const id = w.app.session!.session_id
  const client = await w.server.connect()
  others.push(client)
  const second = new App(client, { cwd: "/work/demo", version: "0.1.0", now: () => 1_000_000, clipboard: async () => undefined })
  await second.openSession(id)

  w.server.attachChip(id, failing)
  await waitFor(() => w!.app.chips().length === 1 && second.chips().length === 1, "the chip in both windows")
  expect(second.chips()[0]!.title).toBe("PR #212 · 2 failing checks")

  type(w.app, "fix them")
  w.advance(5_000)
  press(w.app, "enter")
  await waitFor(() => w!.app.transcript.items.some((item) => item.kind === "user"), "the message")
  const user = w.app.transcript.items.find((item) => item.kind === "user")
  expect(user).toEqual({ kind: "user", text: "fix them", context: ["git: PR #212 · 2 failing checks"] })
  await waitFor(() => w!.app.chips().length === 0 && second.chips().length === 0, "the chip gone")
})

test("tab moves into the chips; enter opens one, x removes it", async () => {
  w = await world()
  const id = w.app.session!.session_id
  w.server.attachChip(id, failing)
  w.server.attachChip(id, { ...failing, title: "second", body: "two" })
  await waitFor(() => w!.app.chips().length === 2, "the chips")
  w.advance(5_000)

  press(w.app, "tab")
  expect(w.app.chipFocus).toBe(0)
  press(w.app, "right")
  expect(w.app.chipFocus).toBe(1)
  press(w.app, "enter")
  expect(w.app.pager?.title).toBe("git: second")
  expect(w.app.pager?.text()).toBe("two")
  w.app.pager = undefined

  w.app.key(char("x"))
  await waitFor(() => w!.app.chips().length === 1, "the chip removed")
  expect(w.server.received.some((m) => m.type === "session.chip_remove")).toBe(true)
  expect(w.app.chipFocus).toBe(0)
  expect(w.app.composer.text()).toBe("")

  // Any other key leaves the chips for the composer.
  w.app.key(char("h"))
  expect(w.app.chipFocus).toBeUndefined()
  expect(w.app.composer.text()).toBe("h")
})
