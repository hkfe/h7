// The bundled plugins' floats and screens in the window, on the mock server
// with the core's rules (./mock_views.ts): where the focus goes and comes
// back to, what each key does, and what closes them.

import { afterEach, expect, test } from "bun:test"

import type { Event } from "../src/protocol"
import { waitFor } from "./helpers"
import { MockServer } from "./mock"
import { Clock, openWindow } from "./page"

let end = () => {}
afterEach(() => {
  end()
  end = () => {}
})

const turn = (said: string): Event[] => [{ kind: "user", text: said }, { kind: "text", text: "Done." }]
const BASH: Event = { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } } as Event

/** Two threads with chats, the first one shown, its text box with the keys. */
async function world(options: { narrow?: boolean } = {}) {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  mock.thread({ session_id: "one", chat_id: "c1", title: "Fix the rows" }, turn("Fix the rows"))
  mock.thread({ session_id: "two", chat_id: "c2", title: "Write docs", cwd: "/work/demo-fix-rows" }, turn("Write docs"))
  const w = await openWindow(mock, clock, "one", options)
  end = w.end
  const box = w.get("textarea")
  box.focus()
  const events = () => mock.received.flatMap((m) => (m.type === "view.event" ? [[m.event, m.value]] : []))
  /** Runs `/name` in the thread shown, as the text box does. */
  const run = async (name: string, args = "") => {
    const { session_id, cwd } = w.app.session.info!
    w.app.surfaces.runs(name, session_id)
    await w.app.link.request({ type: "command.run", session_id, cwd, name, args })
  }
  const opens = async (name: string, view: string) => {
    await run(name)
    await waitFor(() => w.app.surfaces.top?.view.startsWith(view) === true, `${view} to open`)
  }
  return { ...w, mock, clock, box, run, opens, events, told: () => w.app.tells.now?.text }
}

test("/rename: the field has the keys, Enter names the chat, and the text box has them again", async () => {
  const w = await world()
  await w.opens("rename", "chats/rename")
  expect(w.get(".surface").attributes.get("role")).toBe("dialog")
  expect(w.get(".surface").attributes.get("aria-label")).toBe("Rename this chat")
  expect(w.focused().tag).toBe("input")
  // Fast typing: only the newest value has to come, and before the Enter.
  for (const said of ["R", "Ro", "Rows"]) w.write(said)
  w.press("Enter")
  await waitFor(() => !w.has(".surface"), "the field to go")
  expect(w.mock.record("one").name).toBe("Rows")
  expect(w.events().at(-1)).toEqual(["key", "enter"])
  expect(w.events().at(-2)).toEqual(["change", "Rows"])
  expect(w.focused()).toBe(w.box)
})

test("/rename: a name the core refuses leaves the chat its name, and the field its text", async () => {
  const w = await world()
  w.mock.record("one").name = "Old name"
  await w.opens("rename", "chats/rename")
  // A browser stops typing and pasting there; set from elsewhere it may be longer.
  expect(w.focused().attributes.get("maxlength")).toBe("341")
  w.write("x".repeat(1100))
  await waitFor(() => w.told()?.includes("did not get that") === true, "the words")
  w.press("Enter")
  await w.settle()
  await w.settle()
  expect(w.events()).not.toContainEqual(["key", "enter"])
  expect(w.mock.record("one").name).toBe("Old name")
  expect(w.focused().value).toBe("x".repeat(1100))
  w.write("Rows")
  w.press("Enter")
  await waitFor(() => !w.has(".surface"), "the field to go")
  expect(w.mock.record("one").name).toBe("Rows")
})

test("the Enter that ends a word of an input method names nothing", async () => {
  const w = await world()
  await w.opens("rename", "chats/rename")
  w.press("Enter", { isComposing: true })
  w.press("Escape", { isComposing: true })
  await w.settle()
  expect(w.events()).toEqual([])
  expect(w.has(".surface")).toBe(true)
})

