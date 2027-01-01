// Plugin views in the transcript (protocol 8): decorations on a thread's
// rows (replace, below, label, gutter) and custom rows, as the server
// mounts them; transcript mode (Esc in an empty input) moves a cursor
// over the rows, and Enter activates the decorations of the row it is on.

import { expect, test } from "bun:test"
import { join } from "node:path"

import { withView } from "../mock/view"
import type { Event, ViewNode, ViewSurface } from "../src/model"
import { GUARD_MS, pendingCalls } from "../src/state/app"
import type { Card } from "../src/state/cards"
import { frameText, screen } from "../src/ui/screen"
import { statusLine } from "../src/ui/chrome"
import { Transcript, batchKey } from "../src/view/transcript"
import { decorOf } from "../src/view/decorations"
import { Views } from "../src/view/store"
import { plain } from "../src/view/text"
import type { Tool } from "../src/view/tools"
import { type World, press, type, waitFor, world } from "./helpers"

const text = (s: string): ViewNode => ({ t: "Text", p: { text: s } })

/** A chat with a message, a tool and an answer, played into `w`'s thread. */
async function chat(w: World): Promise<string> {
  const id = w.app.session!.session_id
  const events: Event[] = [
    { kind: "user", text: "list the files" },
    { kind: "tool_call", id: "t1", name: "Bash", input: { command: "ls" } },
    { kind: "tool_result", id: "t1", output: "README.md\n", is_error: false },
    { kind: "text", text: "One file." },
    { kind: "turn_ended", usage: {}, cost_usd: 0.01, duration_ms: 1, context_used: 1, context_window: 2 },
  ]
  for (const event of events) w.server.play(id, event)
  await waitFor(() => w.app.transcript.items.some((i) => i.kind === "assistant" && i.done), "the chat")
  // The answer typed out in full.
  screen(w.app, 80, 30)
  w.advance(60_000)
  return id
}

/** Mounts `tree` as view `view` on `surface` in every window. */
function mount(w: World, view: string, surface: ViewSurface, tree: ViewNode) {
  w.server.rawView({ type: "view.mount", view, window: 1, surface, rev: 1, tree })
}

const chatText = (w: World) => frameText(screen(w.app, 80, 30)).join("\n")

test("a replace draws instead of the row, below under it, a label after it and a gutter left of it", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    expect(chatText(w)).toContain("ls")
    mount(w, "agents/card#w1#d:t1", { kind: "decoration", session_id: id, row: "t1", place: "replace" }, text("[card for t1]"))
    mount(w, "notes/n#w1#d:t1", { kind: "decoration", session_id: id, row: "t1", place: "below" }, text("a note under it"))
    mount(w, "auto/title#w1#d:user:1", { kind: "decoration", session_id: id, row: "user:1", place: "label" }, text("(asked once)"))
    mount(w, "pins/pin#w1#d:assistant:1", { kind: "decoration", session_id: id, row: "assistant:1", place: "gutter" }, text("*"))
    // Another thread's decoration draws nothing here.
    mount(w, "x/y#w1#d:t1", { kind: "decoration", session_id: "elsewhere", row: "t1", place: "below" }, text("not here"))
    await waitFor(() => w.app.views.size === 5, "the mounts")
    const rows = frameText(screen(w.app, 80, 30))
    const card = rows.findIndex((r) => r.includes("[card for t1]"))
    expect(card).toBeGreaterThan(0)
    expect(rows[card + 1]).toContain("a note under it")
    expect(rows.join("\n")).not.toContain("not here")
    // The base row is gone: no `ls` command row left.
    expect(rows.some((r) => r.includes("● ") && r.includes("ls"))).toBe(false)
    expect(rows.find((r) => r.includes("list the files"))).toContain("(asked once)")
    expect(rows.find((r) => r.includes("One file."))).toStartWith("*")
  } finally {
    await w.close()
  }
})

test("a custom row goes after its entry's block, or at the end", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    mount(w, "todo/list#w1#r", { kind: "row", session_id: id, after: "t1" }, text("3 todos left"))
    mount(w, "todo/end#w1#r", { kind: "row", session_id: id }, text("the end row"))
    await waitFor(() => w.app.views.size === 2, "the mounts")
    const rows = frameText(screen(w.app, 80, 30))
    const at = (s: string) => rows.findIndex((r) => r.includes(s))
    expect(at("3 todos left")).toBeGreaterThan(at("ls"))
    expect(at("3 todos left")).toBeLessThan(at("One file."))
    expect(at("the end row")).toBeGreaterThan(at("One file."))
  } finally {
    await w.close()
  }
})

