// Renaming a chat from its title in the top bar, on the mock server.

import { afterEach, expect, test } from "bun:test"

import { nameFrom } from "../src/state/rename"
import { waitFor } from "./helpers"
import { MockServer } from "./mock"
import { Clock, openWindow } from "./page"

let end = () => {}
afterEach(() => {
  end()
  end = () => {}
})

const NAME = "button.title-name"
const FIELD = "input.title-field"

async function world(first: object = {}) {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  mock.thread({ session_id: "one", chat_id: "c1", title: "Fix the rows", ...first }, [{ kind: "user", text: "Fix the rows" }, { kind: "text", text: "Done." }])
  mock.thread({ session_id: "two", chat_id: "c2", title: "Write docs" })
  const w = await openWindow(mock, clock, "one")
  end = w.end
  const sent = () => mock.received.flatMap((m) => (m.type === "command.run" ? [[m.session_id, m.name, m.args]] : []))
  /** Opens the field and writes `name` in it. */
  const type = (name: string) => {
    // As a press does in WebKit.
    w.focused().blur()
    w.get(NAME).click()
    w.write(name)
  }
  return { ...w, mock, sent, type, title: () => w.text("h1.title"), told: () => w.app.tells.now?.text }
}

test("a press on the title makes it a field with the name; Enter names the chat, and the name shows at once", async () => {
  const w = await world()
  w.get(NAME).click()
  expect(w.focused()).toBe(w.get(FIELD))
  expect([w.focused().value, w.focused().selectionEnd]).toEqual(["Fix the rows", 12])
  w.write("Rows\u0007 of\n a CSV ")
  w.press("Enter")
  expect(w.has(FIELD)).toBe(false)
  expect(w.title()).toBe("Rows of a CSV")
  await w.settle()
  expect(w.sent()).toEqual([["one", "rename", "Rows of a CSV"]])
  expect(w.mock.record("one").name).toBe("Rows of a CSV")
  expect(w.title()).toBe("Rows of a CSV")
})

test("Enter on the title opens it too, and the title has the keys again after", async () => {
  const w = await world()
  w.get(NAME).focus()
  w.press("Enter")
  expect(w.focused()).toBe(w.get(FIELD))
  w.press("Escape")
  expect(w.focused()).toBe(w.get(NAME))
})

test("Esc puts the old name back and does no more; empty or unchanged sends nothing", async () => {
  const w = await world()
  w.type("Other")
  expect(w.press("Escape").defaultPrevented).toBe(true)
  expect(w.title()).toBe("Fix the rows")
  for (const same of ["", "  ", " Fix  the rows "]) {
    w.type(same)
    w.press("Enter")
    expect(w.title()).toBe("Fix the rows")
  }
  await w.settle()
  expect(w.sent()).toEqual([])
})

test("the Enter that ends a word of an input method saves nothing", async () => {
  const w = await world()
  w.type("Rows")
  w.press("Enter", { isComposing: true })
  expect(w.has(FIELD)).toBe(true)
})

test("leaving the field saves, once", async () => {
  const w = await world()
  w.type("Rows")
  w.get("textarea").focus()
  expect(w.title()).toBe("Rows")
  await w.settle()
  expect(w.sent()).toEqual([["one", "rename", "Rows"]])
  expect(w.focused()).toBe(w.get("textarea"))
})

test("another thread shown meanwhile: the name is for the one it was written for", async () => {
  const w = await world()
  w.type("Rows")
  await w.open("two")
  await waitFor(() => w.title() === "Write docs", "the other thread")
  await w.settle()
  expect(w.sent()).toEqual([["one", "rename", "Rows"]])
  expect(w.mock.record("two").name).toBeUndefined()
})

test("with the plugin off, or refused, it is told and the words are back in the field", async () => {
  const w = await world()
  w.mock.off.add("rename")
  w.type("Rows")
  w.press("Enter")
  await waitFor(() => w.has(FIELD), "the field")
  expect(w.told()).toBe("Could not rename the chat: the chats plugin is off")
  expect([w.focused(), w.focused().value]).toEqual([w.get(FIELD), "Rows"])
  w.press("Escape")
  expect(w.title()).toBe("Fix the rows")
  w.mock.off.clear()
  w.mock.refuse.set("command.run", { code: "internal", message: "the disk is full" })
  w.type("Rows")
  // Written on elsewhere: the keys stay there.
  w.get("textarea").focus()
  await waitFor(() => w.has(FIELD), "the field again")
  expect(w.told()).toContain("the disk is full")
  expect([w.get(FIELD).value, w.focused()]).toEqual(["Rows", w.get("textarea")])
})

test("a refusal that comes once another thread shows says which name was lost", async () => {
  const w = await world()
  w.mock.off.add("rename")
  w.type("Rows")
  await w.open("two")
  await waitFor(() => w.told() !== undefined, "the words")
  expect(w.told()).toContain("“Rows”")
  expect(w.has(FIELD)).toBe(false)
})

test("a rename from elsewhere shows, and leaves what is being written alone", async () => {
  const w = await world()
  w.mock.update("one", { name: "Rows", title: "Rows" })
  await waitFor(() => w.title() === "Rows", "the name")
  w.type("Mine")
  w.mock.update("one", { name: "Theirs", title: "Theirs" })
  await w.settle()
  expect(w.get(FIELD).value).toBe("Mine")
  w.press("Escape")
  expect(w.title()).toBe("Theirs")
})

test("no field at home, on a subagent's page, for a thread without a chat, or for one that has a plugin's name", async () => {
  const w = await world()
  w.mock.play("one", { kind: "agent", agent: { id: "a1", n: 1, name: "look", kind: "", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } })
  await waitFor(() => w.app.session.agents.length === 1, "the agent")
  w.app.session.view("a1")
  expect([w.title(), w.has(NAME)]).toEqual(["look", false])
  w.app.session.home()
  expect([w.text(".topbar h1"), w.has(NAME)]).toEqual(["Home", false])
  w.end()
  for (const first of [{ chat_id: undefined }, { background: { name: "review" } }]) {
    const other = await world(first)
    expect(other.has(NAME)).toBe(false)
    expect(other.has("h1.title")).toBe(true)
    other.end()
  }
  end = () => {}
})

test("a name is one line without control characters", () => {
  expect(nameFrom("\ta\u0000b\r\n c\u0085 ")).toBe("a b c")
})