test("Esc closes and tells the plugin, and what it held up is not sent", async () => {
  const w = await world()
  await w.opens("rename", "chats/rename")
  w.write("R")
  w.write("Rows")
  w.press("Escape")
  expect(w.has(".surface")).toBe(false)
  expect(w.focused()).toBe(w.box)
  await w.settle()
  expect(w.events()).toEqual([["change", "R"], ["key", "esc"]])
  expect(w.mock.opened()).toEqual([])
  expect(w.mock.record("one").name).toBeUndefined()
})

test("the button closes too, and so does a press beside a float", async () => {
  const w = await world()
  await w.opens("rename", "chats/rename")
  w.get(".surface .float-foot button").click()
  expect(w.has(".surface")).toBe(false)
  await w.opens("rename", "chats/rename")
  w.pointer(w.get(".surface input"))
  expect(w.has(".surface")).toBe(true)
  w.pointer(w.get(".transcript"))
  expect(w.has(".surface")).toBe(false)
})

test("a view about one thread closes when another shows", async () => {
  const w = await world()
  await w.opens("rename", "chats/rename")
  await w.open("two")
  await waitFor(() => !w.has(".surface"), "the field to go")
  await w.settle()
  expect(w.mock.opened()).toEqual([])
})

test("a list that comes once another thread shows is closed at once", async () => {
  const w = await world()
  w.mock.slow.set("command.run", 20)
  const ran = w.run("backend")
  await w.open("two")
  await ran
  await w.settle()
  expect(w.has(".surface")).toBe(false)
  expect(w.mock.opened()).toEqual([])
})

test("a list that comes while another thread opens is closed at once, and takes no key of what is typed for that one", async () => {
  for (const name of ["backend", "rename"]) {
    const w = await world()
    w.mock.slow.set("command.run", 20)
    w.mock.slow.set("session.open", 80)
    const ran = w.run(name)
    const opened = w.open("two")
    await ran
    await w.settle()
    expect(w.app.session.switching).toBeDefined()
    expect(w.has(".surface")).toBe(false)
    expect(w.focused()).toBe(w.box)
    await opened
  }
})

test("/usage: the tabs, the table, a thread's turns over it, and back", async () => {
  const w = await world()
  await w.opens("usage", "usage/usage")
  expect(w.get(".surface").attributes.get("class")).toContain("screen")
  // No box one cannot write in; its words come back with it.
  expect(w.get(".foot").attributes.has("data-covered")).toBe(true)
  // The table, not the tabs: there the arrows do most.
  expect(w.focused().attributes.get("role")).toBe("grid")
  const tab = () => w.get('.surface [role="tab"][aria-selected="true"]').textContent
  expect(tab()).toBe("Day")
  w.press("Tab")
  await waitFor(() => tab() === "Model", "the next tab")
  w.press("ArrowRight")
  expect(tab()).toBe("Thread")
  await w.settle()
  expect(w.focused().attributes.get("role")).toBe("grid")
  w.press("ArrowDown")
  w.press("Enter")
  await waitFor(() => w.all(".surface").length === 2, "the turns")
  // The one under it is out of reach.
  const [usage, turns] = w.all(".surface")
  expect(usage!.attributes.has("inert")).toBe(true)
  expect(turns!.contains(w.focused())).toBe(true)
  expect(turns!.textContent).toContain("Write docs · last 12 turns")
  // A row there does nothing: no event the core would refuse.
  const sent = w.events().length
  w.press("Enter")
  await w.settle()
  expect(w.events().length).toBe(sent)
  w.press("Escape")
  await w.settle()
  expect(w.all(".surface").length).toBe(1)
  expect(w.get(".surface").contains(w.focused())).toBe(true)
  w.press("Escape")
  expect(w.get(".foot").attributes.has("data-covered")).toBe(false)
  expect(w.focused()).toBe(w.box)
  await w.settle()
  expect(w.mock.opened()).toEqual([])
})