test("transcript mode: Esc enters, j and k move, Enter activates the row's decorations, Esc leaves", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    mount(w, "agents/card#w1#d:t1", { kind: "decoration", session_id: id, row: "t1", place: "replace" }, text("[card]"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    press(w.app, "escape")
    // The last row: the answer.
    expect(w.app.cursor).toEqual({ item: 2 })
    expect(plain(statusLine(w.app, 100))).toContain("transcript")
    expect(chatText(w)).toContain("›• One file.")
    type(w.app, "k")
    expect(w.app.cursor).toEqual({ item: 1 })
    // A replaced row shows the cursor where its gutter is.
    expect(chatText(w)).toContain("›[card]")
    press(w.app, "enter")
    await waitFor(() => w.server.received.some((m) => m.type === "view.event"), "the activate")
    const event = w.server.received.find((m) => m.type === "view.event")
    expect(event).toMatchObject({ type: "view.event", view: "agents/card#w1#d:t1", node: [], event: "activate", rev: 1 })
    // `?` says which plugin drew it.
    type(w.app, "?")
    expect(w.app.toastText()).toContain("agents")
    // Ctrl+O opens the real row, not the card.
    press(w.app, { name: "char", char: "o", ctrl: true })
    expect(w.app.pager).toBeDefined()
    press(w.app, "escape")
    expect(w.app.pager).toBeUndefined()
    // j moves down; at the bottom it stays.
    type(w.app, "jjj")
    expect(w.app.cursor).toEqual({ item: 2 })
    press(w.app, "escape")
    expect(w.app.cursor).toBeUndefined()
    expect(plain(statusLine(w.app, 100))).not.toContain("transcript")
  } finally {
    await w.close()
  }
})

test("ctrl+o in transcript mode opens the focused tool, not the newest", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    w.server.play(id, { kind: "tool_call", id: "t2", name: "Bash", input: { command: "ls docs" } })
    w.server.play(id, { kind: "tool_result", id: "t2", output: "LICENSE\n", is_error: false })
    await waitFor(() => w.app.transcript.items.some((i) => i.kind === "tool" && i.tool.id === "t2"), "the second tool")
    press(w.app, "escape")
    type(w.app, "kk")
    expect(w.app.cursor).toEqual({ item: 1 })
    press(w.app, { name: "char", char: "o", ctrl: true })
    expect(w.app.pager).toBeDefined()
    const page = frameText(screen(w.app, 80, 30)).join("\n")
    expect(page).toContain("README.md")
    expect(page).not.toContain("LICENSE")
  } finally {
    await w.close()
  }
})

test("in transcript mode, typing leaves it and types; Enter on a row with no decoration folds it", async () => {
  const w = await world()
  try {
    await chat(w)
    press(w.app, "escape")
    type(w.app, "k")
    expect(w.app.cursor).toEqual({ item: 1 })
    expect(w.app.isExpanded(1)).toBe(false)
    press(w.app, "enter")
    expect(w.app.isExpanded(1)).toBe(true)
    expect(w.server.received.some((m) => m.type === "view.event")).toBe(false)
    type(w.app, "hi")
    expect(w.app.cursor).toBeUndefined()
    expect(w.app.composer.text()).toBe("hi")
    // With text typed, Esc does not enter it.
    press(w.app, "escape")
    expect(w.app.cursor).toBeUndefined()
  } finally {
    await w.close()
  }
})

test("in transcript mode, a reflex Enter just after a card closes waits out the guard", async () => {
  const w = await world()
  try {
    await chat(w)
    press(w.app, "escape")
    type(w.app, "k")
    expect(w.app.cursor).toEqual({ item: 1 })
    w.app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "ls" } })
    w.app.guardLeft()
    w.advance(GUARD_MS)
    // The card is answered: the input is in front again, and its guard starts.
    w.app.cards.shift()
    w.app.guardLeft()
    press(w.app, "enter")
    expect(w.app.isExpanded(1)).toBe(false)
    expect(w.app.cursor).toEqual({ item: 1 })
    w.advance(GUARD_MS)
    press(w.app, "enter")
    expect(w.app.isExpanded(1)).toBe(true)
  } finally {
    await w.close()
  }
})

