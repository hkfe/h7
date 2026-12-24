// Plugin pick-lists: one answered in any window closes everywhere, and one
// about a thread this window does not show still shows, named after it.

import { afterEach, expect, test } from "bun:test"

import { char } from "../src/input/key"
import { WINDOW_MS } from "../src/input/burst"
import { GUARD_MS } from "../src/state/app"
import type { SessionInfo } from "../src/protocol"
import { press, type, waitFor, type World, world } from "./helpers"

let w: World
afterEach(() => w?.close())

const options = [{ label: "Yes" }, { label: "No" }]
const replies = (w: World) => w.server.received.filter((m) => m.type === "ui.reply")
const shown = (w: World) => (w.app.picker?.kind === "pick" ? w.app.picker : undefined)

/** Sends a pick about `sessionId` (the shown thread, by default) and waits for it to arrive. */
async function pick(w: World, title: string, sessionId = w.app.session!.session_id): Promise<string> {
  const before = w.app.picks.length + (shown(w) ? 1 : 0)
  const id = w.server.ui({ kind: "pick", title, options }, sessionId)
  await waitFor(() => w.app.picks.length + (shown(w) ? 1 : 0) > before, title)
  return id
}

/** Sends `answered` for `uiId` and waits until a marker notice after it is taken in. */
async function answered(w: World, uiId: string) {
  w.server.ui({ kind: "answered", ui_id: uiId }, w.app.session!.session_id)
  w.server.ui({ kind: "notice", text: "after answered", level: "info" })
  await waitFor(() => JSON.stringify(w.app.transcript.items).includes("after answered"), "the answered piece")
}

test("answered_closes_the_open_pick", async () => {
  w = await world()
  const id = await pick(w, "Keep?")
  expect(shown(w)?.uiId).toBe(id)
  await answered(w, id)
  expect(w.app.picker).toBeUndefined()
  // Closed by another window's answer: this one sends none.
  expect(replies(w)).toEqual([])
})

test("answered_for_a_queued_pick_drops_it_from_the_queue", async () => {
  w = await world()
  const first = await pick(w, "First?")
  const second = await pick(w, "Second?")
  const third = await pick(w, "Third?")
  expect(shown(w)?.uiId).toBe(first)
  expect(w.app.picks.map((p) => p.uiId)).toEqual([second, third])
  await answered(w, second)
  expect(shown(w)?.uiId).toBe(first)
  expect(w.app.picks.map((p) => p.uiId)).toEqual([third])
  // Answering the shown one here opens the next waiting one.
  w.advance(GUARD_MS)
  press(w.app, "enter")
  expect(shown(w)?.uiId).toBe(third)
  await waitFor(() => replies(w).length === 1, "the reply")
  expect(replies(w)[0]).toMatchObject({ ui_id: first, value: 0 })
})

test("answered_for_an_unknown_id_is_ignored", async () => {
  w = await world()
  const id = await pick(w, "Keep?")
  await answered(w, "ui-nope")
  expect(shown(w)?.uiId).toBe(id)
  expect(w.app.picks).toEqual([])
})

test("a_pick_about_another_thread_shows_with_its_title", async () => {
  w = await world()
  const other = { ...w.app.session!, session_id: "other-thread", title: "Release prep" } as SessionInfo
  w.app.threads.set(other.session_id, other)
  const id = await pick(w, "Allow git?", "other-thread")
  expect(shown(w)?.uiId).toBe(id)
  expect(shown(w)?.title).toBe("Allow git? · Release prep")
  expect(shown(w)?.sessionId).toBe("other-thread")
  w.advance(GUARD_MS)
  press(w.app, "escape")
  await waitFor(() => replies(w).length === 1, "the reply")
  expect(replies(w)[0]).toMatchObject({ ui_id: id, value: null })
})

test("a_pick_about_this_thread_has_no_suffix", async () => {
  w = await world()
  await pick(w, "Keep?")
  expect(shown(w)?.title).toBe("Keep?")
  // Nor one about no thread at all.
  w.advance(GUARD_MS)
  press(w.app, "escape")
  w.server.ui({ kind: "pick", title: "Anywhere?", options })
  await waitFor(() => shown(w)?.title !== undefined, "the sessionless pick")
  expect(shown(w)?.title).toBe("Anywhere?")
})

test("a_pick_takes_no_enter_esc_or_number_until_its_guard_ends", async () => {
  w = await world()
  const id = await pick(w, "Allow?")
  // A reflex Enter, Esc or number right after it shows does not answer it.
  press(w.app, "enter")
  press(w.app, "escape")
  press(w.app, char("2"))
  expect(shown(w)?.uiId).toBe(id)
  expect(shown(w)?.picker.selected).toBe(0)
  w.advance(GUARD_MS)
  press(w.app, char("2"))
  press(w.app, "enter")
  expect(shown(w)).toBeUndefined()
  await waitFor(() => replies(w).length === 1, "the reply")
  expect(replies(w)[0]).toMatchObject({ ui_id: id, value: 1 })
})

test("typing when a pick shows neither answers nor filters it, and holds its guard", async () => {
  w = await world()
  const id = await pick(w, "Allow?")
  type(w.app, "fix the build")
  // Fast typing comes as a paste.
  w.app.paste("fix the build")
  expect(shown(w)?.picker.filter).toBe("")
  // Still typing: the guard runs from the last character.
  w.advance(GUARD_MS - 1)
  type(w.app, "x")
  w.advance(GUARD_MS - 1)
  press(w.app, "enter")
  expect(shown(w)?.uiId).toBe(id)
  expect(replies(w)).toEqual([])
  w.advance(1)
  press(w.app, "enter")
  await waitFor(() => replies(w).length === 1, "the reply")
  expect(replies(w)[0]).toMatchObject({ ui_id: id, value: 0 })
})

// A fast run held by paste detection was judged when it was handed on,
// up to WINDOW_MS later: one that began just before the guard ended filtered the pick.
test("a paste held by paste detection meets a pick's guard by when it began", async () => {
  w = await world()
  const id = await pick(w, "Allow?")
  w.advance(GUARD_MS - 5)
  for (const c of "No!") w.app.input(char(c))
  w.advance(WINDOW_MS + 1)
  w.app.tick()
  expect(shown(w)?.uiId).toBe(id)
  expect(shown(w)?.picker.filter).toBe("")
  expect(shown(w)?.picker.selected).toBe(0)
})

test("the chat picker does not drop an open pick: it comes back after", async () => {
  w = await world()
  const id = await pick(w, "Allow?")
  // A script's resume action, or a Ctrl+R whose chat list came after the pick.
  await w.app.openChatPicker()
  expect(w.app.picker?.kind).toBe("chats")
  expect(w.app.picks.map((p) => p.uiId)).toEqual([id])
  press(w.app, "escape")
  w.advance(GUARD_MS)
  expect(shown(w)?.uiId).toBe(id)
  expect(shown(w)?.title).toBe("Allow?")
  expect(replies(w)).toEqual([])
})