test("a letter meant for nothing in a view does not reach what is under it", async () => {
  const w = await world()
  await w.opens("usage", "usage/usage")
  expect(w.press("x").defaultPrevented).toBe(true)
  expect(w.focused()).not.toBe(w.box)
  w.press("r")
  await waitFor(() => w.get(".surface").textContent.includes("440k"), "the second reading")
})

test("/wt: Enter opens the live thread of a worktree, and says when there is none", async () => {
  const w = await world()
  await w.opens("wt", "worktrees/worktrees")
  w.press("End")
  w.press("Enter")
  await waitFor(() => w.told()?.includes("no live thread") === true, "the words")
  expect(w.has(".surface")).toBe(true)
  w.press("ArrowUp")
  w.press("Enter")
  await waitFor(() => w.app.session.info?.session_id === "two", "the other thread")
  expect(w.has(".surface")).toBe(false)
})

test("a row pressed opens it; the second press of a double one does nothing more", async () => {
  const w = await world()
  await w.opens("wt", "worktrees/worktrees")
  const row = w.all('.surface [role="row"]').find((one) => one.textContent.includes("old/parser"))!
  row.click(1)
  row.click(2)
  await waitFor(() => w.events().length > 1, "both events")
  await w.settle()
  expect(w.events()).toEqual([["select", "/work/demo-old"], ["activate", "/work/demo-old"]])
})

test("/backend: a digit chooses by the row's id, the system asks, and a no leaves the list", async () => {
  const w = await world()
  await w.opens("backend", "backend/pick")
  w.mock.confirm = () => "no"
  w.press("2")
  await waitFor(() => w.mock.asked.length === 1, "the dialog")
  await w.settle()
  expect(w.mock.asked[0]!.text).toContain("Codex: takes over this thread")
  expect(w.events()).toEqual([["select", "codex"], ["key", "enter"]])
  expect(w.has(".surface")).toBe(true)
  expect(w.told()).toBeUndefined()
  w.clock.time += 60_000
  w.mock.confirm = () => "yes"
  w.press("Enter")
  await waitFor(() => !w.has(".surface"), "the list to go")
  expect(w.mock.log("one").at(-1)).toMatchObject({ kind: "notice", text: expect.stringContaining("Codex") })
})

test("/backend: the agent the thread has and one that is off are said so, and nothing is asked", async () => {
  const w = await world()
  await w.opens("backend", "backend/pick")
  w.press("Enter")
  expect(w.told()).toBe("This thread is on Claude Code already")
  w.press("End")
  w.press("Enter")
  await w.settle()
  expect(w.told()).toBe("OpenCode is off: turn it on in config.toml")
  expect(w.mock.asked).toEqual([])
  expect(w.events()).toEqual([["select", "opencode"]])
  expect(w.has(".surface")).toBe(true)
})

test("/backend: the row chosen while the dialog was up is the one the next Enter is about", async () => {
  const w = await world()
  await w.opens("backend", "backend/pick")
  let no = (_: "no") => {}
  w.mock.confirm = () => new Promise((resolve) => (no = resolve))
  w.press("ArrowDown")
  w.press("Enter")
  await waitFor(() => w.mock.asked.length === 1, "the dialog")
  w.press("ArrowDown")
  no("no")
  await waitFor(() => w.events().some(([, value]) => value === "gemini"), "the choice")
  await w.settle()
  w.clock.time += 60_000
  w.press("Enter")
  await waitFor(() => w.mock.asked.length === 2, "the second dialog")
  expect(w.mock.asked[1]!.text).toContain("Gemini CLI")
  no("no")
})

test("a card answered with the mouse leaves the float and what was typed in it", async () => {
  const w = await world()
  await w.opens("rename", "chats/rename")
  w.write("Half a na")
  w.mock.play("one", BASH)
  await waitFor(() => w.has(".card"), "the card")
  w.pass()
  const answer = w.get(".card .answer")
  w.pointer(answer)
  answer.click()
  await waitFor(() => !w.has(".card"), "the answer")
  expect(w.mock.requests("session.approve").length).toBe(1)
  await w.settle()
  expect(w.get(".surface input").value).toBe("Half a na")
})