test("a replaced answer: ? says ctrl+o shows the real row, and ctrl+o shows the answer's own text", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    mount(w, "pins/card#w1#d:assistant:1", { kind: "decoration", session_id: id, row: "assistant:1", place: "replace" }, text("[pinned]"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    expect(chatText(w)).not.toContain("One file.")
    press(w.app, "escape")
    expect(w.app.cursor).toEqual({ item: 2 })
    type(w.app, "?")
    expect(w.app.toastText()).toContain("ctrl+o shows the real row")
    press(w.app, { name: "char", char: "o", ctrl: true })
    expect(w.app.pager?.title).toBe("answer")
    expect(frameText(screen(w.app, 80, 30)).join("\n")).toContain("One file.")
  } finally {
    await w.close()
  }
})

test("Enter on a row with decorations but no replace activates them and folds it, as a click does", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    mount(w, "pins/pin#w1#d:t1", { kind: "decoration", session_id: id, row: "t1", place: "gutter" }, text("*"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    press(w.app, "escape")
    type(w.app, "k")
    expect(w.app.cursor).toEqual({ item: 1 })
    expect(w.app.isExpanded(1)).toBe(false)
    press(w.app, "enter")
    await waitFor(() => w.server.received.some((m) => m.type === "view.event"), "the activate")
    expect(w.server.received.find((m) => m.type === "view.event")).toMatchObject({ view: "pins/pin#w1#d:t1", event: "activate" })
    expect(w.app.isExpanded(1)).toBe(true)
  } finally {
    await w.close()
  }
})

test("a click on a replaced row activates it instead of folding it", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    mount(w, "agents/card#w1#d:t1", { kind: "decoration", session_id: id, row: "t1", place: "replace" }, text("[card]"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    w.app.click(1)
    await waitFor(() => w.server.received.some((m) => m.type === "view.event"), "the activate")
    expect(w.app.isExpanded(1)).toBe(false)
    // A custom row's lines belong to no item.
    w.app.click(Number.NaN)
  } finally {
    await w.close()
  }
})

test("a click on a custom row activates its view, as Enter on it does", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    mount(w, "todo/list#w1#r", { kind: "row", session_id: id, after: "t1" }, text("3 todos left"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    const frame = screen(w.app, 80, 30)
    const row = frameText(frame).findIndex((r) => r.includes("3 todos left"))
    const owner = frame.owners[row - frame.chatTop]
    expect(owner).toBe("todo/list#w1#r")
    w.app.click(owner!)
    await waitFor(() => w.server.received.some((m) => m.type === "view.event"), "the activate")
    expect(w.server.received.find((m) => m.type === "view.event")).toMatchObject({ view: "todo/list#w1#r", event: "activate" })
  } finally {
    await w.close()
  }
})

test("in transcript mode, Esc stops a turn that started after the mode began", async () => {
  const w = await world()
  try {
    await chat(w)
    press(w.app, "escape")
    expect(w.app.cursor).toBeDefined()
    const interrupts = () => w.server.received.filter((m) => m.type === "session.interrupt").length
    // Idle, the Esc that entered the mode also asked the server to cancel a resume wait.
    await waitFor(() => interrupts() === 1, "the first interrupt")
    // A turn starts elsewhere while the mode is on.
    w.app.session!.busy = true
    press(w.app, "escape")
    expect(w.app.cursor).toBeUndefined()
    await waitFor(() => interrupts() === 2, "the interrupt")
  } finally {
    await w.close()
  }
})

test("entry ids count the server's items; targets skip what draws nothing and fold a batch into one", () => {
  const t = new Transcript()
  const events: Event[] = [
    { kind: "user", text: "a" },
    { kind: "thinking_delta", text: "" },
    { kind: "tool_call", id: "t1", name: "Read", input: {} },
    { kind: "tool_call", id: "t2", name: "Read", input: {} },
    { kind: "tool_call", id: "t3", name: "Read", input: {} },
    { kind: "tool_result", id: "t1", output: "", is_error: false },
    { kind: "tool_result", id: "t2", output: "", is_error: false },
    { kind: "tool_result", id: "t3", output: "", is_error: false },
    { kind: "text", text: "b" },
    { kind: "notice", text: "n", level: "info" },
  ]
  for (const e of events) t.apply(e)
  t.notice("own")
  expect(t.entryIds()).toEqual(["user:1", undefined, "t1", "t2", "t3", "assistant:1", "notice:1", undefined])
  const targets = t.targets([{ view: "p/r#w1#r", after: "t2", lines: () => [] }])
  expect(targets).toEqual([{ item: 0 }, { item: 1 }, { item: batchKey(2) }, { custom: "p/r#w1#r" }, { item: 5 }, { item: 6 }, { item: 7 }])
})

