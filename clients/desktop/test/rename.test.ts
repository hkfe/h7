// Renaming a chat from its title in the top bar, on H7 0.6: `/rename` is
// commands.run, and the name shown is the Thread node's title.

import { afterEach, expect, test } from "bun:test"

import { nameFrom } from "../src/state/rename"
import { waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"
import { say } from "./sdk_fakes"

let end = () => {}
afterEach(() => {
  end()
  end = () => {}
})

const NAME = "button.title-name"
const FIELD = "input.title-field"

async function world() {
  const w = await openSdkWindow(new Clock(), ["Fix the rows", "Write docs"], 1)
  end = w.end
  const [one, two] = w.threads as [string, string]
  /** What /rename was run with, by thread. */
  const runs: [string | undefined, string, string | undefined][] = []
  /** What the next ones answer; by default the chats plugin takes it and names the thread. */
  let answer: () => Promise<{ handled: boolean }> = async () => ({ handled: true })
  w.ports.runCommand = async (req) => {
    runs.push([req.thread, req.name, req.args])
    const done = await answer()
    if (done.handled && req.thread) w.gw.set(req.thread, "Thread", "title", req.args ?? "", req.thread)
    return done
  }
  /** Opens the field and writes `name` in it. */
  const type = (name: string) => {
    // As a press does in WebKit.
    w.focused().blur()
    w.get(NAME).click()
    w.write(name)
  }
  /** Named elsewhere: a 0.6 thread's name is its title. */
  const named = (thread: string, name: string) => w.gw.set(thread, "Thread", "title", name, thread)
  return {
    ...w,
    one,
    two,
    runs,
    answer: (next: typeof answer) => void (answer = next),
    named,
    sent: async () => {
      await w.settle()
      return runs
    },
    type,
    title: () => w.text("h1.title"),
    told: () => w.app.tells.now?.text,
  }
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
  expect(await w.sent()).toEqual([[w.one, "rename", "Rows of a CSV"]])
  await waitFor(() => w.app.session.info?.title === "Rows of a CSV", "the name in the tree")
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
  expect(await w.sent()).toEqual([])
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
  expect(await w.sent()).toEqual([[w.one, "rename", "Rows"]])
  expect(w.focused()).toBe(w.get("textarea"))
})

test("another thread shown meanwhile: the name is for the one it was written for", async () => {
  const w = await world()
  w.type("Rows")
  await w.open(w.two)
  await waitFor(() => w.title() === "Write docs", "the other thread")
  expect(await w.sent()).toEqual([[w.one, "rename", "Rows"]])
  expect(w.app.threads.get(w.two)?.title).toBe("Write docs")
})

test("with the plugin off, or refused, it is told and the words are back in the field", async () => {
  const w = await world()
  w.answer(async () => ({ handled: false }))
  w.type("Rows")
  w.press("Enter")
  await waitFor(() => w.has(FIELD), "the field")
  expect(w.told()).toBe("Could not rename the chat: the chats plugin is off")
  expect([w.focused(), w.focused().value]).toEqual([w.get(FIELD), "Rows"])
  w.press("Escape")
  expect(w.title()).toBe("Fix the rows")
  w.answer(async () => {
    throw new Error("the disk is full")
  })
  w.type("Rows")
  // Written on elsewhere: the keys stay there.
  w.get("textarea").focus()
  await waitFor(() => w.has(FIELD), "the field again")
  expect(w.told()).toContain("the disk is full")
  expect([w.get(FIELD).value, w.focused()]).toEqual(["Rows", w.get("textarea")])
})

test("a refusal that comes once another thread shows says which name was lost", async () => {
  const w = await world()
  w.answer(async () => ({ handled: false }))
  w.type("Rows")
  await w.open(w.two)
  await waitFor(() => w.told() !== undefined, "the words")
  expect(w.told()).toContain("“Rows”")
  expect(w.has(FIELD)).toBe(false)
})

test("a rename from elsewhere shows, and leaves what is being written alone", async () => {
  const w = await world()
  w.named(w.one, "Rows")
  await waitFor(() => w.title() === "Rows", "the name")
  w.type("Mine")
  w.named(w.one, "Theirs")
  await waitFor(() => w.app.session.info?.title === "Theirs", "the other name")
  expect(w.get(FIELD).value).toBe("Mine")
  w.press("Escape")
  expect(w.title()).toBe("Theirs")
})

test("no field at home, nor on a subagent's page", async () => {
  const w = await world()
  say(w.gw, { kind: "agent", agent: { id: "a1", n: 1, name: "look", kind: "", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } } as never, w.one)
  await waitFor(() => w.app.session.agents.length === 1, "the agent")
  w.app.session.view("a1")
  expect([w.title(), w.has(NAME)]).toEqual(["look", false])
  w.app.session.home()
  expect([w.text(".topbar h1"), w.has(NAME)]).toEqual(["Home", false])
})

test("a name is one line without control characters", () => {
  expect(nameFrom("\ta\u0000b\r\n c\u0085 ")).toBe("a b c")
})