test("a segment has no field and no table, whatever its plugin draws", async () => {
  const w = await world()
  const field = { t: "TextField", p: { label: "Password", value: "", fallback: "a field" } }
  w.mock.openView("one", "mine/bar", { kind: "segment", bar: "top", order: 1 }, { t: "Row", p: {}, c: [field, { t: "Table", p: { columns: [{ key: "a" }], rows: [{ id: "a", cells: {} }], fallback: "a table" } }] })
  await waitFor(() => w.text('[data-bar="top"]').includes("a field"), "the segment")
  expect(w.text('[data-bar="top"]')).toContain("a table")
  expect(w.has('[data-bar="top"] input')).toBe(false)
  expect(w.has('[data-bar="top"] [role="grid"]')).toBe(false)
})

test("a card that comes takes the keys from a view, and gives them back", async () => {
  const w = await world()
  await w.opens("wt", "worktrees/worktrees")
  const view = w.get(".surface")
  expect(view.contains(w.focused())).toBe(true)
  w.mock.play("one", BASH)
  await waitFor(() => w.has(".card"), "the card")
  await w.settle()
  expect(view.contains(w.focused())).toBe(false)
  w.pass()
  w.press("y")
  await waitFor(() => !w.has(".card"), "the answer")
  expect(w.mock.requests("session.approve").length).toBe(1)
  await w.settle()
  expect(w.has(".surface")).toBe(true)
  expect(view.contains(w.focused())).toBe(true)
})

test("a view that opens while a card waits leaves it the keys", async () => {
  const w = await world()
  w.box.blur()
  w.mock.play("one", BASH)
  await waitFor(() => w.has(".card"), "the card")
  await w.opens("wt", "worktrees/worktrees")
  expect(w.get(".surface").contains(w.focused())).toBe(false)
  w.pass()
  w.press("y")
  await waitFor(() => !w.has(".card"), "the answer")
  await w.settle()
  expect(w.get(".surface").contains(w.focused())).toBe(true)
})

test("while a name is typed, a card takes no key of it", async () => {
  const w = await world()
  await w.opens("rename", "chats/rename")
  w.mock.play("one", BASH)
  await waitFor(() => w.has(".card"), "the card")
  w.pass()
  expect(w.focused().tag).toBe("input")
  w.press("y")
  w.write("y")
  await w.settle()
  expect(w.mock.requests("session.approve")).toEqual([])
  expect(w.has(".card")).toBe(true)
})

test("a server that starts again takes the views along, and what waited goes nowhere", async () => {
  const w = await world()
  await w.opens("rename", "chats/rename")
  w.mock.silent.add("view.event")
  w.write("R")
  w.write("Rows")
  w.press("Enter")
  w.mock.kill()
  await waitFor(() => !w.has(".surface"), "the field to go")
  const sent = w.events().length
  w.mock.silent.clear()
  w.mock.start()
  await waitFor(() => w.app.status === "connected" && w.app.session.info?.session_id === "one", "the next server")
  await w.settle()
  expect(w.events().length).toBe(sent)
  await w.opens("rename", "chats/rename")
  expect(w.focused().tag).toBe("input")
})

test("a float, split or screen this window does not know is closed and told", async () => {
  const w = await world()
  const text = { t: "Text", p: { text: "hello" } }
  w.mock.openView("one", "agents/thing", { kind: "float", focus: true }, text)
  await waitFor(() => w.told()?.includes("does not show") === true, "the words")
  // A known name on another kind of surface is not the one known.
  w.mock.openView("one", "chats/rename", { kind: "screen", title: "x" }, text)
  await w.settle()
  expect(w.has(".surface")).toBe(false)
  expect(w.focused()).toBe(w.box)
  expect(w.mock.opened()).toEqual([])
})