test("a row that waits on an approval is not replaced, even before the server says so", () => {
  const t = new Transcript()
  // As h7-server sends it: with its view.
  t.apply(withView({ kind: "tool_call", id: "t1", name: "Bash", input: { command: "ls" } }))
  const decor = () => ({ replace: () => [[{ text: "[card]" }]], below: [() => [[{ text: "a note" }]]], label: [] })
  const drawn = (waiting: boolean) => t.rows(60, { decor, waiting: () => waiting }).lines.map((l) => plain(l)).join("\n")
  expect(drawn(false)).toContain("[card]")
  const waits = drawn(true)
  expect(waits).not.toContain("[card]")
  expect(waits).toContain("ls")
  expect(waits).toContain("a note")
})

test("a replaced message of yours starts at the chat's column, and the mark keeps the plugin's first cell", () => {
  const t = new Transcript()
  t.apply({ kind: "user", text: "hi" })
  const decor = () => ({ replace: () => [[{ text: "[card]" }]], below: [() => [[{ text: "a note" }]]], label: [] })
  const drawn = (hints: boolean) => t.rows(60, { decor, hints }).lines.map((l) => plain(l))
  expect(drawn(false).slice(0, 2)).toEqual([" [card]", " a note"])
  expect(drawn(true)[0]).toBe("◇[card]")
})

test("an open question keeps its tool row from a replace, as an approval does", () => {
  const ask = { id: "q1", name: "AskUserQuestion", input: {}, ended: false } as Tool
  const other = { id: "q2", name: "AskUserQuestion", input: {}, ended: false } as Tool
  const bash = { id: "t1", name: "Bash", input: {}, ended: false } as Tool
  const question = (toolUseId?: string) => ({ kind: "questions", questions: undefined as never, ...(toolUseId ? { toolUseId } : {}) }) as Card
  // By call id when the CLI gave one.
  expect(pendingCalls([question("q1")], [ask, other], true)).toEqual(new Set(["q1"]))
  // By the question tool's name when it did not: the newest such call.
  expect(pendingCalls([question()], [ask, other, bash], true)).toEqual(new Set(["q2"]))
  expect(pendingCalls([question()], [bash], true)).toEqual(new Set())
  // `waiting` (the approval mark) stays for approvals only.
  expect(pendingCalls([question("q1")], [ask])).toEqual(new Set())
  const approval = { kind: "approval", requestId: "r1", tool: "Bash", input: {} } as Card
  expect(pendingCalls([approval], [bash])).toEqual(new Set(["t1"]))
  // The transcript skips the replace on an asked row.
  const t = new Transcript()
  t.apply({ kind: "tool_call", id: "q1", name: "AskUserQuestion", input: {} })
  const decor = () => ({ replace: () => [[{ text: "[card]" }]], below: [], label: [] })
  const drawn = t.rows(60, { decor, waiting: () => false, asked: () => true }).lines.map((l) => plain(l)).join("\n")
  expect(drawn).not.toContain("[card]")
})

test("an approval by name holds only the newest call of its tool with no result, as the server does", () => {
  const done = { id: "t1", name: "Bash", input: {}, ended: false, result: { output: "", isError: false } } as Tool
  const older = { id: "t2", name: "Bash", input: {}, ended: false } as Tool
  const newest = { id: "t3", name: "Bash", input: {}, ended: false } as Tool
  const approval: Card = { kind: "approval", requestId: "r1", tool: "Bash", input: {} }
  expect(pendingCalls([approval], [done, older, newest])).toEqual(new Set(["t3"]))
  expect(pendingCalls([approval], [done])).toEqual(new Set())
  // Two asks by name: the two newest, one each.
  expect(pendingCalls([approval, { ...approval, requestId: "r2" }], [done, older, newest])).toEqual(new Set(["t2", "t3"]))
  // An ask by id does not also take the newest by name.
  expect(pendingCalls([{ ...approval, toolUseId: "t3" }, approval], [older, newest])).toEqual(new Set(["t2", "t3"]))
})

