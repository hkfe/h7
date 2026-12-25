// The session's record and the chat lists: one source, the server's, and
// every view draws from it.

import { afterEach, expect, test } from "bun:test"

import type { Chat } from "../src/protocol"
import { ctrl } from "../src/input/key"
import { tabTitle, topLine } from "../src/ui/chrome"
import { frameText, screen } from "../src/ui/screen"
import { plain } from "../src/view/text"
import { demo, press, type, waitFor, type World, world } from "./helpers"

let w: World
afterEach(async () => {
  await w?.close()
})

const top = (w: World) => plain(topLine(w.app, 100, Date.now()))
const shown = (w: World) => frameText(screen(w.app, 100, 30)).join("\n")

// The owner: /rename said "renamed to ..." but the top line kept the first
// message, and the terminal's tab never showed the chat at all.
test("the top line and the tab show the server's title, newest record first", async () => {
  w = await world()
  type(w.app, "fix the build")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.title === "fix the build", "the first message as the title")
  expect(top(w)).toContain("fix the build")
  const id = w.app.session!.session_id
  w.server.record(id, { title: "Release prep", name: "Release prep" })
  await waitFor(() => top(w).includes("Release prep"), "the renamed title")
  expect(tabTitle(w.app)).toBe("Release prep · h7")
  // A record that arrives late, with an older rev, changes nothing.
  const rev = w.app.session!.rev
  const app = w.app as unknown as { event(m: unknown): void }
  app.event({ type: "event", session_id: id, seq: 0, event: { kind: "session_updated", session: { ...w.app.session!, rev: rev - 1, title: "old" } } })
  expect(top(w)).toContain("Release prep")
})

const chats: Chat[] = [
  { id: "new", title: "Newest chat", cwd: "$CWD", updated_at: 3000, pinned: false },
  { id: "mid", title: "Middle chat", cwd: "$CWD", updated_at: 2000, pinned: false },
  { id: "old", title: "Oldest chat", cwd: "$CWD", updated_at: 1000, pinned: true },
]

// Pins had no effect on the home screen: the list was sorted by time only,
// and nothing showed which chat was pinned.
test("home lists pinned chats first, marked, and follows a rename or pin made anywhere", async () => {
  w = await world({ ...demo, chats })
  await waitFor(() => w.app.recent.length === 3, "the recent chats")
  expect(w.app.recent.map((c) => c.id)).toEqual(["old", "new", "mid"])
  expect(shown(w)).toMatch(/1 {3}Oldest chat · pinned/)
  // Another window renames a chat that is not open here, and pins another.
  w.server.chatsChanged({ ...chats[1]!, title: "Renamed elsewhere", name: "Renamed elsewhere" })
  await waitFor(() => shown(w).includes("Renamed elsewhere"), "the rename")
  w.server.chatsChanged({ ...chats[0]!, pinned: true })
  await waitFor(() => w.app.recent[1]?.pinned === true, "the pin")
  expect(w.app.recent.map((c) => c.id)).toEqual(["new", "old", "mid"])
  // The chat picker shows the same.
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker?.kind === "chats", "the chat picker")
  w.server.chatsChanged({ ...chats[2]!, pinned: false, title: "Unpinned now" })
  await waitFor(() => shown(w).includes("Unpinned now"), "the picker to follow")
  expect(shown(w)).not.toMatch(/Unpinned now · pinned/)
})

// Nothing told a Codex chat from a Claude Code one.
test("home and the chat picker say which agent a chat runs on, and nothing for Claude Code", async () => {
  const backend = { id: "codex", name: "Codex" }
  const long = "A long title that does not fit in the column of recent chats"
  w = await world({ ...demo, chats: [{ ...chats[0]!, backend }, chats[1]!, { ...chats[2]!, title: long, backend }] })
  await waitFor(() => w.app.recent.length === 3, "the recent chats")
  for (const columns of [120, 80, 40]) {
    const home = frameText(screen(w.app, columns, 30))
    expect(home.find((row) => row.includes("Newest"))).toMatch(/2 {3}Newest chat · Codex ·* {2}\S+/)
    expect(home.find((row) => row.includes("Middle"))).toMatch(/3 {3}Middle chat ·+ {2}\S+/)
    expect(home.find((row) => row.includes("A lo"))).toMatch(/1 {3}A lo.*… · Codex · pinned ·* {2}\S+/)
  }
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker?.kind === "chats", "the chat picker")
  type(w.app, "codex")
  expect(shown(w)).toMatch(/❯ Newest chat · Codex +here/)
  expect(shown(w)).not.toMatch(/Middle chat +here/)
  // Opened, the thread's record says it too.
  press(w.app, "enter")
  await waitFor(() => w.app.session?.chat_id === "new", "the chat")
  expect(w.app.session?.backend).toEqual(backend)
})