test("in a narrow window the chat list closes a view, and a view its panel's place", async () => {
  const w = await world({ narrow: true })
  await w.opens("usage", "usage/usage")
  w.press("t", { ctrlKey: true })
  await w.settle()
  expect(w.has(".surface")).toBe(false)
  expect(w.mock.opened()).toEqual([])
})

test("a plugin turned off: its command goes to nobody as words", async () => {
  const w = await world()
  w.mock.off.add("rename")
  w.app.composer.put({ text: "/rename Rows", chips: [] })
  await w.app.composer.enter()
  await waitFor(() => w.mock.requests("command.run").length === 1, "the command")
  await w.settle()
  expect(w.mock.requests("session.send")).toEqual([])
  expect(w.get(".main").textContent).toContain("the chats plugin is off")
})

const COLUMNS = [{ key: "name" }]
const noteRows = { t: "Table", p: { columns: COLUMNS, rows: [{ id: "a", cells: { name: "first" } }, { id: "b", cells: { name: "second" } }], selected: "a" } }

test("a float of the user's own plugin is drawn, takes its keys and presses after a yes, and closes", async () => {
  const w = await world()
  const asked: string[] = []
  w.mock.confirm = (dialog) => (asked.push(dialog.about), "yes")
  w.mock.openView("one", "notes/list", { kind: "float", focus: true, keys: ["x", "?"] }, noteRows)
  await waitFor(() => w.has(".surface"), "the float")
  expect(w.get(".surface").attributes.get("aria-label")).toBe("notes")
  expect(w.get(".surface").textContent).toContain("second")
  w.press("x")
  // Not the window's list of keys: the plugin asked for it.
  w.press("?")
  w.press("ArrowDown")
  await waitFor(() => w.events().length === 3, "the events")
  expect(w.events()).toEqual([["key", "x"], ["key", "?"], ["select", "b"]])
  expect(asked).toEqual(["plugin notes"])
  w.press("Escape")
  expect(w.has(".surface")).toBe(false)
  await w.settle()
  expect(w.mock.opened()).toEqual([])
})

test("/plugins: a key that changes plugins says where it works, and the filter that opens is typed in", async () => {
  const w = await world()
  const form = { t: "Form", p: { cancel: true }, c: [{ t: "TextField", p: { label: "/", value: "" } }] }
  const surface = { kind: "screen" as const, title: "h7 plugins", keys: ["/", "d", "enter", "tab"] }
  w.mock.openView("one", "manager/plugins", surface, { t: "Column", p: {}, c: [noteRows] })
  await waitFor(() => w.has(".surface"), "the list")
  w.press("d")
  expect(w.told()).toContain("in the terminal window only")
  await w.settle()
  expect(w.events()).toEqual([])
  w.mock.drawView("one", "manager/plugins", { t: "Column", p: {}, c: [form, noteRows] })
  await waitFor(() => w.has(".surface input"), "the filter")
  expect(w.focused().tag).toBe("input")
})

test("/mode alone opens the list at the foot", async () => {
  const w = await world()
  w.app.composer.put({ text: "/mode", chips: [] })
  await w.app.composer.enter()
  await waitFor(() => w.has('[role="menu"]'), "the list")
  expect(w.get('[role="menu"]').textContent).not.toContain("ypass")
  expect(w.mock.requests("command.run")).toEqual([])
})

test("a plugin's text goes into an empty box, and never over what is written", async () => {
  const w = await world()
  const compose = (arg: string) => w.mock.compose("one", arg)
  compose("/dispatch The list is empty")
  await waitFor(() => w.app.composer.draft.text !== "", "the text")
  expect(w.app.composer.draft.text).toBe("/dispatch The list is empty")
  compose("another")
  await waitFor(() => w.told()?.includes("something is written there") === true, "the words")
  expect(w.app.composer.draft.text).toBe("/dispatch The list is empty")
})