test("a finished row stays replaced while an approval by name waits on a newer call; click and ? agree with the screen", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    w.server.play(id, { kind: "tool_call", id: "t2", name: "Bash", input: { command: "rm x" } })
    w.server.play(id, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "rm x" } })
    await waitFor(() => w.app.cards.length === 1, "the approval")
    mount(w, "agents/card#w1#d:t1", { kind: "decoration", session_id: id, row: "t1", place: "replace" }, text("[card t1]"))
    mount(w, "agents/card#w1#d:t2", { kind: "decoration", session_id: id, row: "t2", place: "replace" }, text("[card t2]"))
    await waitFor(() => w.app.views.size === 2, "the mounts")
    const drawn = chatText(w)
    expect(drawn).toContain("[card t1]")
    expect(drawn).not.toContain("[card t2]")
    const at = (tool: string) => w.app.transcript.items.findIndex((i) => i.kind === "tool" && i.tool.id === tool)
    expect(w.app.rowViews(at("t1")).map((v) => v.view)).toEqual(["agents/card#w1#d:t1"])
    // The waiting row has no replace drawn: nothing of it to activate, and H7 drew it.
    expect(w.app.rowViews(at("t2"))).toEqual([])
    w.app.click(at("t2"))
    expect(w.app.isExpanded(at("t2"))).toBe(true)
    expect(w.server.received.some((m) => m.type === "view.event")).toBe(false)
  } finally {
    await w.close()
  }
})

test("in transcript mode a replaced row shows the replaced mark, not a plugin's gutter", async () => {
  const w = await world()
  try {
    const id = await chat(w)
    mount(w, "agents/card#w1#d:t1", { kind: "decoration", session_id: id, row: "t1", place: "replace" }, text("[card]"))
    mount(w, "pins/pin#w1#d:t1", { kind: "decoration", session_id: id, row: "t1", place: "gutter" }, text("*"))
    await waitFor(() => w.app.views.size === 2, "the mounts")
    // Out of transcript mode the gutter draws.
    expect(chatText(w)).toContain("*[card]")
    press(w.app, "escape")
    expect(w.app.cursor).toEqual({ item: 2 })
    const drawn = chatText(w)
    expect(drawn).toContain("◇[card]")
    expect(drawn).not.toContain("*[card]")
  } finally {
    await w.close()
  }
})

test("decorations are laid out once per views change, and drawn once per rev unless they show a Time", () => {
  const views = new Views()
  const surface = (row: string, place: "replace" | "label"): ViewSurface => ({ kind: "decoration", session_id: "s", row, place })
  views.take({ type: "view.mount", view: "a/card#w1#d:t1", window: 1, surface: surface("t1", "replace"), rev: 1, tree: text("[card]") })
  views.take({ type: "view.mount", view: "a/ago#w1#d:t1", window: 1, surface: surface("t1", "label"), rev: 1, tree: { t: "Time", p: { at_ms: 1_000_000 } } })
  const rows = views.decorations("s")
  expect(views.decorations("s")).toBe(rows)
  // The same view at the same rev and width: the same lines.
  const decor = (now: number) => decorOf(views, "s", { now })!("t1")!
  expect(decor(1_060_000).replace!(20)).toBe(decor(1_120_000).replace!(20))
  // A Time is drawn at each now.
  expect(plain(decor(1_060_000).label)).toBe("1m")
  expect(plain(decor(1_120_000).label)).toBe("2m")
  // A patch lays the rows out again and draws the new rev.
  views.take({ type: "view.patch", view: "a/card#w1#d:t1", rev: 2, ops: [{ op: "set", path: [], props: { text: "[new]" } }] })
  expect(views.decorations("s")).not.toBe(rows)
  expect(plain(decor(1_060_000).replace!(20)[0]!).trimEnd()).toBe("[new]")
})

test("row ids agree with the server's on the shared cases, an interrupted answer and an ended thread too", async () => {
  const cases = (await Bun.file(join(import.meta.dir, "..", "..", "..", "devtools", "qa", "fixtures", "row-ids.json")).json()) as { events: Event[]; ids: string[] }
  const t = new Transcript()
  for (const event of cases.events) t.apply(event)
  expect(t.entryIds().filter((id) => id !== undefined)).toEqual(cases.ids)
})
