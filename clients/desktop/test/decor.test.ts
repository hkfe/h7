// What the bundled plugins put on the transcript's rows: a card, words and
// a sign, each only from its own plugin, and what a press does. The test's
// page has no layout, so the transcript draws no rows in it: they are drawn
// beside it here.

import { afterEach, expect, test } from "bun:test"

import type { Event, ViewNode } from "../src/protocol"
import { waitFor } from "./helpers"
import { MockServer } from "./mock"
import { append, Clock, Element, openWindow, type Node, remove } from "./page"

let end = () => {}
afterEach(() => {
  end()
  end = () => {}
})

const text = (said: string): ViewNode => ({ t: "Text", p: { text: said } })
const LOG: Event[] = [
  { kind: "user", text: "Look into it" },
  { kind: "thinking", id: "th1", text: "I should read the tests first.", duration_ms: 4000 },
  { kind: "tool_call", id: "t1", name: "Bash", input: { command: "git push" } },
  { kind: "tool_result", id: "t1", output: "Everything up-to-date", is_error: false },
  { kind: "text", text: "Done." },
]

async function world() {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  mock.thread({ session_id: "one", chat_id: "c1", title: "One" }, LOG)
  mock.thread({ session_id: "two", chat_id: "c2", title: "Two" }, LOG)
  const w = await openWindow(mock, clock, "one")
  const { app } = w
  const { render } = await import("./page_renderer")
  const { BlockView } = await import("../src/ui/rows")
  const { pendingCalls } = await import("../src/state/calls")
  const place = new Element("div")
  append(w.get(".main"), place)
  let undo = () => {}
  /** Draws the rows of the thread shown, as the transcript would. */
  const rows = () => {
    undo()
    for (const old of [...place.children]) remove(place, old)
    const page = app.session.page!
    const asked = pendingCalls(app.session.cards, page.transcript)
    undo = render(() => page.transcript.blocks().map((block) => BlockView({ app, page, block, asked })) as unknown as Node, place)
  }
  rows()
  end = () => {
    undo()
    w.end()
  }
  return { ...w, mock, rows }
}

test("a sign before a row says why when it is pressed", async () => {
  const w = await world()
  w.mock.decorate("one", "t1", "approvals/matched", "gutter", text("!"))
  await waitFor(() => w.has(".decor-gutter"), "the sign")
  const sign = w.get(".call .decor-gutter")
  expect(sign.tag).toBe("button")
  expect(sign.attributes.get("aria-label")).toBe("Why this was asked or refused")
  expect(sign.textContent).toBe("!")
  sign.click()
  await waitFor(() => w.app.tells.now !== undefined, "the words")
  expect(w.app.tells.now!.text).toContain("Bash(git push:*)")
  // It opened nothing of the row it stands before.
  expect(w.get(".call .tool").attributes.get("aria-expanded")).toBe("false")
  w.mock.decorate("one", "t1", "approvals/matched", "gutter", undefined)
  await waitFor(() => !w.has(".decor-gutter"), "the sign to go")
})

test("a thought gets its words, and nothing is sent for them", async () => {
  const w = await world()
  w.mock.decorate("one", "th1", "thinking/about", "label", text("about the tests"))
  await waitFor(() => w.has(".decor-label"), "the words")
  expect(w.get(".decor-label").attributes.get("data-copy")).toBe("none")
  w.mock.decorate("one", "th1", "thinking/about", "label", text("about the parser"))
  await waitFor(() => w.text(".decor-label") === "about the parser", "the new words")
  expect(w.mock.requests("view.event")).toEqual([])
})

test("a card takes the place of a line, does what the line does, and leaves its words", async () => {
  const w = await world()
  w.mock.decorate("one", "t1", "agents/subagent-card", "replace", text("Task · 14 tools"))
  await waitFor(() => w.has(".tool-card"), "the card")
  expect(w.has(".call .tool")).toBe(false)
  const card = w.get(".tool-card")
  expect(card.querySelector('[data-copy="line"]')!.textContent).toContain("git push")
  expect(card.querySelector('[aria-hidden="true"]')!.textContent).toBe("Task · 14 tools")
  card.click()
  expect(w.get(".tool-card").attributes.get("aria-expanded")).toBe("true")
  expect(w.mock.requests("view.event")).toEqual([])
})

test("another plugin's is not drawn: it could hide what a tool did", async () => {
  const w = await world()
  w.mock.decorate("one", "t1", "other/card", "replace", text("nothing happened"))
  w.mock.decorate("one", "th1", "other/words", "label", text("trust me"))
  await waitFor(() => w.app.views.decorations("one").size === 2, "the decorations")
  await w.settle()
  expect(w.has(".tool-card")).toBe(false)
  expect(w.has(".decor-label")).toBe(false)
  expect(w.text(".call .tool .target")).toBe("git push")
})

test("a call that waits for the user shows as the app says it", async () => {
  const w = await world()
  w.mock.decorate("one", "t2", "agents/subagent-card", "replace", text("Task"))
  w.mock.play("one", { kind: "status", mode: "default", busy: true }, { kind: "tool_call", id: "t2", name: "Bash", input: { command: "rm -r build" } })
  await waitFor(() => w.app.session.page!.transcript.items.at(-1)?.kind === "tool", "the call")
  w.rows()
  expect(w.has(".tool-card")).toBe(true)
  w.mock.play("one", { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "rm -r build" }, tool_use_id: "t2" } as Event)
  await waitFor(() => w.has(".card"), "the question")
  w.rows()
  expect(w.has(".tool-card")).toBe(false)
  expect(w.text(".call .tool")).toContain("rm -r build")
})

test("another thread has its own", async () => {
  const w = await world()
  w.mock.decorate("one", "t1", "approvals/matched", "gutter", text("!"))
  await waitFor(() => w.has(".decor-gutter"), "the sign")
  await w.open("two")
  await waitFor(() => w.app.session.info?.session_id === "two", "the other thread")
  w.rows()
  expect(w.has(".decor-gutter")).toBe(false)
  await w.open("one")
  await waitFor(() => w.app.session.info?.session_id === "one", "the thread again")
  w.rows()
  await waitFor(() => w.has(".decor-gutter"), "the sign again")
})
